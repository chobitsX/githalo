"""Find reusable artifacts for one immutable, tested main-branch commit."""

import json
import os
import re
import subprocess
import time

# A tag normally follows the push by a few seconds. Wait on Linux while the
# independent Intel build runs. A missing or superseded CI must not stall a tag.
WAIT_SECONDS = 15 * 60
NAMES = {
    "GitHalo-Linux-amd64": "linux",
    "GitHalo-Windows-x64": "windows",
    "GitHalo-macOS-arm64-unsigned": "arm",
}


def trusted(run, repo, sha):
    return (
        run.get("head_sha") == sha
        and run.get("event") == "push"
        and run.get("head_branch") == "main"
        and run.get("path") == ".github/workflows/ci.yml"
        and (run.get("head_repository") or {}).get("full_name") == repo
        and (run.get("repository") or {}).get("full_name") == repo
        and type(run.get("id")) is int
    )


def select_artifacts(run, artifacts):
    """Pass only numeric IDs to Actions. Never consume a PR or a name-only match."""
    result = {}
    for artifact in artifacts:
        key = NAMES.get(artifact["name"])
        origin = artifact.get("workflow_run") or {}
        if (
            key is None
            or artifact.get("expired", True)
            or origin.get("id") != run["id"]
            or origin.get("head_sha") != run["head_sha"]
            or type(artifact.get("id")) is not int
            or not re.fullmatch(r"sha256:[a-f0-9]{64}", artifact.get("digest") or "")
        ):
            continue
        if key in result:
            return {}
        result[key] = artifact["id"]
    if result:
        result["run"] = run["id"]
    return result


def find(repo, sha, get, wait=WAIT_SECONDS):
    if not re.fullmatch(r"[a-f0-9]{40}", sha):
        raise ValueError("Expected a full commit SHA")
    runs = get(f"actions/workflows/ci.yml/runs?event=push&branch=main&head_sha={sha}&per_page=10")
    run = next((r for r in runs["workflow_runs"] if trusted(r, repo, sha)), None)
    if not run:
        return {}
    end = time.monotonic() + wait
    path = f"actions/runs/{run['id']}"
    while run["status"] != "completed":
        remaining = end - time.monotonic()
        if remaining <= 0:
            return {}
        time.sleep(min(20, remaining))
        current = get(path)
        if not trusted(current, repo, sha) or current["id"] != run["id"]:
            return {}
        run = current
    if run["conclusion"] != "success":
        return {}
    return select_artifacts(run, get(path + "/artifacts?per_page=100")["artifacts"])


def main():
    repo = os.environ["GITHUB_REPOSITORY"]

    def get(path):
        return json.loads(
            subprocess.check_output(["gh", "api", f"repos/{repo}/{path}"], timeout=25)
        )

    try:
        result = find(repo, os.environ["GITHUB_SHA"], get)
    except (subprocess.SubprocessError, OSError, ValueError, KeyError):
        print("::warning::CI artifact lookup unavailable. Building from the tag.")
        result = {}
    print("Verified CI artifact IDs:", result or "none, building from source")
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        for key, value in result.items():
            print(f"{key}={value}", file=output)


if __name__ == "__main__":
    main()
