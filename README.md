<p align="center">
  <img src="docs/design/githalo-logo.svg" width="112" height="112" alt="GitHalo Logo" />
</p>

<h1 align="center">GitHalo</h1>

<p align="center">
  <strong>A fast, native Git client for multi-repo projects. Free and open source.</strong><br />
  Open a parent repo. GitHalo automatically discovers nested Git repositories.<br />
  Choose which ones to track, see what needs syncing, and search their commits together.
</p>

<p align="center">
  <strong>English</strong> · <a href="README_ZH.md">简体中文</a>
</p>

<p align="center">
  <a href="https://github.com/chobitsX/githalo/releases/latest"><strong>Download Latest</strong></a> ·
  <a href="https://githalo.dev/">Website</a> ·
  <a href="https://githalo.dev/#tour">30s demo</a> ·
  <a href="#automatic-nested-repository-discovery">Nested repos</a> ·
  <a href="#at-a-glance">Compare</a> ·
  <a href="#core-highlights">Highlights</a> ·
  <a href="#visual-walkthrough">Screenshots</a> ·
  <a href="#performance">Performance</a> ·
  <a href="#keyboard-shortcuts">Shortcuts</a> ·
  <a href="#installation--quick-start">Install</a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-2024%20Edition-orange?logo=rust" alt="Rust 2024" />
  <img src="https://img.shields.io/badge/UI-GPUI%20(GPU%20Accelerated)-2ea043" alt="GPUI" />
  <img src="https://img.shields.io/badge/License-Apache--2.0-blue" alt="Apache-2.0 License" />
  <img src="https://img.shields.io/badge/Tests-782%20%C2%B7%20v0.10.21-brightgreen" alt="782 macOS desktop tests passed for v0.10.21" />
  <br />
  <img src="https://img.shields.io/badge/macOS-Apple%20Silicon%20%26%20Intel-1f6feb?logo=apple" alt="macOS Apple Silicon & Intel" />
  <img src="https://img.shields.io/badge/Windows-x64%20%26%20WSL2-0078d4?logo=windows" alt="Windows x64 & WSL2" />
  <img src="https://img.shields.io/badge/Ubuntu-amd64-E95420?logo=ubuntu&logoColor=white" alt="Ubuntu amd64" />
  <a href="https://formulae.brew.sh/cask/githalo"><img src="https://img.shields.io/homebrew/cask/v/githalo?label=Homebrew&amp;logo=homebrew&amp;logoColor=FBB040&amp;color=B45309" alt="GitHalo version on Homebrew" /></a>
</p>

---

<p align="center">
  <img src="docs/screenshots/en-dashboard.png" alt="GitHalo dark theme workspace: multi-repo grouped sync board, nested sub-repos, italic preview and retained tabs, and antialiased commit graph" width="100%" />
</p>

| **16.2 MiB** | **7.1 ms** | **~52 ms** | **~15 ms** |
| :---: | :---: | :---: | :---: |
| Apple Silicon DMG<br /><sub>v0.10.21</sub> | Cached history on return<br /><sub>100 tabs · median of 3 runs</sub> | Background highlighting<br /><sub>17,526-line JS sample</sub> | Cross-branch diff<br /><sub>31 selected commits</sub> |

[Measurement conditions and results](#performance)

> **macOS** · Install with [Homebrew](#macos) using `brew install --cask githalo` or download a signed and notarized DMG for Apple Silicon or Intel.
>
> [GitHub Releases](https://github.com/chobitsX/githalo/releases/latest) also offers a **Windows x64 installer or portable ZIP** with WSL2 support, an **Ubuntu amd64 DEB** and an [AppImage for other Linux distributions](#linux-x86-64-appimage).

---

## Why GitHalo?

### Automatic nested repository discovery

Your frontend, order service, and payment service each have their own Git history. Drag the parent repository `commerce-suite` into GitHalo once. You can start working while GitHalo scans for nested repositories in the background. **No Git submodule setup is required.**

<p align="center">
  <a href="docs/screenshots/en-nested-found.png"><img src="docs/screenshots/en-nested-found.png" width="370" alt="GitHalo finds three nested repositories inside commerce-suite and offers to adopt them" /></a>
  <a href="docs/screenshots/en-nested-tree.png"><img src="docs/screenshots/en-nested-tree.png" width="370" alt="After confirmation, the parent lists order-api, payment-core and web-app with separate branches and sync counts" /></a>
</p>

1. **Choose what to track.** Select **Adopt…**, review the paths, and confirm your selection. Keep the repositories under their parent or place them in a separate group.
2. **Spot the work that needs attention.** The parent badge `3 sub · 2/1` means three nested repos, two out of sync with their upstreams, and one with local changes. Expand the tree to see that `order-api` is one commit behind and two ahead. Use **Fetch Repo & All Nested** to fetch updates for the whole tree.
3. **Trace a fix across services.** Search the group for `checkout` to include nested repos even when the tree is collapsed. Preview each diff and jump to the matching commit without switching branches. Each repo keeps its own staging area and commit history.

[See cross-repository search](docs/screenshots/en-cross-search.png)

### Keep your place across projects

- **Workspace tabs** remember each repository’s filters, selected commit, scroll position, and draft. Open a second branch in a linked worktree while you keep the first one intact.
- **Return to a recent tab.** In a 100-tab test on an Apple Silicon Mac, the median time to draw history was 92.7 ms on the first visit and [7.1 ms on return](#performance) with a cached view. Git continues checking the worktree in the background.
- **Review code and images together.** Stage individual hunks, swipe between image revisions, and resolve conflicts in the three-way editor. GitHalo runs your local Git CLI with your SSH, GPG, and hook configuration.
- **Data and network access.** GitHalo processes repository content locally, requires no GitHalo account, and collects no usage analytics. By default it checks for updates and fetches the current repository periodically. Online avatars are enabled when no preference has been saved. See the [privacy policy](PRIVACY.md) for controls.

### At a Glance

These examples come from product documentation reviewed on December 29, 2026. They cover selected workflows. Availability can vary by platform and plan.

| Client | Repositories and worktrees | Commits and review |
| --- | --- | --- |
| **GitHalo** | Scan for nested repos, fetch by group, run fast-forward-only pulls, or create and switch to the same branch name across repos | [Find a hash across repos](https://github.com/chobitsX/githalo/releases/tag/v0.10.20), [edit unstaged text inline](https://github.com/chobitsX/githalo/releases/tag/v0.10.19), and review a merge before committing |
| [Fork](https://git-fork.com/) | [Manage repos, rescan directories, and create worktrees](https://git-fork.com/releasenotes) | Stage lines, rebase interactively, resolve conflicts, and compare images |
| [Sublime Merge](https://www.sublimemerge.com/) | [Open repo tabs and manage worktrees](https://www.sublimemerge.com/download) | Stage lines or hunks, edit staged files in the index editor, and inspect blame |
| [GitKraken Desktop](https://help.gitkraken.com/gitkraken-desktop/workspaces/) | Sync a local directory, fetch or pull multiple repos, and [manage worktrees](https://help.gitkraken.com/gitkraken-desktop/worktrees/) | [Edit files](https://help.gitkraken.com/gitkraken-desktop/editing-files/) and [rebase interactively](https://help.gitkraken.com/gitkraken-desktop/interactive-rebase/). The [merge conflict output editor](https://help.gitkraken.com/gitkraken-desktop/branching-and-merging/) requires a paid license |
| [GitHub Desktop](https://github.com/desktop/desktop) | [Add multiple repos at once](https://docs.github.com/en/desktop/adding-and-cloning-repositories/adding-a-repository-from-your-local-computer-to-github-desktop) and [create, switch, rename, or delete worktrees](https://docs.github.com/en/desktop/making-changes-in-a-branch/managing-worktrees-in-github-desktop) | [Reorder, squash, and cherry-pick commits](https://docs.github.com/en/desktop/managing-commits/options-for-managing-commits-in-github-desktop) |
| [Sourcetree](https://www.sourcetreeapp.com/) | [Organize repository bookmarks into folders](https://support.atlassian.com/sourcetree/kb/bookmarks-column-repository-browser-overview/) | Search local commits, stage files, hunks, or lines, and [rebase interactively](https://www.atlassian.com/blog/sourcetree/interactive-rebase-sourcetree) |

For WSL2 repositories, GitHalo on Windows calls Git inside the target distribution. [GitKraken’s WSL2 guide](https://help.gitkraken.com/gitkraken-desktop/windows-subsystem-for-linux/) describes running its Linux client inside the distribution.

---

## Core Highlights

### 1. Nested repositories, workspace tabs, and cross-repository search

- **Global Repository Sidebar + Italic Preview & Retained Tabs**:
  - **Preview or keep a repository open.** Single-click a repository to reuse the *italic preview tab*. Double-click its name or tab, or start a commit draft, to keep the tab open while browsing other repositories. Closing a tab leaves the repository in the sidebar.
  - **Resume after a restart.** GitHalo restores the tab order, preview tab, active repository and window size. It restores the window position where the desktop allows it. Close all tabs before quitting to start with no repository open.
  - **Tab state and navigation**: Each tab remembers its active view (Files / History / Commit / Worktree / Stash), history filter, selected commit, scroll position, and commit draft. Click `+` next to the tabs to find any registered repository by name, path, or branch; tabs shrink gracefully, scroll horizontally when full, and expose an open-tab search popover from the right-hand count badge. The gradient indicator under the active tab follows your selection and can be disabled via **Preferences → Workspace & Tools → Reduce motion**.
- **Search across repositories, preview a diff, and return to the results**
  - **Have a commit ID but don’t know the repository?** Click the magnifier next to **+** in the Repos header, paste a full ID or at least seven hexadecimal characters and press Enter. Even with no tabs open, this searches all registered worktrees, including nested repositories and collapsed groups, without fetching. Each matching worktree gets its own row. ID matches ignore the date range and appear above messages. If no prefix matches, a partial ID of at least seven characters can also match the middle or end of an ID among the latest 50,000 commits reachable from branches, remote-tracking refs or tags in each repository. For older commits, use the beginning of the ID or the full ID. Start reviewing a hit while the other repositories are still being searched.
  - **Search by message.** The date range applies to commit subjects and bodies on local and remote-tracking branches. Search from a group header to limit the scope to that group. Search from History to carry over the current query and start with open tabs and the last seven days.
  - Step through results with `↑` / `↓` and preview changed-file diffs side by side. Choose **Locate commit** to see the commit in context **without checking out a branch**. For distant hits, use **Load newer commits** to see more recent history — the [navigation bar above the graph](docs/screenshots/en-located.png) lets you go **Back to results** or **Return to previous view** to restore that tab's prior state. Searches can be stopped at any time, and partial failures let you browse available results and retry only failed repositories.

<p align="center">
  <img src="docs/screenshots/en-cross-search.png" alt="GitHalo cross-repository search: concurrently search commits across multiple repositories by keyword and date range, inspect file diffs, and locate commits in place" width="100%" />
</p>

- **Group repositories by project**
  - Organize repositories into custom groups (one repository can belong to multiple groups with shared live state). Drag local folders straight from Finder / File Explorer onto any group or empty area, drag rows between groups in-app, or drop a plain container folder holding multiple Git repos for one-click grouped import by folder name. Choose **Keep Folder Levels** to link a group to its local folder. **Refresh Folder** shows new and missing repositories for review. Only checked changes are applied. Removing a missing path from this group preserves its registration, notes, nested repositories and other memberships.
  - **Switch views.** Right-click a group heading or click **…** and choose **Flat** or **By folder** under **Group view**. The choice applies to the entire group, including nested repositories and future members. Right-click a parent and change **Nested view** to override just that repository in this group. Choosing a group view again clears those overrides. Views and folder expansion survive restarts. Switching views does not move repositories or scan the disk. Guide lines connect each repository to its parent. Consecutive folders with no direct repositories or forks can share a row. Click a path segment to collapse from that folder, or the arrow to toggle the whole row. A repository that contains other repositories occupies a single row. Click its arrow to fold the subtree or its name to open it. Filtering temporarily reveals matching paths.
  - **Arrange the sidebar** by dragging group headings, repositories, or nested repositories under the same parent. Hover over the top or bottom half of a row. The line shows where the item will land. GitHalo remembers the order across restarts and keeps Ungrouped last. You can move a changed nested repository anywhere among its siblings. Once you move it, more edits and changes to the sync counts leave it in place. It can move up again after it is clean and in sync and a new change appears. To always keep your manual order, turn off **Preferences → Workspace & Tools → Show changed nested repositories first**.
  - **Repository notes** stay on this device. Select **Add note** when cloning, or right-click a repository or nested repository in the sidebar to add or edit a multiline note. Hover over the row to preview it. Clear the text and save to remove it.
  - **Scan again** from the parent’s menu after adding another repository on disk. The automatic scan searches up to four levels and 4,000 directories, skips symlinks and common dependency and build directories, and stops at each Git root. To look inside nested repositories, right-click the parent, choose **Scan Nested Repositories…**, then **Deep scan**. Review the paths before adding them. Deep scans stop at 16 levels, 16,000 directories, 500,000 entries, or 2,000 results.
- **Sync status and branch tree layout**
  - Filter the list by **All**, **Changes**, or **Sync**. The sidebar shows local changes, commits behind (`↓`) or ahead (`↑`), and linked worktree counts.
  - Click the layout icon left of **Files** (Shift-click to reverse, right-click to pick directly, or press `⌘B` / `Ctrl+B`) to dock the branch & tag tree **below the repository list**, **beside History inside the tab**, or **hidden**. Toggle the global repository sidebar anytime with `⌘\` / `Ctrl+\` to maximize screen space for history or code.
- **Fetch All Repositories** in the sidebar or Git menu fetches the configured refs from each remote, including repositories in collapsed groups, ungrouped repositories and registered nested repositories. Hover over a group and click the same cloud icon to fetch just that group. Cancel the batch in the sidebar header. The circular arrows reload local status. Fetching does not merge changes.
- **Pull or create branches across repositories.** Select repositories and review the checks for each one before confirming. Batch pulls only fast-forward. You can also create and switch to a local branch with the same name in each selected repository.
- **Review incoming and outgoing commits.** A repository’s `↓N` and `↑N` add up the differences for each local branch with a known upstream or push target. A shared commit can count on multiple branches. Click a total to review the branch breakdown and confirm one branch at a time. Every Pull review lists up to 50 of the latest incoming commits from local refs, so you can see what changed and who wrote it before you confirm. Other local branches can only be fast-forwarded without switching. The toolbar shows the current branch. Click Pull to fast-forward when safe. Click the arrow next to Pull to preview first. Right-click or Shift-click Pull, or press ⌘T / Ctrl+T for full pull options. The sidebar’s ↑N review uses the actual push target. Click a short hash in either list to copy the full commit ID.
- **Branch comparison.** Select an incoming commit for its files and patch, or choose **View full comparison** to page through commits unique to either side. The file summary shows changes since the common ancestor on the selected side. **Branch tips** compares the two snapshots directly. In History, right-click a commit to compare it with your working tree, including uncommitted changes to tracked files. Preview reads local refs without fetching. A later pull may bring in newer changes.
- **Automatic fetch** runs while GitHalo is open, including when you switch apps. By default, only the active repository is checked about every ten minutes. In **Preferences → Git → Automatic Fetch**, choose a different interval, disable background checks, or turn the schedule off.
  - Choose **Active + all top-level repositories** to include collapsed groups and ungrouped repositories. The active repository gets a full fetch. Other repositories are checked in small batches for updates to the current branch’s upstream. Nested repositories are skipped unless selected. Automatic fetch never merges changes.
  - **Fetch all repositories when returning to GitHalo** is off by default. Enable it to silently check all configured remotes in registered repositories, including nested ones, even with the schedule off. Stay in GitHalo for 600 ms after switching back from another app. Returning from a menu or file picker does not trigger a fetch. If a batch is running or being cancelled, the app skips that return.
  - Hover over a repository to see the last successful fetch or a failed check. You can also fetch a repository, a parent and its nested repositories, or a group manually.
- **Parallel worktrees**
  - Open **Worktree** with `⌘4` / `Ctrl+4`. Group worktrees by task folder, refresh from disk, and check local edits and divergence from the main worktree. The toolbar shows `WT · <name>` and a shortcut back to the main worktree.
  - Choose **Sync with Main Worktree** to preview the destination, base branch, and incoming commits. Check the suggested strategy (fast-forward, Rebase `--autostash`, or merge) before running it in the target worktree. Resolve conflicts in the Commit view.

### 2. Commits, branches, and conflicts

- **Open in Terminal** — Choose **… → Open in Terminal** or press **Ctrl + backtick** outside text fields and code editors. The command opens the active worktree. Right-click a repository, tab, worktree, folder or project file to target its directory without switching repositories. If GitHalo finds multiple terminals on first use, choose **Open once** or **Set as default and open**. The default applies to all repositories. Change or test the default, browse for an application, or select **Ask next time** in **Preferences → Workspace & Tools → External terminal**. Supported terminals prefer a new tab. Choose a new window per program or select a Windows Terminal profile. For custom executables, choose **Add arguments…** and enter one argument per row. Spaces need no quoting. Use **Insert working directory** if the program needs an explicit directory argument. Arguments are saved locally. Keep credentials out of these fields. Windows opens WSL worktrees in their distribution's shell.
- **History columns and hashes** — The hash column is off by default. GitHalo remembers your display choices across restarts. Click the eye beside **Commit Details** or right-click the header to choose columns, toggle author avatars, collapse branch and tag labels, or mark merge commits. Columns hidden for lack of space return when you widen the list. Hover over a hash to see its full value in the status bar. Click to copy the full hash, Shift-click for the first eight characters, or right-click to include the subject. With the list focused, press `⌘C` / `Ctrl+C` to copy the selected hashes. Hold Shift for short hashes.
- **Branches and tags in History** — Use the eye menu or right-click the header. Show names to the left or right of the subject, in a separate column, or as a count. Drag the column's left edge to resize, or double-click to reset. Hover over a name or focus it with Tab to read it. Click it to choose a name to copy. **+N** lists only the remaining names.
- **Author avatars** — Open the eye menu in History and click the label next to **Show author avatars**. **Online avatars** is on by default. GitHalo remembers your choice for each repository after a restart. When enabled, it can match missing pictures using public commits or email-based lookups. Local pictures take priority. Right-click an avatar to check its source or choose a local picture. **More options** lets you apply your choice as the default and manage downloaded pictures. [Avatar privacy](PRIVACY.md)
- **Choose what to commit.** In the default **Merged View**, checking a file records your selection without staging it. An orange `U` marks untracked files. Switch to **Staged / Unstaged** to stage, unstage, or commit by file or hunk. A `−` indicates partial staging. GitHalo rechecks the index and selection when committing. Use `⌘Enter` / `Ctrl+Enter`, review before committing, reuse a message, or set `-s`, `--no-verify`, or a Conventional Commits prefix.
- **Edit an unstaged diff.** In the Commit view, edit working-tree text in a split or unified diff. Saving changes only the working file and preserves staged content. Supported files use UTF-8 without a BOM and consistent line endings, up to 2 MiB, 50,000 lines, and 8 KiB per line.
- **Full-Featured Branches & Tags Tree**: Browse `HEAD`, `Local`, `Remote`, and `Tags` with `/` directory grouping, favorites pinning, real-time filtering, click-to-filter history, and rich context actions (checkout remote tracking branch, Checkout & Rebase, Compare, Diff with Working Tree, rename `F2`, and safe delete).
- **Tag locations** — When the expanded Tags list or tags in commit details are visible in the active window, GitHalo checks the selected remote in the background. Both views share the result for five minutes and keep the previous icons while refreshing. A successful manual Fetch also rechecks tags for the active repository. Hover over a monitor (local only), cloud (remote only), checked cloud (matching) or warning (different objects) to see the target and check time. A question mark means you need to select a remote or the check failed without a saved result. Click refresh beside Tags to retry. The check reads refs without downloading objects or changing tags.
- **Interactive Rebase & Guided Recovery**: Visual Interactive Rebase (`Pick`, `Reword`, `Squash`, `Fixup`, `Drop`, reorder) plus standard Rebase (`--autostash`). Mid-operation conflict banners persist across restarts with `Continue`, `Skip`, and confirmed `Abort`.
- **Built-In 3-Way Conflict Resolver**: Inspect `Base`, `Yours`, and `Theirs` with operation-aware labels (Merge, Rebase, Cherry-pick, Revert), accept either or both sides, or edit the merged result directly in the built-in multi-line editor before staging.
- **Review a merge before committing** — Choose **No fast-forward → Review then commit**. GitHalo runs `--no-ff --no-commit`, updating the working tree and index while keeping the current branch in place. Review the diff, stage any adjustments and edit the merge message. Finishing commits the entire index with both parents, even if a fast-forward was possible. Back up any work you want to keep before aborting, including newly staged files.
- **Other history actions** — Standard, fast-forward-only and squash merges, cherry-pick with `-x` and `-m`, undo commit (`--soft HEAD^`), reset (Soft, Mixed, Hard, Keep), and revert with conflict recovery.
- **Unified Shelving — Stash & Independent Shelf** *(via the `Stash | Shelf` segmented switch in the `Stash` view)*:
  - **Stash**: Inspect staged, unstaged, and untracked layers separately with per-file Diffs; Apply, Pop, Drop, or restore from original base into a new branch.
  - **Shelf**: Patch-based shelving stored under `<git-common-dir>/githalo-shelf/` without touching `refs/stash` — selectively shelve files, preview patches, unshelve (keep or remove), and delete.
- **Remotes, Tags, Default Clone Directory & Per-Repo Git Routing**: Clone with a configurable **default local clone directory** (auto-inferring repo names from HTTPS/SSH URLs), Init, manage multiple Remotes and branch upstreams, create/push/delete lightweight & annotated Tags, Pull with strategy choice (`--ff-only`, `Merge`, `Rebase --autostash`), and verify exact Push destinations (including forks whose push remote differs from upstream) with `--force-with-lease` and `Push up to commit`. Configure a global default Git binary or override specific repositories/parent directories with zero-disk-I/O longest-prefix routing, **automatic parent-to-subrepo inheritance**, async version probing, and automatic `PATH` augmentation on macOS/Unix GUI launches.

### 3. Reviewing diffs and editing files

- **Large diffs.** Commit, working tree, Stash, and Shelf views draw visible rows first, showing text and word changes while `syntect` adds syntax colors in the background. Each side has its own parser, reset per hunk. Depth and time limits bound the highlighting work.
- **Full-file diffs.** In fullscreen history diffs, select another changed file in the left pane or toggle **Files** to give the code more room. In a narrow window, the list opens over the diff. Press `Esc` to close the list, then again to return to the last file you selected. Use the toolbar arrows to move between hunks (↑ ↓) or files (← →), or drag the overview ruler. Display whitespace or ignore whitespace changes. Stage, unstage, and revert controls depend on the current view and eligible changes.
- **Native Visual Image Diff & Read-Only Project Image Preview**:
  - Works seamlessly across **Commit History, Index (Staged), Working Tree, and Stashes**, supporting `PNG`, `JPEG`, `GIF`, `WebP`, `BMP`, and `ICO` (with Git LFS pointer detection, byte/dimension/pixel safety limits, and background-thread decoding with stale-result checks).
  - Switch between **Compare (side by side)** and **Swipe (draggable split divider)** modes with scroll-wheel zoom, Fit / Actual pixels (`1:1`), drag-to-pan, a **transparency checkerboard toggle**, and resolution/format/bit-depth/size metadata. Clicking any image in **Files** also opens a crisp read-only preview.
- **Code & Diff preferences** — Search installed fonts and preview a face in the sample diff by hovering or using the arrow keys. Click or press Enter to apply it across code views. Press Esc or click outside to cancel. Click the font size for presets, use the stepper for 10–22 px, or zoom with `⌥⌘= / - / 0` or `Ctrl+Alt+= / - / 0`. Adjust line height, tab width, and diff and editor defaults on the same page.
- **Flexible Commit Details Dock, Multi-Commit Net Diff & Batch Operations**: Dock Commit Details on the right or **below the Commit Log in a widescreen split** with persisted splitter height. Select contiguous or non-contiguous commits (`Shift+Click`, `Cmd/Ctrl+Click`, `Shift+↑/↓`, `Cmd+A`) to inspect true net changes or aggregated diffs using `git log --stdin` and `git diff-tree --stdin` in batches — plus one-click batch Cherry-pick, Revert, Compare, Copy, and async containing branches/tags badges.
- **Integrated Native Code Editor & Git Gutter**: Browse project files with 30+ color-coded vector icons and edit directly in a native GPUI code editor featuring async `syntect` syntax highlighting (50+ languages including embedded HTML `<style>`/`<script>`), undo/redo, smart indentation, IME input, Find & Replace (`⌘F`/`⌥⌘F`), Go to Line (`⌘G`), Soft-Wrap, bookmarks (`F3`), **inline Git Blame gutter**, and **real-time Git change markers with single-hunk diff preview & undoable rollback**.
- **Preview files without filling the tab bar.** Click a file in **Files** to open it in one temporary, read-only tab with an italic label. Double-click the file or its tab to keep it open and edit supported text files. **History** keeps your selected commit while you browse.
- **Resize the file tree.** Drag its right edge to adjust the width. GitHalo remembers it across repositories and restarts. Double-click the edge to restore automatic sizing.
- **Find files in the current working tree** by name or relative path, including files in collapsed folders. Type `login/ts` or `lgn/idx` to find `src/pages/Login/index.tsx`. Exact paths rank first. Click the scrollbar track or drag the thumb to jump through all results. Use ↑ and ↓ to select, click to preview, Enter or double-click to keep the file open, and the target icon to reveal a file in the tree. Esc clears the search and restores your previous tree view.
- **Git ignore indicators** — The tree dims ignored files and folders. Hover over the crossed-out eye on a selected item to see what it means. Search includes untracked files by default. Turn on **Include ignored** for the current search to include files ignored by Git.
- **Antialiased Bezier Commit Graph, Flexible Timestamps & Structured Search**: Curvature-continuous dual-cubic Bezier curves aligned to device pixels and cached as background-rasterized tiles, double-ring `HEAD` markers, muted Conventional Commit prefixes, author avatars, and one-click relative vs. local timestamps (click the clock/calendar beside **When**, synced globally across repos and file histories; hover or open details for seconds). Filter with keywords or `author:`, `branch:`, `after:`, `before:`, inspect tabbed **File History / Line-by-Line Blame**, and compare arbitrary revisions.

### 4. Tab switching, background work, and local Git

- **Switch repositories.** On a return visit, restore the target worktree’s cached history and counts when available, then validate in the background. Rapid switches discard stale results. Writes require a separate check of live state.
- **Background tasks.** Git queries, image decoding, and syntax highlighting run in the background. Pull and push can run concurrently across independent repositories, with one operation at a time per repository. Follow progress in the toolbar and sidebar.
- **Windows and WSL2.** Add a repository under `\\wsl.localhost\<distro>\...` or `\\wsl$\<distro>\...`. GitHalo recognizes these paths without probing the disk, then uses `wsl.exe -d <distro> --exec` to invoke Git inside the distribution. Open a terminal there or configure a Linux Git path per repository.
- **Native Desktop Craft (macOS, Windows & Ubuntu), Quiet Updates & Adaptive Scaling**: Full 7-group native macOS menu bar, outbound folder drag from sidebar repos into Terminal/Finder/editors, Windows x64 installer and portable ZIP (with SHA-256 verified updates), Ubuntu amd64 `.deb` packages, **quiet hourly background update checks**, status-bar hover previews, and persisted adaptive UI scaling (`90%`–`130%`).
- **Git configuration and language.** GitHalo runs local `git` with its SSH, GPG, hook, `includeIf`, and credential helper settings. Follow the system language or choose English or Simplified Chinese.

---

## Visual Walkthrough

All screenshots below are native dark-theme captures — select any image to view it at full resolution. GitHalo also supports Light theme and automatic system appearance switching.

<table>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/screenshots/en-image-diff.png"><img src="docs/screenshots/en-image-diff.png" alt="Visual image diff · Drag the swipe divider to compare before and after images with transparency grid, zoom, pan, and metadata" width="100%" /></a>
      <br /><strong>Visual Image Diff (Swipe &amp; Transparency Grid)</strong><br />Compare image revisions side by side or with a draggable swipe divider across History, Index, Worktree, and Stash, complete with zoom, pan, and checkerboard preview.
    </td>
    <td width="50%" valign="top">
      <a href="docs/screenshots/en-branches.png"><img src="docs/screenshots/en-branches.png" alt="Three-position branches and tags tree · Dock beside History to browse local branches, remotes, and tags and filter commits" width="100%" /></a>
      <br /><strong>Three-Position Branches &amp; Tags Tree</strong><br />Dock the tree beside History (or below repos / hidden) to browse local branches, remotes, and tags and filter commits in one click.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/screenshots/en-commit-diff.png"><img src="docs/screenshots/en-commit-diff.png" alt="Select files without staging them first and review a side-by-side word diff" width="100%" /></a>
      <br /><strong>Selective commits</strong><br />Check files without staging them first, review word-level changes, or stage individual hunks.
    </td>
    <td width="50%" valign="top">
      <a href="docs/screenshots/en-fullscreen-diff.png"><img src="docs/screenshots/en-fullscreen-diff.png" alt="Fullscreen full-file diff viewer · Review changes in full context with preserved hunk controls and draggable overview ruler" width="100%" /></a>
      <br /><strong>Fullscreen Full-File Diff Viewer</strong><br />Review changes in complete file context with preserved per-hunk actions, a draggable overview ruler, and split/unified switching.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/screenshots/en-files-editor.png"><img src="docs/screenshots/en-files-editor.png" alt="Project files and integrated editor · Browse with color-coded icons, edit with Git gutter markers, or view read-only image previews" width="100%" /></a>
      <br /><strong>Project Files &amp; Integrated Code Editor</strong><br />Edit code directly or inspect read-only image previews; gutter markers highlight local changes alongside File History and inline Blame.
    </td>
    <td width="50%" valign="top">
      <a href="docs/screenshots/en-located.png"><img src="docs/screenshots/en-located.png" alt="Cross-repository locate and return · Jump directly to a commit without checking out a branch, with one-click return controls" width="100%" /></a>
      <br /><strong>Cross-Repo Locate &amp; Round-Trip Return</strong><br />Jump straight from cross-repository search into a commit graph without switching branches, then return to results or restore the tab's previous view.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/screenshots/en-worktree.png"><img src="docs/screenshots/en-worktree.png" alt="First-class linked worktrees · Track local changes and ahead/behind divergence across parallel branch directories" width="100%" /></a>
      <br /><strong>First-Class Linked Worktrees</strong><br />Keep parallel branch directories organized with live local-change counts and <code>↓ / ↑</code> divergence from main; switch in with one click.
    </td>
    <td width="50%" valign="top">
      <a href="docs/screenshots/en-worktree-sync.png"><img src="docs/screenshots/en-worktree-sync.png" alt="Worktree sync preview · Review destination directory, base branch, incoming commits, and recommended sync strategy" width="100%" /></a>
      <br /><strong>One-Click Worktree Sync Preview</strong><br />Verify the destination directory, base branch, and incoming commits before running Fast-Forward, Rebase <code>--autostash</code>, or Merge.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/screenshots/en-stash.png"><img src="docs/screenshots/en-stash.png" alt="Unified Stash and independent Shelf · Inspect staged, unstaged, and untracked patches before restoring" width="100%" /></a>
      <br /><strong>Unified Stash &amp; Independent Shelf</strong><br />Preview staged, unstaged, and untracked layers before Apply or Pop, or switch to Shelf to save selected files as standalone patches.
    </td>
    <td width="50%" valign="top">
      <a href="docs/screenshots/en-code-settings.png"><img src="docs/screenshots/en-code-settings.png" alt="Code and Diff typography settings · Adjust monospace font, size, line height, and tab width with a live Diff preview" width="100%" /></a>
      <br /><strong>Code &amp; Diff</strong><br />Preview a font, size, line height, and tab width before applying changes.
    </td>
  </tr>
</table>

---

## Performance

### Returning to a tab with 100 repositories open

We opened 100 local sample repositories in 100 tabs on an Apple Silicon Mac with an optimized development build. Each run started on tab 1 and visited tabs 2, 3, then 2 again. **7.1 ms** was the median time to draw cached history on that second visit to tab 2. Validation continued in the background.

| Scenario | Selection updated | First draw with history | Draw after checks |
| --- | ---: | ---: | ---: |
| First visit | **0.22 ms** | **92.7 ms** | 235.9 ms |
| Return to a recent tab | **0.16 ms** | **7.1 ms** | 218.0 ms |
| Six rapid switches (landing on unseen repo) | **0.33 ms** | **94.8 ms** | 295.7 ms |

> All times start just before the first selection. Each column reports the median of three runs, excluding display refresh. [Method and samples](docs/interaction-performance.md#how-the-readme-timings-were-sampled)

### Six downloads for v0.10.21

The [v0.10.21 release](https://github.com/chobitsX/githalo/releases/tag/v0.10.21) has signed and notarized DMGs for Apple Silicon (**16.2 MiB**) and Intel (**17.4 MiB**). Windows x64 offers an installer (**12.2 MiB**) and a portable ZIP (**16.1 MiB**). The Ubuntu amd64 DEB is **16.8 MiB** and the Linux x86-64 AppImage is **20.6 MiB**.

### Earlier performance samples

These measurements used different builds and workloads during development.

- **Diff highlighting.** Background syntax highlighting took about **52 ms** for one 17,526-line JavaScript sample with 30 hunks. This measures highlighting alone.
- **Cross-branch aggregation.** For the same 31 commits, batching reduced the subprocess count from at least 97 to 3 and elapsed time from about **1.6 s** to **15 ms**.
- **Commit graph curves.** Median CPU time to prepare curves and submit drawing work dropped from **318.6 µs** to **28.0 µs** at common lane widths. At wider spans it changed from 599.0 µs to 588.9 µs.
- **Debug build.** Time to the first interactive frame was 232–402 ms. Steady-state RSS was 68.7–69.4 MiB.
- **Eight-repository workspace.** Medians of three warm-cache runs in an earlier release build.
  - Reopen persisted SQLite registry & groups: **3.1 ms**
  - Expand group to all 8 local `↓ / ↑` counts ready: **463.7 ms**
  - Switch repository to first parsed text Diff: **184.0 ms**
  - Concurrent local bare-remote Fetch across all 8 repos: **860.2 ms**

> The eight-repository benchmark used an Apple Silicon Mac, Git 2.50.1, and the offline fixture `client/src/git/fixtures/sync.bundle`. Run the following from the project root to measure workspace events for eight repositories. The 100-tab draw timings use the separate method above.

```bash
cd client
cargo test --release --locked --no-default-features --test integration first_release_timings -- --ignored --nocapture
```

---

## Keyboard Shortcuts

| macOS | Windows / Linux | Action |
| --- | --- | --- |
| `⌘O` | `Ctrl+O` | Add a local repository |
| `⌘1` | `Ctrl+1` | Show repositories and return to History |
| `⌘2` / `⌘3` / `⌘4` / `⌘5` | `Ctrl+2` / `Ctrl+3` / `Ctrl+4` / `Ctrl+5` | Open Files, Commit, Worktree, or Stash (including Shelf), respectively |
| `⌘\` | `Ctrl+\` | Show or hide the global repository sidebar |
| `⌘B` | `Ctrl+B` | Switch branch tree positions, or restore the last position if hidden |
| `⌘L` | `Ctrl+L` | Focus history search & filter |
| `⌘K` / `⇧⌘K` | `Ctrl+K` / `Ctrl+Shift+K` | Open Commit / review a push |
| `⌘T` | `Ctrl+T` | Open the Pull dialog |
| `⇧⌘P` | `Ctrl+Shift+P` | Find an action or setting in the `···` menu |
| `⌘S` | `Ctrl+S` | Save the file in the built-in editor |
| `⌘=` / `⌘-` / `⌘0` | `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Zoom UI scale (`90%`–`130%`) / reset; add `Option` / `Alt` to adjust code & Diff font size (`10–22px`) |
| `←` / `→` | `←` / `→` | Move between files in the full-width commit diff |

---

## Installation & Quick Start

GitHalo requires **Git 2.43+**. Install via Homebrew on macOS or download a package from **[GitHub Releases](https://github.com/chobitsX/githalo/releases/latest)**. Launch GitHalo and press `⌘O` / `Ctrl+O` to add a local repository.

### macOS

On macOS 13 or later, the [official Homebrew cask](https://formulae.brew.sh/cask/githalo) selects the right build for your Mac (Apple Silicon or Intel). Run this command in Terminal.

```sh
brew install --cask githalo
```

To install manually, download the `.dmg` for your Mac from [GitHub Releases](https://github.com/chobitsX/githalo/releases/latest) and drag **GitHalo.app** into `/Applications`.

- **Apple Silicon (M1 / M2 / M3 / M4+)**: `GitHalo-<version>-macos-arm64.dmg`
- **Intel Mac (x86_64)**: `GitHalo-<version>-macos-x86_64.dmg`

In-app **Check for Updates** automatically matches and SHA-256 verifies the package for your Mac's architecture.

> **Signed & Apple-Notarized:** Official macOS release builds are signed with an Apple Developer ID certificate (Hardened Runtime), notarized by Apple, and stapled for offline Gatekeeper verification — drag to `/Applications` and open directly with no quarantine warnings.

### Windows x64 & WSL2

Install Git for Windows and ensure `git` is on PATH. Choose either package:

- **Installer** `GitHalo-<version>-windows-x86_64-setup.exe`: supports English and Simplified Chinese, installs for the current user without administrator rights, and offers custom destination and optional desktop shortcut. Uninstalling preserves repositories and preferences.
- **Portable ZIP** `GitHalo-<version>-windows-x86_64.zip`: extract to its own directory, keep all included DLLs together, and run **GitHalo.exe**.

Both packages start with `%LOCALAPPDATA%\githalo`. Windows packages currently have no Authenticode signature, so Windows may show an unknown-publisher warning.

**Keeping your workspace across Windows reinstalls**

1. In the ZIP build, go to **Preferences → Workspace & Tools → App data → Manage…**. Choose **Alongside GitHalo** for `GitHaloData` next to the program, or **Custom folder** on a local drive that will survive the reinstall. Keep the program folder writable.
2. **Copy & restart** copies the repository list, groups, notes, common preferences and local avatars. The original stays in place and the copies do not sync. Check your proxy, Git and terminal settings afterwards. Automatic fetch, online avatars and automatic update checks start disabled in the new copy. Back up the actual Git repositories separately.
3. After reinstalling, run the program from the preserved folder. If you extracted a fresh copy, select **Restore from folder…** on the welcome screen or **Use existing data…** in the location settings. Check the counts and select only a trusted folder. A missing drive prompts you to reconnect or locate the folder. If repository paths changed, relink the affected repositories.
4. **Check for Updates** selects a verified ZIP for this distribution. Quit before extracting over the old program directory. Keep `GitHalo.zip-info`, your `GitHalo.data.ini` location record and your data folder. The installer continues to use the Windows user folder. Explicit `GITHALO_DB` or legacy `GIT_CLIENT_DB` paths take precedence over the location selector.

**Native WSL2 Repositories:** Add or drop repositories under `\\wsl.localhost\<distro>\...` or `\\wsl$\<distro>\...`. GitHalo automatically routes Git commands to Linux `git` inside that distribution via windowless `wsl.exe --exec`, opens WSL terminals in the Linux directory, and supports per-repo Linux Git binary overrides. If Windows Git reports a path-length limit during clone or init, choose a shorter root such as `D:\repos`.

<details>
<summary>Build Windows packages locally</summary>

To build a portable ZIP locally, run `.\client\windows\package.ps1` in an x64 Visual Studio Developer PowerShell with Rust, the C++ desktop tools, and a Windows SDK installed. The script writes the ZIP and its SHA-256 file to the Cargo target directory under `packages`.

To build both formats, install Inno Setup 7.1.1 and run `.\client\windows\package.ps1 -Installer -IsccPath 'C:\path\to\ISCC.exe'`. To package an existing ZIP without rebuilding Rust, use `.\client\windows\installer.ps1 -ArchivePath 'C:\path\to\GitHalo-<version>-windows-x86_64.zip' -IsccPath 'C:\path\to\ISCC.exe'`. Both formats include the required C++ runtime DLLs and a SHA-256 file.

</details>

### Ubuntu amd64

Download `GitHalo-<version>-linux-amd64.deb` and its matching `.sha256` file from the [latest release](https://github.com/chobitsX/githalo/releases/latest) into a folder containing only this pair. The release workflow checks installation on Ubuntu 24.04 and 26.04 for x86-64. When dependencies are already installed:

```bash
sha256sum --check GitHalo-*-linux-amd64.deb.sha256 &&
  sudo dpkg -i ./GitHalo-*-linux-amd64.deb
```

For a first install or missing dependencies, use APT (via a temporary copy so `_apt` does not need permissions on a private Downloads folder):

```bash
(
  set -e
  sha256sum --check GitHalo-*-linux-amd64.deb.sha256
  package=$(mktemp --tmpdir=/tmp --suffix=.deb)
  trap 'rm -f -- "$package"' EXIT
  cp ./GitHalo-*-linux-amd64.deb "$package"
  chmod 0644 "$package"
  sudo apt install "$package"
)
```

### Linux x86-64 AppImage

For distributions without DEB support, choose a [release](https://github.com/chobitsX/githalo/releases) that lists an AppImage. Save `GitHalo-<version>-linux-x86_64.AppImage` and its matching `.sha256` in a directory containing only this pair. Run as your normal user. Ubuntu users can also [install the DEB](#ubuntu-amd64).

```bash
sha256sum --check GitHalo-*-linux-x86_64.AppImage.sha256 &&
  chmod +x GitHalo-*-linux-x86_64.AppImage &&
  ./GitHalo-*-linux-x86_64.AppImage
```

Requires x86-64 Linux, glibc 2.35 or newer, Git 2.43+, a Wayland or X11 desktop, a Vulkan-capable driver, libxcb and system fonts. File dialogs use the desktop portal. The AppImage uses your system Git, credential helpers and SSH configuration. It shares workspace data and preferences with the DEB. To update, quit GitHalo, verify the new file, replace the old one and make it executable.

Normal startup uses FUSE to read files on demand. If FUSE is unavailable, run `./GitHalo-*-linux-x86_64.AppImage --appimage-extract-and-run`. For frequent use, run the AppImage with `--appimage-extract` once in an empty directory and launch `./squashfs-root/AppRun` to avoid unpacking it each time.

### Build & Run from Source

Use stable Rust with Rust 2024 edition support. On macOS, install Xcode Command Line Tools. See [CONTRIBUTING.md](CONTRIBUTING.md) for platform dependencies.

```bash
git clone https://github.com/chobitsX/githalo.git
cd githalo

# Build and launch the optimized release binary
cargo run --release --manifest-path client/Cargo.toml --locked
```

Useful runtime environment variables:

```bash
# Choose the language when Preferences is set to Follow System ("en" or "zh")
GITHALO_LANG=en ./client/target/release/githalo

# Override appearance theme ("light" or "dark"; defaults to OS appearance)
GITHALO_THEME=light ./client/target/release/githalo

# Point to an isolated SQLite workspace database
GITHALO_DB=/tmp/githalo-demo.sqlite3 ./client/target/release/githalo
```

Workspace registrations, group memberships, and fetch history are stored locally, with UI preferences alongside in `preferences.ini`:

- **macOS**: `~/Library/Application Support/githalo/workspace.sqlite3`
- **Windows**: `%LOCALAPPDATA%\githalo\workspace.sqlite3`

---

## Platform Support & Roadmap

| Platform | Status | Notes |
| --- | --- | --- |
| **macOS (Apple Silicon)** | [Homebrew or DMG](#macos) | 782 tests passed in the default desktop suite before the [v0.10.21 release](https://github.com/chobitsX/githalo/releases/tag/v0.10.21) |
| **macOS (Intel x64)** | [Homebrew or DMG](#macos) | Dedicated signed & notarized `macos-x86_64.dmg` built via GPUI Metal backend |
| **Ubuntu amd64** | Prebuilt DEB | [Installation instructions](#ubuntu-amd64) · Window controls tested in a virtual GNOME Wayland session |
| **Other Linux distributions** | Experimental | [x86-64 AppImage](#linux-x86-64-appimage) or native Wayland / X11 builds from source |
| **Windows (x64 & WSL2)** | Tested on Windows 11 | Native GPUI desktop client with WSL2 `wsl.exe` auto-routing, installer, and portable ZIP |

**Upcoming Focus Areas**
- Custom themes & user-defined color schemes
- Git Submodules & Git LFS management
- Additional Linux package formats

---

## Contributing

Contributions are warmly welcomed! See [CONTRIBUTING.md](CONTRIBUTING.md) for architecture notes, offline test fixtures, and PR guidelines.

```bash
cd client
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

---

## Acknowledgments

- **[Zed Industries / GPUI](https://github.com/zed-industries/zed)** for the high-performance Rust GPU UI framework (`Apache-2.0`).
- **[Rebased](https://github.com/DetachHead/rebased)** (`1.1.24`) as the workflow and interaction baseline that inspired GitHalo's clean-room Rust implementation.
- **[Scap](https://github.com/zed-industries/scap)** for the public Git history used in the offline test fixture (`MIT`).
- **[LINUX DO](https://linux.do)** — an open-source and developer community where GitHalo is shared and discussed.

See [NOTICE](NOTICE) for full third-party attribution details.

## License

GitHalo is licensed under the [Apache License, Version 2.0](LICENSE).

See the [Privacy Policy](PRIVACY.md) for local storage, network connections, and data controls.
