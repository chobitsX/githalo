# Interaction performance and the lesson from #19

[简体中文](interaction-performance_ZH.md) · [Focused regression tests](../CONTRIBUTING.md#interaction-performance)

**Inspect three moments in a transition.** Capture the view before input, while the read is pending, and after the result arrives. The first and last frames alone would have missed both symptoms in [#19](https://github.com/chobitsX/githalo/issues/19).

## What users saw

Selecting a commit made the changed files flash. Switching repositories also made the history list disappear briefly. We reproduced both paths and improved them in [v0.9.20](https://github.com/chobitsX/githalo/releases/tag/v0.9.20).

The old code cleared the list and requested a repaint as soon as the selection changed. GPUI displayed the empty or loading state while Git ran in the background. Each click repeated the interruption.

On one Apple M5 Mac, alternating between two commits that touched just one or two files took a median of about 66 ms to receive the file list. That spans roughly four refresh intervals at 60 Hz. Workspace timing cannot tell us how many blank frames reached the screen. We also compared GPUI frames to confirm that selection moved while the right and bottom detail panes stayed stable during a short read.

## Choose the queue before adding a read

Use the [local read scheduler](../client/src/workspace/runtime/reads.rs) for work the app can safely abandon. Give a replaceable request its own key and generation. Only one pending job per key waits in each pool. Use a separate key for speculative work until a selection claims it. Independent reads have a limit of 32 waiting requests per pool. On overload or timeout, return an error for the original request so the UI can leave its loading state. Check the target and generation again when applying it.

The [catalog scheduler](../client/src/workspace/status/schedule.rs) keeps worktree IDs and revisions while waiting. Confirm the selected row first. Apply results immediately and coalesce redraws for background rows. A busy group must leave room for user input. When tuning concurrency, measure time to the first readable history, time for the whole group to settle and slow frames during recovery. Report idle samples separately so they do not hide slow frames under load.

The local status budget is 6 seconds and the standard interactive read budget is 12 seconds. A network filesystem call may outlive that budget. Keep it off the UI thread and limit how many such calls can survive. A timeout must release the waiting view, cancel the read's Git helpers and reject late results. Use the existing [process guard](../client/src/git/read_process.rs) and propagate the scope to parallel child reads. Preserve tighter limits already defined by a feature.

Keep saves, Git writes, explicit remote operations and registry changes on their reliable paths. Never cancel these operations by applying a disposable read timeout. Verify both saturation and recovery with temporary fixtures. The stalled wrapper test runs on Unix. The blocked worker and queue tests also run on Windows.

## Investigate slow frames during background reads

Compare elapsed time and main-thread CPU time per frame on the same temporary repositories. If elapsed time is much longer, sample the main and worker thread stacks in a separate run. Look for lock contention and process launches. Turn off the sampler for timing comparisons.

On macOS, launching Git by name after extending the child's `PATH` can make Rust use `fork`. Even a background launch can leave the UI waiting for allocator locks. Use the [Git routing code](../client/src/git_env.rs) to reuse the resolved path within one background read. Compare the default configuration with an explicit path to the same Git binary. Check repository overrides, helper search order, cancellation and timeouts as well.

## Decide what to show while waiting

| Situation | Expected behavior |
| --- | --- |
| New selection within a worktree | Move the highlight immediately. If the previous view stays visible briefly, keep its title, count, and content together and disable its actions. Replace related content together. |
| First visit with no usable snapshot | Reserve space with a neutral placeholder. Never put repository A's content under B's name or report an empty result before the read succeeds. |
| Return visit or window activation | Restore the target worktree's own snapshot, selection, and scroll position. Recheck in the background. Preserve menu position, expanded folders, checked items, and drafts when data is unchanged. |
| Slow read, failure, or empty result | Show progress when the delay becomes noticeable. Explain failures and offer recovery. Show an empty state only after a successful read. |

The [single-commit detail view](../client/src/ui/history.rs) in v0.9.20 delayed its loading indicator by about 160 ms. Start work immediately and display the result as soon as it is ready. Tune the indicator delay to the interaction.

- **Show useful content early.** File text can precede Git markers. File history and blame can arrive independently. Run Git, filesystem probes, large parses, and indexing off the UI thread. Virtualize long lists and batch directory updates.
- **Give the latest selection priority.** Scope results by worktree, path revision, commit and parent, file, and view options as applicable. Bound caches and speculative reads. Skip obsolete work before starting it and check the request generation again on completion.
- **Keep previews separate from write authorization.** External edits can leave HEAD unchanged. Verify the target, index, file, and selected hunks as appropriate before staging, reverting, or committing. Apply the same checks to mouse, menu, and keyboard actions.

## Check that a failed read settles

A removed checkout exposed a loop in the branch drawer. The worker returned an error, the UI repainted, and the absence of branch rows started another read. Moving the read to a worker still left the application busy while the user was idle.

- **Give each read a clear trigger.** Distinguish a first visit, a pending request, an empty success and a failure. Repainting the same view or receiving unrelated data must not enqueue a failed request again. Explicit retry, a changed target or a scheduled check can start fresh work.
- **Limit automatic recovery.** Keep one timer per affected selection, use increasing delays and stop after a finite number of attempts. If a directory appears but HEAD is unreadable, alternating between these errors must not reset the budget. Check only the remaining affected paths. Stop when the selection changes or the target recovers.
- **Limit the work caused by a result.** Ignore obsolete reads before expensive work and again before delivery. Coalesce repeated focus checks and retain any required full refresh after a write. Apply unchanged background confirmations without repainting unrelated panels. Preserve real changes, including completed scans, selection state and ordering.
- **Test the failure and a successful retry.** Keep the last valid view during verification. A successful retry should clear its own read error and preserve unrelated operation failures. Recheck the actual checkout before writing, even when its path and files look identical.

In a disposable fixture, move a directory containing several registered checkouts out of the way. Refresh, keep the failing panel visible and trigger repeated repaints. Restore the directory in stages, including a delay before HEAD becomes valid, and switch tabs while work is pending. Record the number of reads, UI updates and retries. Check both the steady idle period and recovery under load. The [focused tests](../CONTRIBUTING.md#interaction-performance) use event counts and state transitions so that a slower CI machine can verify the same behavior.

## Repository tabs during validation

A tab can look correct before and after a switch and still flash in between. In the December 2026 tab review, two repositories each had one working change, one linked worktree, and one Stash entry. On returning to a tab, the Commit and Stash counts disappeared. The Cherry-pick and new branch buttons briefly dimmed.

To repeat the check, visit both repositories in History, then switch A → B → A. Capture A immediately on return, while the reads are pending, and after validation. Exclude the animated tab strip. Repeat with a slow read, rapid selections, and a clean third repository. Counts should stay stable when unchanged and clear when a clean state is confirmed. Try Cherry-pick during validation and after a failed state read. Neither attempt should open the action.

The [indicator cache](../client/src/workspace/indicators.rs) stores small display values per worktree. The [background queue](../client/src/workspace/runtime.rs) checks for superseded reads before starting work and again before sending results. Run `cargo test --locked --test integration tab_indicators` from `client/` to check the values after each update.

### How the README timings were sampled

We ran an optimized development build on an Apple Silicon Mac with 100 registered local sample repositories and 100 tabs. Each of three runs started a new process on tab 1. We visited 2, then 3, then 2 again. In one event loop turn we selected 7, 15, 21, 88, 65, and 100. Each column in the README reports its own median.

| Scenario | First draw with history rows, three runs (ms) | Draw after checks, three runs (ms) |
| --- | --- | --- |
| First visit to 2 | 92.7 / 81.7 / 98.8 | 242.3 / 219.6 / 235.9 |
| Return to 2 | 7.1 / 7.1 / 11.4 | 362.1 / 211.6 / 218.0 |
| Rapid switches ending at 100 | 86.8 / 94.8 / 100.7 | 277.1 / 296.6 / 295.7 |

The clock started before dispatching the first selection. We recorded the selection update in memory, then timed GPUI draws. Roughly every 3 ms we checked history, changed files, containing refs, working changes, branches, worktree list, Stash, Shelf, and operation status. A draw counted as readable when it contained history rows. The final draw required all those reads to settle. These samples exclude display refresh. The separate `first_release_timings` benchmark measures workspace events.

## Review a change

1. Use two test worktrees with different contents at the same path. In both right and bottom layouts, visit an unseen commit and switch A → B → A. Watch the file tree, count, divider, and scroll position.
2. Hold an arrow key to move through several commits. Let an earlier read finish last. After input stops, only the final selection should appear. Check that obsolete reads do not keep filling the queue.
3. Scroll and select a commit in A, visit B for the first time, then return to A. Expand folders and switch away from the app. Try returning with and without an external file edit.
4. Delay a read in a test build. Exercise empty and failed reads separately. Try a menu action or shortcut on the retained preview and verify that nothing is written. For changes affected by scale, include a large diff, a 10,000-row tree, a long line, or many worktrees as applicable.
5. On Windows, click the time format button in the history header. Narrow the window until the time column disappears. Without clicking again, use the arrow keys to move between commits, `Ctrl+L` to focus search, `Esc` to leave it, and `Ctrl+,` to open Preferences. Repeat the resize while typing in search and check that the caret stays there.
6. Keep tabs A and B open. Preview a changed file in A. From B, search across both repositories and locate a different commit in A. Return to the previous view using the location banner. Check that the original commit, file and diff reappear. Without clicking, use `Ctrl+L`, `Esc` and `Ctrl+,` on Windows. Repeat with an image and with the search started in A. A later selection must take precedence over a pending preview.
7. Complete the round trip for each fullscreen entry point. Start with a revision, branch, pull review, or working-tree comparison. Select a non-first file, scroll its diff and fold a directory. Enter fullscreen, click Back and check the original dialog, file and scroll position. Repeat with Escape, while loading, and after selecting a different file in fullscreen. The new selection should follow you back. Close the comparison and check the previous page, focus and tab count. For a pull review, return through the review without starting a pull.

Run the [focused tests](../CONTRIBUTING.md#interaction-performance) and inspect a recording or captured frames. Include the platform, repository size, first or repeat visit, observations, and any untested cases in the PR. When reporting timings, distinguish input feedback, first readable content, and completed validation. Treat a blank flash, a layout jump, a late result replacing a newer one, or an action targeting stale data as a regression even if average latency improves.
