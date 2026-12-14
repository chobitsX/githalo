<p align="center">
  <img src="docs/design/githalo-logo.svg" width="92" height="92" alt="GitHalo" />
</p>

<h1 align="center">GitHalo</h1>

<p align="center">
  <strong>在一个窗口里管理多个 Git 仓库</strong><br />
  按项目查看同步状态，保留常用仓库标签，跨仓追踪一次改动。
</p>

<p align="center">
  <a href="README.md">English</a> · <strong>简体中文</strong>
</p>

<p align="center">
  <a href="https://github.com/chobitsX/githalo/releases/latest">下载</a> ·
  <a href="#安装与快速开始">安装</a> ·
  <a href="#跨仓搜索">跨仓搜索</a> ·
  <a href="#界面实拍">界面实拍</a> ·
  <a href="#高频快捷键">快捷键</a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-2024%20Edition-orange?logo=rust" alt="Rust 2024" />
  <img src="https://img.shields.io/badge/UI-GPUI%20(GPU%20加速)-2ea043" alt="GPUI" />
  <img src="https://img.shields.io/badge/License-Apache--2.0-blue" alt="Apache-2.0 License" />
  <img src="https://img.shields.io/badge/macOS-Apple%20Silicon%20%26%20Intel-1f6feb?logo=apple" alt="macOS Apple Silicon & Intel" />
  <img src="https://img.shields.io/badge/Windows-x64%20%26%20WSL2-0078d4?logo=windows" alt="Windows x64 & WSL2" />
  <img src="https://img.shields.io/badge/Ubuntu-amd64-E95420?logo=ubuntu&logoColor=white" alt="Ubuntu amd64" />
</p>

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/zh-dashboard-light.png" />
  <img src="docs/screenshots/zh-dashboard.png" alt="仓库按商城业务、公共组件和平台服务分组。顶部保留 web-app 和 payment-core，临时标签 order-api 显示提交图、分支和变更文件。" width="100%" />
</picture>

GitHalo 是基于 **Rust 与 GPUI** 的开源桌面 Git 客户端，支持 macOS、Windows、WSL2 和 Ubuntu。它调用本机 Git，沿用你的 SSH、凭据、签名和 Git 钩子配置。界面可随系统切换简体中文和英文。

> 截图来自 [`f3c268e` 源码构建](https://github.com/chobitsX/githalo/tree/f3c268e3c0df4d79f084b879823c61e71db6ffb1)，使用本地示例仓库。[浅色界面](docs/screenshots/zh-dashboard-light.png) · [深色界面](docs/screenshots/zh-dashboard.png) · [从源码运行](#从源码构建并运行)

## 多仓工作区

**左侧是所有仓库，顶部是正在处理的仓库。** 比如你正在联调 `web-app` 和 `payment-core`，想顺手查一下 `order-api` 的计税逻辑。把前两个仓库常驻在顶部，第三个单击预览就够了。

| 想做什么 | 操作 |
| --- | --- |
| 临时看几个仓库 | 单击左侧仓库名。依次打开其他未常驻仓库时，复用同一个**临时**标签。点已打开的仓库会回到原标签。 |
| 同时保留几个仓库 | 双击仓库名或临时标签。常驻标签会在重启后恢复。点 `×` 或用鼠标中键关闭标签，仓库仍在左侧。 |
| 在很多仓库里切换 | 点标签旁的 `+`，按名称、路径或分支查找已登记的仓库。标签会自动收窄，放不下时可横向滚动或用两侧箭头翻动。点右端的标签总数，可搜索已打开的标签。 |
| 找到需要处理的仓库 | 在**全部 / 有改动 / 待同步**之间切换。`↓` 表示落后上游，`↑` 表示领先上游。图中的 `order-api` 落后 1 个提交、领先 2 个。 |
| 给历史或代码腾出空间 | 点**文件**左侧的布局图标，在**仓库列表下方、标签页内左侧、隐藏**之间切换分支树。按住 Shift 单击可反向轮换，右键可直接选位置。 |

切换时，每个标签分别记住当前页面、历史筛选、选中的提交和滚动位置。写下提交说明后，临时标签会自动常驻。提交草稿按工作树保留在当前窗口中。

第一次整理仓库时，可以把包含多个 Git 仓库的目录拖进窗口，选择要加入分组的仓库。已有父仓库里的子仓可以挂在父仓下面，用箭头或子仓数量展开。仓库栏的 `+` 用于添加仓库或新建分组。

标签底部的渐变亮线会跟随选择移动。偏好设置中的**工作区布局 → 减少动态效果**可以关闭切换动画。

## 跨仓搜索

**结账金额变了，改动来自前端、订单服务，还是支付服务？** 在**历史**搜索框输入 `checkout`，点旁边的**跨仓搜索**。首次打开会带入搜索词，默认查询已打开仓库最近 7 天的提交。也可以从分组标题的搜索图标直接查这一组。

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/zh-cross-search-light.png" />
  <img src="docs/screenshots/zh-cross-search.png" alt="搜索 checkout 后，三个仓库的 12 条提交按时间排列。选中 web-app 的收据修复后，右侧显示 Checkout.tsx 新增的抵扣金额。" width="100%" />
</picture>

1. **选范围。** 可指定仓库和起止日期，按提交标题、正文或哈希查找。搜索读取本地分支和远端跟踪分支上的历史。要查远端的新提交，先执行**获取**。
2. **看差异。** 单击结果或按 `↑` / `↓` 选择提交。点变更文件直接看 Diff。上图能看到 `web-app` 在收据上增加了抵扣金额，`order-api` 则调整了计税顺序。
3. **定位并返回。** 点**在仓库中定位**打开对应仓库的历史，Git 分支保持不变。[定位后的工具栏](docs/screenshots/zh-located.png)提供**返回搜索结果**和**返回原页**。后者恢复目标标签定位前的视图。

搜索可随时停止。个别仓库读取失败时，已找到的结果仍可浏览，并可单独重试失败的仓库。

## 界面实拍

点击图片查看原图。分支树和仓库栏可以独立调整，下面的提交和文件视图收起了仓库栏。

<table>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/screenshots/zh-branches.png"><img src="docs/screenshots/zh-branches.png" alt="分支与标签 · 把分支树移到历史左侧，展开本地分支、远端和标签。单击分支可筛选历史。" width="100%" /></a>
      <br /><strong>分支与标签</strong><br />把分支树移到历史左侧，展开本地分支、远端和标签。单击分支可筛选历史。
    </td>
    <td width="50%" valign="top">
      <a href="docs/screenshots/zh-files-editor.png"><img src="docs/screenshots/zh-files-editor.png" alt="文件与编辑器 · 在文件树中打开 checkout.rs。行号旁的标记指出工作区改动，文件历史和逐行追溯可帮助查找来源。" width="100%" /></a>
      <br /><strong>文件与编辑器</strong><br />在文件树中打开 checkout.rs。行号旁的标记指出工作区改动，文件历史和逐行追溯可帮助查找来源。
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/screenshots/zh-commit-diff.png"><img src="docs/screenshots/zh-commit-diff.png" alt="按需提交 · 三个文件都有改动，这次只勾选 checkout.rs。还可以在 Diff 里选择单个变更块。" width="100%" /></a>
      <br /><strong>按需提交</strong><br />三个文件都有改动，这次只勾选 checkout.rs。还可以在 Diff 里选择单个变更块。
    </td>
    <td width="50%" valign="top">
      <a href="docs/screenshots/zh-fullscreen-diff.png"><img src="docs/screenshots/zh-fullscreen-diff.png" alt="全屏文件对比 · 在完整文件中查看免运费逻辑，沿右侧标尺跳到下一处差异。可切换并排或统一视图。" width="100%" /></a>
      <br /><strong>全屏文件对比</strong><br />在完整文件中查看免运费逻辑，沿右侧标尺跳到下一处差异。可切换并排或统一视图。
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/screenshots/zh-worktree.png"><img src="docs/screenshots/zh-worktree.png" alt="并行工作树 · 同时保留 main、退款和运费分支的独立目录，查看各自的改动和提交差距。" width="100%" /></a>
      <br /><strong>并行工作树</strong><br />同时保留 main、退款和运费分支的独立目录，查看各自的改动和提交差距。
    </td>
    <td width="50%" valign="top">
      <a href="docs/screenshots/zh-worktree-sync.png"><img src="docs/screenshots/zh-worktree-sync.png" alt="同步前先预览 · 核对目标目录、基准分支和将要引入的提交，再选择适用的同步方式。" width="100%" /></a>
      <br /><strong>同步前先预览</strong><br />核对目标目录、基准分支和将要引入的提交，再选择适用的同步方式。
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/screenshots/zh-stash.png"><img src="docs/screenshots/zh-stash.png" alt="Stash 与 Shelf · 预览免运费改动再恢复，也可切到 Shelf，仅搁置指定文件。" width="100%" /></a>
      <br /><strong>Stash 与 Shelf</strong><br />预览免运费改动再恢复，也可切到 Shelf，仅搁置指定文件。
    </td>
    <td width="50%" valign="top">
      <a href="docs/screenshots/zh-code-settings.png"><img src="docs/screenshots/zh-code-settings.png" alt="代码与差异 · 调整字号、行高和 Tab 宽度时，可以直接查看 Diff 的排版效果。" width="100%" /></a>
      <br /><strong>代码与差异</strong><br />调整字号、行高和 Tab 宽度时，可以直接查看 Diff 的排版效果。
    </td>
  </tr>
</table>

## 日常 Git 操作

- **分组同步。** 同一仓库可以放入多个组。可对单仓、父仓及其子仓或整组执行后台获取，也可以设置定时获取。Pull 和 Push 会显示进度。切到别的标签后，任务仍归属于发起操作的工作树。
- **提交与审查。** 合并列表中的勾选只决定本次提交范围，不改动 Git 暂存区。也可以分开查看已暂存和未暂存文件，按文件或变更块操作。提交前可核对每个文件的实际差异。
- **历史与分支。** 用 `author:`、`branch:`、`after:` 和 `before:` 筛选当前仓库的历史。多选连续提交查看净变更，非连续提交可汇总查看。提交详情可放到右侧或底部。点击时间列旁的时钟或日历可切换相对时间与本地日期。
- **并行开发。** 在 **Worktree** 中创建、打开和管理关联工作树。在 **Stash** 中可保留或移除已恢复的条目，也可以切到 **Shelf**，把选定文件存为独立补丁，稍后按文件恢复。
- **整理提交。** 用交互式 Rebase 调整顺序、修改说明、合并或丢弃提交。支持 Merge、Cherry-pick、Revert 和 Reset。发生冲突时可对照共同基线、当前版本和传入版本，在三方编辑器里解决后继续或中止操作。
- **仓库配置。** 管理远端、上游、分支和标签，可设置默认克隆目录、全局或单仓 Git 可执行文件。推送前可核对实际远端和目标分支，尤其适合上游与推送地址不同的项目。

## 性能表现

回到已访问的仓库时，GitHalo 先恢复该工作树自己的历史和计数，再在后台核对。数据没变，Commit 和 Stash 数字就不必消失再出现。校验期间，缓存不会授予写入权限。快速连切时，已过期的读取结果会被丢弃。

| 100 个仓库标签 | 更新选中状态 | 首次画出可读历史 | 后台核对完成后绘制 |
| --- | ---: | ---: | ---: |
| 首次打开目标仓库 | 0.22 ms | 92.7 ms | 235.9 ms |
| 返回刚看过的仓库 | 0.16 ms | 7.1 ms | 218.0 ms |
| 连续切换 6 次，最后打开未访问的仓库 | 0.33 ms | 94.8 ms | 295.7 ms |

在 Apple Silicon Mac 上使用优化构建的开发版和 100 个本地示例仓库，测试三轮，取各列中位数。各列均从程序收到首次选择操作时起算，不含显示器刷新。实际耗时取决于仓库规模、磁盘和缓存状态。[测量方法与回归步骤](docs/interaction-performance_ZH.md#仓库标签的等待帧)

长列表和大段 Diff 按可见区域绘制，语法高亮在后台补全。下列命令可单独测量工作区加载、文本 Diff 和批量获取等数据层操作。

```bash
cd client
cargo test --release --locked --no-default-features --test integration first_release_timings -- --ignored --nocapture
```

## 高频快捷键

| macOS | Windows / Linux | 操作 |
| --- | --- | --- |
| `⌘O` | `Ctrl+O` | 添加本地仓库 |
| `⌘1` | `Ctrl+1` | 打开仓库栏，回到历史 |
| `⌘2` / `⌘3` / `⌘4` / `⌘5` | `Ctrl+2` / `Ctrl+3` / `Ctrl+4` / `Ctrl+5` | 分别打开文件、Commit、Worktree、Stash（含 Shelf） |
| `⌘\` | `Ctrl+\` | 显示或隐藏全局仓库栏 |
| `⌘B` | `Ctrl+B` | 在两个分支树位置之间切换，隐藏时恢复上次的位置 |
| `⌘L` | `Ctrl+L` | 聚焦历史搜索框 |
| `⌘K` / `⇧⌘K` | `Ctrl+K` / `Ctrl+Shift+K` | 打开 Commit / 推送确认 |
| `⌘T` | `Ctrl+T` | 打开拉取对话框 |
| `⇧⌘P` | `Ctrl+Shift+P` | 在 `···` 菜单中查找操作 |
| `⌘S` | `Ctrl+S` | 保存编辑器中的文件 |
| `⌘=` / `⌘-` / `⌘0` | `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | 放大、缩小或重置界面比例。加按 Option / Alt 可调整代码字号 |
| `←` / `→` | `←` / `→` | 在全宽提交 Diff 中切换上一份 / 下一份文件 |

## 安装与快速开始

运行 GitHalo 需要可用的 **Git 2.43+**。从 [GitHub Releases](https://github.com/chobitsX/githalo/releases/latest) 选择对应平台的安装包。首次打开后，按 `⌘O` / `Ctrl+O` 添加本地仓库。若安装版本还没有仓库标签，可[从源码运行](#从源码构建并运行)。

### macOS

下载 `GitHalo-<version>-macos-arm64.dmg`（Apple Silicon）或 `GitHalo-<version>-macos-x86_64.dmg`（Intel），将 **GitHalo.app** 拖入 `/Applications`。官方安装包使用 Apple Developer ID 签名并经过公证。应用内的**检查更新**会匹配本机架构并校验下载的安装包。

### Windows x64 与 WSL2

安装 Git for Windows，确保终端可以找到 `git`。选择以下一种安装方式。

- **安装程序** `GitHalo-<version>-windows-x86_64-setup.exe` 支持中英文，按当前用户安装，可选择目录。卸载时保留仓库和偏好设置。
- **便携版** `GitHalo-<version>-windows-x86_64.zip` 解压到独立文件夹，保留同目录的 DLL，运行 **GitHalo.exe**。较早的版本可能只提供 ZIP。

使用**检查更新 → 下载更新**获取新版本。应用校验 SHA-256 后，可打开安装包，按提示关闭 GitHalo 并更新。使用便携版时将 ZIP 解压到新目录再启动。工作区保存在 `%LOCALAPPDATA%\githalo`。Windows 包目前没有 Authenticode 签名，系统可能提示发布者未知。

可直接添加或拖入 `\\wsl.localhost\<distro>\...` 或 `\\wsl$\<distro>\...` 下的仓库。GitHalo 通过 `wsl.exe --exec` 调用对应发行版中的 Linux Git，并可在该发行版中打开终端。每个仓库都可以单独指定 Git 路径。如果 Windows Git 在克隆或初始化时报告根目录过长，可改用 `D:\repos` 等较短路径。

<details>
<summary>在 Windows 上构建安装包</summary>

在装有 Rust、C++ 桌面开发工具和 Windows SDK 的 x64 Visual Studio Developer PowerShell 中运行 `.\client\windows\package.ps1`，在 Cargo 目标目录的 `packages` 下生成 ZIP 和 SHA-256 文件。

如需同时构建安装程序，请安装 Inno Setup 7.1.1，运行 `.\client\windows\package.ps1 -Installer -IsccPath 'C:\path\to\ISCC.exe'`。也可直接对已有 ZIP 运行 `.\client\windows\installer.ps1 -ArchivePath 'C:\path\to\GitHalo-<version>-windows-x86_64.zip' -IsccPath 'C:\path\to\ISCC.exe'`。

</details>

### Ubuntu amd64

从 [GitHub 最新发行版](https://github.com/chobitsX/githalo/releases/latest) 下载 `GitHalo-<version>-linux-amd64.deb` 和同名的 `.sha256` 校验文件，单独放在同一目录。自动安装检查覆盖 Ubuntu 24.04 和 26.04 的 x86-64 环境。如果系统已经装好依赖，可在该目录中校验并安装。

```bash
sha256sum --check GitHalo-*-linux-amd64.deb.sha256 &&
  sudo dpkg -i ./GitHalo-*-linux-amd64.deb
```

首次安装或缺少依赖时，建议用 APT 自动处理依赖。如果下载目录仅自己可读，APT 可能提示 `_apt` 权限不足。下面的命令只让 APT 读取安装包的临时副本，保留主目录原有的权限。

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

### 从源码构建并运行

要复现截图中的版本，可以下载[对应的源码压缩包](https://github.com/chobitsX/githalo/archive/f3c268e3c0df4d79f084b879823c61e71db6ffb1.zip)，解压后在项目根目录执行下方最后一条 `cargo run` 命令。要运行默认分支，请从 `git clone` 开始。

需要支持 Rust 2024 Edition 的稳定版 Rust 工具链。macOS 还需安装 Xcode 命令行工具。其他平台依赖见[贡献指南](CONTRIBUTING.md)。

```bash
git clone https://github.com/chobitsX/githalo.git
cd githalo

# 构建并启动 Release 优化版本
cargo run --release --manifest-path client/Cargo.toml --locked
```

常用运行环境变量：

```bash
# 选择“跟随系统”时可临时指定界面语言（"en" 或 "zh"）
GITHALO_LANG=en ./client/target/release/githalo

# 临时指定外观主题（"light" 或 "dark"，默认跟随系统外观）
GITHALO_THEME=light ./client/target/release/githalo

# 使用独立的 SQLite 工作区数据库（适合体验或隔离测试）
GITHALO_DB=/tmp/githalo-demo.sqlite3 ./client/target/release/githalo
```

仓库登记、分组与 Fetch 记录保存在本机，视图和语言偏好保存在数据库同目录的 `preferences.ini` 中。

- macOS 使用 `~/Library/Application Support/githalo/workspace.sqlite3`
- Windows 使用 `%LOCALAPPDATA%\githalo\workspace.sqlite3`

---

## 平台支持与路线图

| 平台 | 当前状态 | 说明 |
| --- | --- | --- |
| **macOS (Apple Silicon)** | 已实机验证 | 桌面窗口与自动化回归均在 Apple Silicon 上验证 |
| **macOS (Intel x64)** | 预编译 DMG | 独立签名并公证的 `macos-x86_64.dmg`，复用 GPUI Metal 后端 |
| **Ubuntu amd64** | 预编译 DEB | [安装说明](#ubuntu-amd64) · 已在虚拟 GNOME Wayland 会话验证窗口操作 |
| **其他 Linux 发行版** | 实验性支持 | 可从源码构建 Wayland / X11 客户端 |
| **Windows（x64 & WSL2）** | Windows 11 实机验证 | GPUI 原生桌面客户端，内置 WSL2 `wsl.exe` 自动路由，支持安装程序和便携 ZIP |

**后续规划**
- 自定义主题与用户配色方案扩展
- Git Submodules 与 Git LFS 专项工作流
- 更多 Linux 安装包格式与 Homebrew Cask 分发

---

## 参与贡献

非常欢迎提交 Issue 和 Pull Request！开发环境配置、架构模块说明与验证命令请参考 [CONTRIBUTING.md](CONTRIBUTING.md)。

```bash
cd client
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

---

## 致谢

- **[Zed Industries / GPUI](https://github.com/zed-industries/zed)**：提供高性能 Rust GPU 桌面渲染框架（`Apache-2.0`）。
- **[Rebased](https://github.com/DetachHead/rebased)**（`1.1.24`）：作为 Git 交互与工作流的参考基线，启发了 GitHalo 的 Rust 独立实现。
- **[Scap](https://github.com/zed-industries/scap)**：离线测试夹具所用的公开 Git 历史来源（`MIT`）。

完整第三方许可与归属声明见 [NOTICE](NOTICE)。

## 开源协议

GitHalo 基于 [Apache License 2.0](LICENSE) 协议开源。

本地存储、网络连接与数据控制说明见[隐私政策](PRIVACY.md#中文)。
