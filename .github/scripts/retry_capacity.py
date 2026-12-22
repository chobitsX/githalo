"""Retry only hosted macOS jobs that never started because no runner was available."""

import json
import os
import subprocess
from urllib.parse import quote

MAX_ATTEMPTS = 3  # Includes the original attempt.


def eligible_run(run, repo):
    if not (
        run["event"] == "push"
        and run["status"] == "completed"
        and run["conclusion"] == "failure"
        and 1 <= run["run_attempt"] < MAX_ATTEMPTS
        and (run.get("head_repository") or {}).get("full_name") == repo
        and (run.get("repository") or {}).get("full_name") == repo
    ):
        return False
    if run["path"] == ".github/workflows/ci.yml":
        return run["head_branch"] == "main"
    return run["path"] == ".github/workflows/release.yml" and run["head_branch"].startswith("v")


def capacity_failure(job, annotations):
    if (
        job["conclusion"] not in ("cancelled", "failure", "timed_out")
        or job.get("runner_name")
        or job.get("runner_id")
        or job["steps"]
        or not any(label.startswith("macos-") for label in job["labels"])
    ):
        return False
    return any(
        "the job was not acquired by runner of type hosted" in a["message"].lower()
        for a in annotations(job["id"])
    )


def retryable_jobs(response, annotations):
    jobs = response["jobs"]
    if len(jobs) != response["total_count"]:
        return False
    failed = [j for j in jobs if j["conclusion"] not in ("success", "skipped")]
    # The API retries every failed job and its dependents. Never resubmit a
    # mixed failure (tests, build, signing, etc.) along with a capacity failure.
    return bool(failed) and all(capacity_failure(j, annotations) for j in failed)


def retry(repo, run_id, attempt, api):
    path = f"actions/runs/{run_id}"
    run = api(path)
    if not eligible_run(run, repo) or run["run_attempt"] != attempt:
        return False
    jobs = api(f"{path}/attempts/{attempt}/jobs?per_page=100")
    if not retryable_jobs(jobs, lambda job: api(f"check-runs/{job}/annotations")):
        return False
    # Never let a delayed CI retry cancel the newer main build. Check the
    # current ref as well as the attempt before requesting the re-run.
    ref = "refs/heads/main" if run["head_branch"] == "main" else "refs/tags/" + run["head_branch"]
    if api("commits/" + quote(ref, safe=""))["sha"] != run["head_sha"]:
        return False
    latest = api(path)
    if latest["run_attempt"] != attempt or not eligible_run(latest, repo):
        return False
    api(path + "/rerun-failed-jobs", method="POST")
    return True


def main():
    repo = os.environ["GITHUB_REPOSITORY"]

    def api(path, method="GET"):
        raw = subprocess.check_output(
            ["gh", "api", "--method", method, f"repos/{repo}/{path}"], timeout=30
        )
        return json.loads(raw) if raw.strip() else None

    ok = retry(repo, int(os.environ["RUN_ID"]), int(os.environ["ATTEMPT"]), api)
    print("Requested a runner-capacity retry." if ok else "No eligible jobs to retry.")


if __name__ == "__main__":
    main()
