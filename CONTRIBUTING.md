# Contributing to GitHalo

Thank you for your interest in contributing to **GitHalo**! Whether you are fixing a bug, improving cross-platform support (Linux / Windows / macOS Intel), refining UI polish, or adding new Git workflows, contributions are warmly welcomed.

## Prerequisites

- **Rust**: stable toolchain supporting Rust 2024 edition (`rustup update stable`)
- **Git**: 2.43+ recommended (needs `git fetch --porcelain`, `git show-ref --exists`, and `git merge-file --object-id` for partial hunk commits)
- **macOS**: Xcode Command Line Tools (macOS backend uses system fonts and runtime-compiled Metal shaders)
- **Linux** *(experimental)*: Wayland / X11 & Vulkan development headers required by `gpui_platform`
- **Windows x64**: MSVC C++ desktop tools and Windows SDK required by `gpui_platform` and the portable ZIP packager; Inno Setup 7.1.1 for the optional installer (`client/windows/package.ps1 -Installer -IsccPath <ISCC.exe>`)

## Building & Running Locally

```bash
# Run the desktop app in debug mode
cargo run --manifest-path client/Cargo.toml --locked

# Select the system fallback for a profile set to Follow System
GITHALO_LANG=en cargo run --manifest-path client/Cargo.toml --locked
GITHALO_LANG=zh cargo run --manifest-path client/Cargo.toml --locked

# Use an isolated SQLite workspace database during development
GITHALO_DB=/tmp/githalo-dev.sqlite3 cargo run --manifest-path client/Cargo.toml --locked
```

## CI and release builds

[CI](.github/workflows/ci.yml) cancels superseded runs for the same pull request or main branch. Release tags have a separate concurrency group. Only pushes to `main` populate the shared Rust dependency caches. Pull requests and release builds can restore matching caches without writing a separate copy for each ref.

For a new release, push the version commit to `main` before pushing its annotated `v*` tag. The [release workflow](.github/workflows/release.yml) starts the native Intel Mac build immediately. In parallel, a Linux job looks for a successful push run of `ci.yml` from this repository's `main` branch at exactly the tagged commit. If the run is in progress, the lookup waits up to 15 minutes.

- The release can reuse the verified Linux packages, Windows portable ZIP and unsigned Apple Silicon executable by artifact ID. Windows still builds the installer. Both Mac apps and DMGs still require signing, notarization, stapling and verification.
- A missing, expired or ineligible artifact falls back to a source build. A digest mismatch fails the download. Use **Run workflow** on **Release** with the existing tag for a fresh source build. A manual rebuild bypasses CI artifact reuse.
- [Runner recovery](.github/workflows/retry-capacity.yml) allows up to two retries on current main and tag pushes. Every unsuccessful job must be an unassigned hosted Mac job with no steps and an explicit runner acquisition error. Investigate test, build and signing failures directly. The recovery workflow runs only the default branch's policy script.

Run the offline policy tests from the repository root with `python3 -B -m unittest discover -s .github/scripts`. Run `actionlint` when changing workflow YAML.

## Linux packages

CI builds the x86-64 release binary once on Ubuntu 24.04. The [Linux packaging action](.github/actions/ubuntu-deb/action.yml) tests the DEB on Ubuntu 24.04 and 26.04, then runs the AppImage packager in Ubuntu 22.04 to keep the fallback XKB libraries compatible with glibc 2.35. The DEB keeps its original dependencies. Use an empty output directory and Docker with x86-64 Linux containers.

```bash
out=$(mktemp -d)
bash client/linux/package.sh "$out"
docker run --rm --platform linux/amd64 \
  -v "$PWD/client/linux:/src:ro" -v "$out:/packages" ubuntu:22.04 bash -euo pipefail -c '
    apt-get update -qq
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
      ca-certificates curl binutils desktop-file-utils file libxkbcommon-x11-0
    bash /src/appimage.sh /packages/GitHalo-*-linux-amd64.deb
  '
dbus-run-session -- xvfb-run -a -s "-screen 0 1440x960x24 -nolisten tcp -noreset" \
  bash client/linux/test-appimage.sh "$out"/GitHalo-*-linux-x86_64.AppImage
```

Use the action's host dependencies for the smoke test. It verifies the desktop entry, icon, glibc symbol versions and bundled library resolution, then opens a window and reads an offline fixture with host Git. Neither building nor running this test requires a FUSE mount. For a release, also test normal FUSE startup, Wayland, X11 and a non-DEB desktop with and without the system XKB X11 bridge.

The [packager](client/linux/appimage.sh) accepts an existing GitHalo DEB with a matching checksum. Its tool, static runtime and license are pinned by SHA-256. To build offline, set `GITHALO_APPIMAGE_TOOLS` to a directory containing those three files under the names used by the script. The same digests are checked offline. Update the version and digest together when changing a tool. Keep Git and graphics drivers on the host and avoid changing library search paths for child processes.

## Quality Checks Before Opening a PR

Please make sure all of the following checks pass with zero warnings:

```bash
cd client

# 1. Formatting
cargo fmt --all -- --check

# 2. Type check across all targets
cargo check --locked --all-targets

# 3. Strict Clippy linting
cargo clippy --locked --all-targets -- -D warnings

# 4. Full test suite (desktop + data layer)
cargo test --locked

# 5. Pure data-layer test suite (headless, no GPUI dependency)
cargo test --locked --no-default-features
```

Git tests use the built-in offline bundle (`client/src/git/fixtures/sync.bundle`) and temporary directories, so the entire test suite runs fast and offline without touching your real repositories.

## Writing user-facing messages

Edit [en-US.ftl](client/locales/en-US.ftl) and [zh-CN.ftl](client/locales/zh-CN.ftl) together. English is the source of truth and the fallback when a locale or message is unavailable. Keep the ID stable when changing copy. Use one ID per meaning and share it across views, including accessibility labels and background errors.

* Use `tr!(COMMON_CANCEL)` for the static message `common-cancel`. It returns a static string without allocating.
* Pass `msg::GROUP_NAME` to a text field. This is a `LocalizedText` handle. Read it with `.get()` when displaying the label so existing controls follow a language switch.
* Use `tr_format!(OperationCreatedTag, name, commit = short_oid(oid))` for a complete, formatted sentence. Each argument is evaluated once. Translators can change the order without editing Rust.

```ftl
# en-US.ftl
operation-created-tag = Created tag { $name } at { $commit }
# zh-CN.ftl
operation-created-tag = 已在 { $commit } 创建标签 { $name }
```

[The build script](client/build/locales.rs) compiles a subset of Fluent into Rust. It supports text, string literals, named variables, platform shortcuts (`{ -primary }` and `{ -primary-shift }`), and whole-message numeric selectors with exact nonnegative integer cases and a mandatory `*[other]`. See `diff-count` for an example. A selector takes a Rust `usize`. Use lowercase words separated by hyphens for IDs and variables. A Fluent variable such as `$diff-count` becomes `diff_count` in Rust. The compiler rejects unsupported expressions, duplicate IDs, unknown IDs and mismatched variable names. No resource files are needed at runtime.

To add a language, copy the English catalog to `client/locales/<language>-<REGION>.ftl`, translate its values, and add a `language-<language>` label to every catalog. The build discovers these files and supplies the available languages to Preferences and the application menu. Each primary language currently has one regional catalog. The distribution includes English and Simplified Chinese.

Keep user data, filenames, branch names, commit messages and external diagnostics intact. Use structured states for sorting, cancellation and write eligibility. A language switch must preserve selection, drafts and diagnostic details.

Run `cargo test --locked --no-default-features --test i18n --test locale` from `client/`. CI checks the source and catalogs, including platform-specific code and shortcuts. A missing translation falls back to English during development and fails the completeness test. Review empty, loading, success and failure states in both languages, including narrow layouts. Open commit previews from History, inspect the warnings and button labels, then cancel.

## Interaction performance

[Issue #19](https://github.com/chobitsX/githalo/issues/19) exposed a gap in our checks. Git ran in the background, but the UI still painted an empty list between two valid selections. For navigation, loading, refresh, or cache changes, follow the [interaction review guide](docs/interaction-performance.md) ([简体中文](docs/interaction-performance_ZH.md)). Check the frame while the read is pending and include the result in the PR.

For automatic reads, include [failure and recovery](docs/interaction-performance.md#check-that-a-failed-read-settles) in the review. Verify that repeated updates after an error stop creating work and that an explicit retry still works. Prefer assertions on queued requests and observable state over machine-specific CPU thresholds.

Run these focused checks from `client/` for selection, request ordering, preview isolation, large inputs and idle behavior. The full suites above already include them.

```bash
cargo test --locked --no-default-features --test integration -- \
  workspace_flow::warm_history_navigation_is_immediate_and_scoped_to_the_worktree \
  workspace_flow::pending_history_reads_cannot_replace_a_later_cached_selection \
  workspace_flow::cached_history_patch_is_scoped_by_options_and_worktree \
  workspace_flow::project_tree_keeps_rows_until_one_batch_and_respects_intervening_collapse \
  workspace_flow::project_file_preview_rejects_late_results_and_keeps_failures_replaceable \
  workspace_flow::missing_worktrees_settle_after_a_burst_of_refreshes \
  workspace_flow::stalled_local_git_releases_its_row_and_keeps_other_tabs_usable \
  workspace_flow::stalled_recovery_summary_cannot_hide_an_available_worktree \
  workspace_flow::rebuilding_nested_checkouts_suspends_reads_and_recovers_without_a_fetch \
  workspace_flow::identical_files_in_a_replacement_checkout_do_not_authorize_stale_writes \
  daily_workspace::cached_working_diff_is_display_only_until_revalidated \
  daily_workspace::warm_branch_menu_refreshes_after_an_external_ref_change
cargo test --locked --no-default-features --lib -- \
  workspace::runtime:: workspace::status::schedule::tests workspace::status::refresh_tests \
  git::read_process::tests git::recovery_tests git_env::tests::system_git_read \
  workspace::refresh::tests \
  workspace::details::tests::recovery_history_ \
  workspace::daily::tests
cargo test --locked --bin githalo -- \
  recovery_budget_cannot_restart_when_checkout_errors_alternate \
  detail_cache_tracks_results_for_the_selected_worktree_commit_and_file \
  large_change_tree_indexes_viewport_rows_without_rebuilding \
  dense_patches_use_background_processing_and_bounded_fallback
```

## Running the Performance Benchmark

The benchmark measures workspace events. Use a recording or captured GPUI frames to check what users see between those events.

```bash
cd client
cargo test --release --locked --no-default-features --test integration first_release_timings -- --ignored --nocapture
```

## Architecture Overview

- `client/src/worktree.rs` — Canonical worktree identity (`WorktreeId` + path generation)
- `client/src/platform.rs` — Cross-platform OS utilities (path display, file manager reveal, Windows/WSL terminal & process window handling)
- `client/src/wsl.rs` — Zero-I/O Windows WSL2 UNC/POSIX path translation, `WSLENV` whitelisting, and windowless `wsl.exe --exec` command routing
- `client/src/git_env.rs` — Global & per-repository Git executable routing (parent-to-subrepo inheritance), async version probing, and GUI `PATH` fallback
- `client/src/code_style.rs` — Lock-free global code typography snapshot (font family, size, line height, tab width) shared across diffs and the built-in editor
- `client/src/registry.rs` — SQLite persistence for repositories, groups, memberships, and verified fetch records
- `client/src/git.rs` — Read-only status (`ahead/behind`, detached HEAD, upstream checks) and concurrent Fetch
- `client/src/history.rs` — Commit graph, diff parsing, file history, blame, revision comparison, structured filtering
- `client/src/staging.rs` & `client/src/staging/` — Staged/unstaged & pure-UI merged commit views, hunk-level staging, and atomic commits
- `client/src/branch_ops.rs` & `client/src/branch_ops/` — Branch management, upstream tracking, Pull strategies, safe force Push
- `client/src/repo_admin.rs` — Clone / Init, Remotes management, Git Worktrees lifecycle, and Sync-with-Main strategy engine
- `client/src/merge_ops.rs`, `client/src/rebase_ops.rs`, `client/src/cherry_pick.rs`, `client/src/history_ops.rs`, `client/src/conflict_ops.rs` — Merge, interactive Rebase, Cherry-pick, Reset/Revert, and 3-way conflict resolution
- `client/src/stash.rs` & `client/src/shelf.rs` — Stash inspection/restore and independent patch-based Shelf storage
- `client/src/workspace.rs` & `client/src/workspace/` — Async task runtime, snapshot verification, and state ownership
- `client/src/ui.rs` & `client/src/ui/` — GPUI desktop views, side-by-side word diff, worktree panel, modals, and keyboard shortcuts
- `client/src/i18n.rs` — Locale detection, compiled catalog access, and preference persistence

## High-Impact Areas for New Contributors

- **Linux (Wayland / X11) & macOS Intel testing and packaging**
- **Git Submodules & Git LFS workflows**
- **Custom color themes & user-defined palettes**
- **Additional UI translations**

## Pull Request Guidelines

1. Keep PRs focused and well-scoped.
2. Add or update unit/integration tests for any Git behavior or state management change.
3. For UI changes, attach before/after screenshots or short recordings in the PR description.
4. By submitting a contribution, you agree that your work will be licensed under the [Apache License 2.0](LICENSE).
