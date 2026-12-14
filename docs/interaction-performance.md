# Interaction performance and the lesson from #19

[简体中文](interaction-performance_ZH.md) · [Focused regression tests](../CONTRIBUTING.md#interaction-performance)

**Inspect three moments in a transition.** Capture the view before input, while the read is pending, and after the result arrives. The first and last frames alone would have missed both symptoms in [#19](https://github.com/chobitsX/githalo/issues/19).

## What users saw

Selecting a commit made the changed files flash. Switching repositories also made the history list disappear briefly. We reproduced both paths and improved them in [v0.9.20](https://github.com/chobitsX/githalo/releases/tag/v0.9.20).

The old code cleared the list and requested a repaint as soon as the selection changed. GPUI displayed the empty or loading state while Git ran in the background. Each click repeated the interruption.

On one Apple M5 Mac, alternating between two commits that touched just one or two files took a median of about 66 ms to receive the file list. That spans roughly four refresh intervals at 60 Hz. Workspace timing cannot tell us how many blank frames reached the screen. We also compared GPUI frames to confirm that selection moved while the right and bottom detail panes stayed stable during a short read.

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

## Review a change

1. Use two test worktrees with different contents at the same path. In both right and bottom layouts, visit an unseen commit and switch A → B → A. Watch the file tree, count, divider, and scroll position.
2. Hold an arrow key to move through several commits. Let an earlier read finish last. After input stops, only the final selection should appear. Check that obsolete reads do not keep filling the queue.
3. Scroll and select a commit in A, visit B for the first time, then return to A. Expand folders and switch away from the app. Try returning with and without an external file edit.
4. Delay a read in a test build. Exercise empty and failed reads separately. Try a menu action or shortcut on the retained preview and verify that nothing is written. For changes affected by scale, include a large diff, a 10,000-row tree, a long line, or many worktrees as applicable.
5. On Windows, click the time format button in the history header. Narrow the window until the time column disappears. Without clicking again, use the arrow keys to move between commits, `Ctrl+L` to focus search, `Esc` to leave it, and `Ctrl+,` to open Preferences. Repeat the resize while typing in search and check that the caret stays there.

Run the [focused tests](../CONTRIBUTING.md#interaction-performance) and inspect a recording or captured frames. Include the platform, repository size, first or repeat visit, observations, and any untested cases in the PR. When reporting timings, distinguish input feedback, first readable content, and completed validation. Treat a blank flash, a layout jump, a late result replacing a newer one, or an action targeting stale data as a regression even if average latency improves.
