"""Offline checks for the two GitHub API decisions. No token required."""

import unittest
from unittest.mock import Mock, patch

import ci_artifacts
import retry_capacity

REPO = "example/githalo"
SHA = "a" * 40
RUN = {
    "id": 42,
    "path": ".github/workflows/ci.yml",
    "event": "push",
    "head_branch": "main",
    "head_sha": SHA,
    "head_repository": {"full_name": REPO},
    "repository": {"full_name": REPO},
    "status": "completed",
    "conclusion": "success",
    "run_attempt": 1,
}


def artifact(name="GitHalo-Linux-amd64", number=123):
    return {
        "id": number,
        "name": name,
        "expired": False,
        "digest": "sha256:" + "f" * 64,
        "workflow_run": {"id": 42, "head_sha": SHA},
    }


class ArtifactTests(unittest.TestCase):
    def test_only_same_commit_successful_main_push(self):
        for change in (
            {"event": "pull_request"},
            {"head_sha": "b" * 40},
            {"head_branch": "pr"},
            {"path": ".github/workflows/release.yml"},
            {"head_repository": None},
            {"repository": {"full_name": "fork/repo"}},
            {"conclusion": "failure"},
            {"conclusion": "cancelled"},
            {"id": "123\nrun=123"},
        ):
            with self.subTest(change=change):
                get = Mock(return_value={"workflow_runs": [RUN | change]})
                self.assertEqual(ci_artifacts.find(REPO, SHA, get), {})
                self.assertEqual(get.call_count, 1)

    def test_no_wait_for_missing_or_timed_out_ci(self):
        for runs in ([], [RUN | {"status": "queued"}]):
            get = Mock(return_value={"workflow_runs": runs})
            self.assertEqual(ci_artifacts.find(REPO, SHA, get, wait=0), {})
            self.assertEqual(get.call_count, 1)

    @patch("ci_artifacts.time.sleep")
    def test_concurrent_push_finishes_before_lookup(self, sleep):
        entries = [artifact(name, n) for n, name in enumerate(ci_artifacts.NAMES, 100)]
        get = Mock(
            side_effect=[
                {"workflow_runs": [RUN | {"status": "in_progress"}]},
                RUN,
                {"artifacts": entries},
            ]
        )
        self.assertEqual(
            ci_artifacts.find(REPO, SHA, get), {"run": 42, "linux": 100, "windows": 101, "arm": 102}
        )
        sleep.assert_called_once()

    def test_reject_incomplete_mismatched_or_ambiguous_artifacts(self):
        for change in (
            {"expired": True},
            {"digest": None},
            {"name": "preview"},
            {"id": "123"},
            {"workflow_run": {"id": 23, "head_sha": SHA}},
            {"workflow_run": {"id": 42, "head_sha": "b" * 40}},
        ):
            with self.subTest(change=change):
                result = ci_artifacts.select_artifacts(
                    RUN, [artifact() | change, artifact("GitHalo-Windows-x64", 456)]
                )
                self.assertEqual(result, {"run": 42, "windows": 456})
        self.assertEqual(ci_artifacts.select_artifacts(RUN, [artifact(), artifact()]), {})


FAILED = RUN | {"conclusion": "failure"}
NO_RUNNER = {
    "id": 1,
    "conclusion": "cancelled",
    "runner_name": "",
    "runner_id": 0,
    "steps": [],
    "labels": ["macos-26"],
}
ANNOTATIONS = [
    {"message": "The job was not acquired by Runner of type hosted even after multiple attempts"}
]


class RetryTests(unittest.TestCase):
    def test_rerun_only_failed_jobs_in_a_current_attempt(self):
        for name, branch, ref in [
            ("ci", "main", "heads%2Fmain"),
            ("release", "v1.2.3", "tags%2Fv1.2.3"),
        ]:
            run = FAILED | {"path": f".github/workflows/{name}.yml", "head_branch": branch}
            jobs = [
                NO_RUNNER,
                NO_RUNNER | {"id": 2, "labels": ["macos-26-intel"]},
                {"conclusion": "success"},
                {"conclusion": "skipped"},
            ]
            api = Mock(
                side_effect=[
                    run,
                    {"jobs": jobs, "total_count": 4},
                    ANNOTATIONS,
                    ANNOTATIONS,
                    {"sha": SHA},
                    run,
                    None,
                ]
            )
            self.assertTrue(retry_capacity.retry(REPO, 42, 1, api))
            self.assertIn(unittest.mock.call(f"commits/refs%2F{ref}"), api.call_args_list)
            api.assert_called_with("actions/runs/42/rerun-failed-jobs", method="POST")

    def test_never_retry_real_or_mixed_failures(self):
        for change in (
            {"steps": [{"name": "Build"}]},
            {"runner_name": "hosted"},
            {"runner_id": 234},
            {"labels": ["ubuntu-latest"]},
        ):
            jobs = [NO_RUNNER, NO_RUNNER | change]
            self.assertFalse(
                retry_capacity.retryable_jobs(
                    {"jobs": jobs, "total_count": 2}, lambda _: ANNOTATIONS
                )
            )
        for notes in ([], [{"message": "cancelled by user"}]):
            self.assertFalse(
                retry_capacity.retryable_jobs(
                    {"jobs": [NO_RUNNER], "total_count": 1}, lambda _: notes
                )
            )
        self.assertFalse(
            retry_capacity.retryable_jobs(
                {"jobs": [NO_RUNNER], "total_count": 2}, lambda _: ANNOTATIONS
            )
        )

    def test_stale_cancelled_manual_or_untrusted_events_are_skipped(self):
        for change in (
            {"run_attempt": 2},
            {"run_attempt": 3},
            {"event": "workflow_dispatch"},
            {"event": "pull_request"},
            {"head_repository": {"full_name": "some/fork"}},
            {"conclusion": "cancelled"},
            {"status": "in_progress"},
            {"head_branch": "topic"},
        ):
            api = Mock(return_value=FAILED | change)
            self.assertFalse(retry_capacity.retry(REPO, 42, 1, api))
            self.assertEqual(api.call_count, 1)
        self.assertTrue(retry_capacity.eligible_run(FAILED | {"run_attempt": 2}, REPO))
        self.assertFalse(retry_capacity.eligible_run(FAILED | {"run_attempt": 3}, REPO))
        for updates in [[{"sha": "b" * 40}], [{"sha": SHA}, FAILED | {"run_attempt": 2}]]:
            api = Mock(
                side_effect=[FAILED, {"total_count": 1, "jobs": [NO_RUNNER]}, ANNOTATIONS, *updates]
            )
            self.assertFalse(retry_capacity.retry(REPO, 42, 1, api))
            self.assertTrue(all(not c.kwargs for c in api.call_args_list))
