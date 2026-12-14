<p align="center">
  <img src="docs/design/githalo-logo.svg" width="92" height="92" alt="GitHalo" />
</p>

<h1 align="center">GitHalo</h1>

<p align="center">
  <strong>Work across Git repositories in one window.</strong><br />
  Group repositories, keep tabs open, and trace a change across services.
</p>

<p align="center">
  <strong>English</strong> · <a href="README_ZH.md">简体中文</a>
</p>

<p align="center">
  <a href="https://github.com/chobitsX/githalo/releases/latest">Download</a> ·
  <a href="#installation--quick-start">Install</a> ·
  <a href="#search-across-repositories">Search across repositories</a> ·
  <a href="#visual-walkthrough">Screenshots</a> ·
  <a href="#keyboard-shortcuts">Shortcuts</a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-2024%20Edition-orange?logo=rust" alt="Rust 2024" />
  <img src="https://img.shields.io/badge/UI-GPUI%20(GPU%20Accelerated)-2ea043" alt="GPUI" />
  <img src="https://img.shields.io/badge/License-Apache--2.0-blue" alt="Apache-2.0 License" />
  <img src="https://img.shields.io/badge/macOS-Apple%20Silicon%20%26%20Intel-1f6feb?logo=apple" alt="macOS Apple Silicon & Intel" />
  <img src="https://img.shields.io/badge/Windows-x64%20%26%20WSL2-0078d4?logo=windows" alt="Windows x64 & WSL2" />
  <img src="https://img.shields.io/badge/Ubuntu-amd64-E95420?logo=ubuntu&logoColor=white" alt="Ubuntu amd64" />
</p>

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/en-dashboard-light.png" />
  <img src="docs/screenshots/en-dashboard.png" alt="Repositories grouped by project. The web-app and payment-core tabs stay open while the order-api preview shows branches, commit history, and changed files." width="100%" />
</picture>

GitHalo is an open-source desktop Git client built with **Rust and GPUI** for macOS, Windows, WSL2, and Ubuntu. It runs your local Git executable and uses your SSH agent, credential helpers, signing settings, and hooks. The interface supports English and Simplified Chinese.

> Screenshots use local sample repositories and a [build from `f3c268e`](https://github.com/chobitsX/githalo/tree/f3c268e3c0df4d79f084b879823c61e71db6ffb1). [Light theme](docs/screenshots/en-dashboard-light.png) · [Dark theme](docs/screenshots/en-dashboard.png) · [Build from source](#build--run-from-source)

## Working across repositories

**The sidebar lists every repository. The tab strip holds the ones you're working on.** If you're integrating `web-app` with `payment-core`, keep both open. You can still peek at the tax calculation in `order-api` without losing your place.

| Task | How it works |
| --- | --- |
| Browse a few repositories | Click a name in the sidebar. Each new preview reuses a **single preview tab**. Clicking an open repository selects its existing tab. |
| Keep several open | Double-click a repository name or its preview tab. GitHalo restores these tabs on restart. Click `×` or middle-click a tab to close it. The repository stays in the sidebar. |
| Find a repository | Use `+` next to the tabs to search by name, path, or branch. Tabs shrink to fit, then scroll horizontally. Use the arrows to scroll or click the tab count on the right to search open tabs. |
| Find work that needs attention | Filter by **All**, **Changes**, or **Sync**. In the screenshot, `↓1 ↑2` means `order-api` is one commit behind its upstream and two ahead. |
| Make room for history or code | Click the layout icon just left of **Files** to move the branch tree below the repositories, beside the history, or out of view. Shift-click to cycle backwards or right-click to choose a position. |

Each tab remembers its view, history filter, selected commit, and scroll position as you switch. Starting a commit message keeps the preview tab open automatically. Drafts stay with their worktree in the current window.

To get started, drop a directory containing several repositories into the window and choose which ones to group. You can nest child repositories under a parent and expand them with the arrow or the child count. Use the `+` in the sidebar to add a repository or create a group.

The gradient under the active tab follows your selection. Turn on **Reduce motion** under **Preferences → Workspace** to disable the transition.

## Search across repositories

**A checkout total changed. Did the fix land in the web app, the order service, or the payment service?** Type `checkout` in **History** and click **Search repositories** beside the search field. The first search carries over the term and covers the last seven days in open tabs. The search icon on a group header starts with that group instead.

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/en-cross-search-light.png" />
  <img src="docs/screenshots/en-cross-search.png" alt="Twelve checkout commits from three repositories, sorted by date. Selecting the web-app receipt fix reveals the added credit line in Checkout.tsx." width="100%" />
</picture>

1. **Choose a scope.** Pick repositories and dates, then search commit subjects, bodies, or hashes. The search reads local branches and remote-tracking branches. Run **Fetch** first if you need newer remote commits.
2. **Inspect the change.** Click a result or press `↑` / `↓`. Select a file to preview its diff. Here, `web-app` adds credit to the receipt while `order-api` changes when tax is calculated.
3. **Follow a result.** Choose **Locate in repository** to open the commit in its history without checking out a branch. The [bar above the commit graph](docs/screenshots/en-located.png) lets you go **Back to results** or **Return to previous view** to restore that tab's earlier state.

You can stop a search at any time. If some repositories fail, browse the results already available and retry just the failed repositories.

## Visual walkthrough

Select a screenshot to open it at full size. You can hide the repository sidebar while keeping the branch tree visible in History. The Commit and Files examples hide the repository sidebar.

<table>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/screenshots/en-branches.png"><img src="docs/screenshots/en-branches.png" alt="Branches and tags · Move the tree beside History to see local branches, remotes, and tags. Select a branch to filter the log." width="100%" /></a>
      <br /><strong>Branches and tags</strong><br />Move the tree beside History to see local branches, remotes, and tags. Select a branch to filter the log.
    </td>
    <td width="50%" valign="top">
      <a href="docs/screenshots/en-files-editor.png"><img src="docs/screenshots/en-files-editor.png" alt="Files and editor · Open checkout.rs in the file tree. Gutter markers show local changes. Use file history and Blame to find their origin." width="100%" /></a>
      <br /><strong>Files and editor</strong><br />Open checkout.rs in the file tree. Gutter markers show local changes. Use file history and Blame to find their origin.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/screenshots/en-commit-diff.png"><img src="docs/screenshots/en-commit-diff.png" alt="Selective commits · Three files changed, but only checkout.rs is checked. Select individual hunks in the diff for a smaller commit." width="100%" /></a>
      <br /><strong>Selective commits</strong><br />Three files changed, but only checkout.rs is checked. Select individual hunks in the diff for a smaller commit.
    </td>
    <td width="50%" valign="top">
      <a href="docs/screenshots/en-fullscreen-diff.png"><img src="docs/screenshots/en-fullscreen-diff.png" alt="Full-file diff · Review the shipping change in context. Jump between changes with the overview ruler and switch between split and unified views." width="100%" /></a>
      <br /><strong>Full-file diff</strong><br />Review the shipping change in context. Jump between changes with the overview ruler and switch between split and unified views.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/screenshots/en-worktree.png"><img src="docs/screenshots/en-worktree.png" alt="Linked worktrees · Keep main, refunds, and shipping in separate directories. See local changes and how far each branch is ahead or behind." width="100%" /></a>
      <br /><strong>Linked worktrees</strong><br />Keep main, refunds, and shipping in separate directories. See local changes and how far each branch is ahead or behind.
    </td>
    <td width="50%" valign="top">
      <a href="docs/screenshots/en-worktree-sync.png"><img src="docs/screenshots/en-worktree-sync.png" alt="Sync preview · Check the destination directory, base branch, and incoming commits before choosing a sync strategy." width="100%" /></a>
      <br /><strong>Sync preview</strong><br />Check the destination directory, base branch, and incoming commits before choosing a sync strategy.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/screenshots/en-stash.png"><img src="docs/screenshots/en-stash.png" alt="Stash and Shelf · Inspect the free-shipping patch before applying it. Switch to Shelf to set aside just the files you choose." width="100%" /></a>
      <br /><strong>Stash and Shelf</strong><br />Inspect the free-shipping patch before applying it. Switch to Shelf to set aside just the files you choose.
    </td>
    <td width="50%" valign="top">
      <a href="docs/screenshots/en-code-settings.png"><img src="docs/screenshots/en-code-settings.png" alt="Code &amp; Diff · Preview the diff as you adjust font size, line height, and tab width." width="100%" /></a>
      <br /><strong>Code &amp; Diff</strong><br />Preview the diff as you adjust font size, line height, and tab width.
    </td>
  </tr>
</table>

## Everyday Git workflows

- **Sync by project.** A repository can belong to multiple groups. Fetch one repository, its nested repositories, or a whole group in the background. Schedule automatic fetches and follow live Pull and Push progress. Tasks stay with their original worktree when you switch tabs.
- **Build a focused commit.** Check files in the combined list to choose what to commit while leaving the Git index untouched. You can also use separate staged and unstaged lists, work by file or hunk, and review the diff before committing.
- **Read history.** Filter a single repository with `author:`, `branch:`, `after:`, and `before:`. Select consecutive commits for a net diff or combine changes from separate commits. Dock details to the right or below the graph. Click the clock or calendar to switch between relative and local times.
- **Work in parallel.** Create, open, and manage linked worktrees in **Worktree**. In **Stash**, keep or remove an entry after applying it, or switch to **Shelf** to save selected files as a separate patch and restore them individually.
- **Edit history.** Reorder, reword, squash, or drop commits in an interactive rebase. GitHalo also supports Merge, Cherry-pick, Revert, and Reset. Resolve conflicts in a three-way editor with the base, current, and incoming versions, then continue or abort.
- **Configure each repository.** Manage remotes, upstreams, branches, and tags. Set a default clone directory and override the Git executable per repository. Review the actual destination before pushing, including when it differs from the upstream.

## Performance

When you return to a repository, GitHalo restores that worktree's history and counts while it checks for changes in the background. Unchanged Commit and Stash counts stay visible. Cached data cannot authorize a write. If you switch again, GitHalo discards obsolete reads.

| 100 tabs | Selected | History drawn | Checks done |
| --- | ---: | ---: | ---: |
| First visit | 0.22 ms | 92.7 ms | 235.9 ms |
| Return to a recent tab | 0.16 ms | 7.1 ms | 218.0 ms |
| Six rapid switches | 0.33 ms | 94.8 ms | 295.7 ms |

Each column measures elapsed time from the same navigation event. GitHalo updates the selection, draws readable history, then draws again after the background checks finish. The six-switch run ends on a previously unseen repository.

These are medians from three runs of an optimized development build with 100 local sample repositories on an Apple Silicon Mac. Timing excludes display refresh. Repository size, storage, and cache state affect results. [Measurement method and regression steps](docs/interaction-performance.md#repository-tabs-during-validation)

GitHalo draws visible rows in long lists and large diffs, then adds syntax highlighting in the background. To measure workspace loading, text diffs, and batch fetching separately at the data layer, run the following benchmark.

```bash
cd client
cargo test --release --locked --no-default-features --test integration first_release_timings -- --ignored --nocapture
```

## Keyboard shortcuts

| macOS | Windows / Linux | Action |
| --- | --- | --- |
| `⌘O` | `Ctrl+O` | Add a local repository |
| `⌘1` | `Ctrl+1` | Show repositories and return to History |
| `⌘2` / `⌘3` / `⌘4` / `⌘5` | `Ctrl+2` / `Ctrl+3` / `Ctrl+4` / `Ctrl+5` | Open Files, Commit, Worktree, or Stash (including Shelf), respectively |
| `⌘\` | `Ctrl+\` | Show or hide the repository sidebar |
| `⌘B` | `Ctrl+B` | Switch branch tree positions, or restore the last position if hidden |
| `⌘L` | `Ctrl+L` | Focus history search |
| `⌘K` / `⇧⌘K` | `Ctrl+K` / `Ctrl+Shift+K` | Open Commit / review a push |
| `⌘T` | `Ctrl+T` | Open the Pull dialog |
| `⇧⌘P` | `Ctrl+Shift+P` | Find an action in the `···` menu |
| `⌘S` | `Ctrl+S` | Save the file in the editor |
| `⌘=` / `⌘-` / `⌘0` | `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Zoom in, zoom out, or reset. Add Option / Alt to adjust code size |
| `←` / `→` | `←` / `→` | Move between files in the full-width commit diff |

## Installation & Quick Start

GitHalo requires **Git 2.43+**. Choose a package from [GitHub Releases](https://github.com/chobitsX/githalo/releases/latest). Launch GitHalo and press `⌘O` / `Ctrl+O` to add a local repository. If your release predates repository tabs, you can [build from source](#build--run-from-source).

### macOS

Download `GitHalo-<version>-macos-arm64.dmg` for Apple Silicon or `GitHalo-<version>-macos-x86_64.dmg` for Intel. Drag **GitHalo.app** into `/Applications`. Official packages are signed with an Apple Developer ID and notarized. **Check for Updates** matches and verifies the download for your Mac.

### Windows x64 & WSL2

Install Git for Windows and make sure `git` is on PATH. Choose one of the following packages.

- **Installer** `GitHalo-<version>-windows-x86_64-setup.exe` supports English and Simplified Chinese and installs for the current user. Choose a destination and an optional desktop shortcut. Uninstalling preserves repositories and preferences.
- **Portable ZIP** `GitHalo-<version>-windows-x86_64.zip` can be extracted to its own directory. Keep all included DLLs together and run **GitHalo.exe**. Earlier releases may only provide this ZIP.

Choose **Check for Updates → Download Update**. Once GitHalo verifies the SHA-256 checksum, open the package and follow the installer. Close the app when prompted. For portable updates, extract to a new folder and launch the new executable. The workspace lives in `%LOCALAPPDATA%\githalo`. Windows packages currently have no Authenticode signature, so Windows may show an unknown-publisher warning.

Add or drop a repository under `\\wsl.localhost\<distro>\...` or `\\wsl$\<distro>\...`. GitHalo invokes Linux Git in that distribution through `wsl.exe --exec` and can open a terminal there. You can override the Git executable per repository. If Windows Git reports a path length limit during clone or init, try a shorter root such as `D:\repos`.

<details>
<summary>Build Windows packages locally</summary>

To build a portable ZIP locally, run `.\client\windows\package.ps1` in an x64 Visual Studio Developer PowerShell with Rust, the C++ desktop tools and a Windows SDK installed. The script writes the ZIP and its SHA-256 file to the Cargo target directory under `packages`.

To build both formats, install Inno Setup 7.1.1 and run `.\client\windows\package.ps1 -Installer -IsccPath 'C:\path\to\ISCC.exe'`. To package an existing ZIP without rebuilding Rust, use `.\client\windows\installer.ps1 -ArchivePath 'C:\path\to\GitHalo-<version>-windows-x86_64.zip' -IsccPath 'C:\path\to\ISCC.exe'`. Both formats include the required C++ runtime DLLs and a SHA-256 file.

</details>

### Ubuntu amd64

Download `GitHalo-<version>-linux-amd64.deb` and its matching `.sha256` file from the [latest release](https://github.com/chobitsX/githalo/releases/latest) into a folder containing only this pair. The release workflow checks installation on Ubuntu 24.04 and 26.04 for x86-64. On a desktop with the dependencies installed, run the following commands in that folder.

```bash
sha256sum --check GitHalo-*-linux-amd64.deb.sha256 &&
  sudo dpkg -i ./GitHalo-*-linux-amd64.deb
```

For a first install or missing dependencies, use APT to resolve them. If `_apt` cannot read a private Downloads folder, give it access to a temporary copy of the package. Your home directory permissions stay unchanged.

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

### Build & Run from Source

To reproduce the screenshots, download the [matching source archive](https://github.com/chobitsX/githalo/archive/f3c268e3c0df4d79f084b879823c61e71db6ffb1.zip), extract it, and run just the `cargo run` command below from the project root. For the default branch, start with `git clone`.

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

GitHalo stores repository registrations, group memberships, and fetch history locally. UI preferences live alongside the database in `preferences.ini`.

- macOS uses `~/Library/Application Support/githalo/workspace.sqlite3`
- Windows uses `%LOCALAPPDATA%\githalo\workspace.sqlite3`

---

## Platform Support & Roadmap

| Platform | Status | Notes |
| --- | --- | --- |
| **macOS (Apple Silicon)** | Verified | Desktop UI and automated regression suite verified on Apple Silicon |
| **macOS (Intel x64)** | Prebuilt DMG | Dedicated signed & notarized `macos-x86_64.dmg` built via GPUI Metal backend |
| **Ubuntu amd64** | Prebuilt DEB | [Installation instructions](#ubuntu-amd64) · Window controls tested in a virtual GNOME Wayland session |
| **Other Linux distributions** | Experimental | Wayland / X11 builds from source |
| **Windows (x64 & WSL2)** | Tested on Windows 11 | Native GPUI desktop client with WSL2 `wsl.exe` auto-routing with installer and portable ZIP packages |

**Upcoming focus areas**
- Custom themes & user-defined color schemes
- Git Submodules & Git LFS management
- Additional Linux package formats and Homebrew Cask distribution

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

See [NOTICE](NOTICE) for full third-party attribution details.

## License

GitHalo is licensed under the [Apache License, Version 2.0](LICENSE).

See the [Privacy Policy](PRIVACY.md) for local storage, network connections, and data controls.
