<p align="center">
  <img src="docs/design/githalo-logo.svg" width="112" height="112" alt="GitHalo Logo" />
</p>

<h1 align="center">GitHalo</h1>

<p align="center">
  <strong>为多仓项目打造的原生 Git 客户端，免费开源。</strong><br />
  打开父仓库，GitHalo 自动发现里面的独立 Git 仓库。<br />
  勾选需要的子仓库，在同一个窗口查看同步状态、跨仓搜索提交、审查差异。
</p>

<p align="center">
  <a href="README.md">English</a> · <strong>简体中文</strong>
</p>

<p align="center">
  <a href="https://github.com/chobitsX/githalo/releases/latest"><strong>立即下载最新版</strong></a> ·
  <a href="https://githalo.dev/zh/">官网</a> ·
  <a href="https://githalo.dev/zh/#tour">30 秒演示</a> ·
  <a href="#自动发现子仓库">子仓库管理</a> ·
  <a href="#核心能力一览">对比其他工具</a> ·
  <a href="#核心亮点">核心亮点</a> ·
  <a href="#界面实机预览">深色界面实拍</a> ·
  <a href="#性能表现">性能实测</a> ·
  <a href="#高频快捷键">快捷键</a> ·
  <a href="#安装与快速开始">安装指南</a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-2024%20Edition-orange?logo=rust" alt="Rust 2024" />
  <img src="https://img.shields.io/badge/UI-GPUI%20(GPU%20加速)-2ea043" alt="GPUI" />
  <img src="https://img.shields.io/badge/License-Apache--2.0-blue" alt="Apache-2.0 License" />
  <img src="https://img.shields.io/badge/Tests-782%20%C2%B7%20v0.10.21-brightgreen" alt="v0.10.21 在 macOS 上通过 782 项桌面测试" />
  <br />
  <img src="https://img.shields.io/badge/macOS-Apple%20Silicon%20%26%20Intel-1f6feb?logo=apple" alt="macOS Apple Silicon & Intel" />
  <img src="https://img.shields.io/badge/Windows-x64%20%26%20WSL2-0078d4?logo=windows" alt="Windows x64 & WSL2" />
  <img src="https://img.shields.io/badge/Ubuntu-amd64-E95420?logo=ubuntu&logoColor=white" alt="Ubuntu amd64" />
  <a href="https://formulae.brew.sh/cask/githalo"><img src="https://img.shields.io/homebrew/cask/v/githalo?label=Homebrew&amp;logo=homebrew&amp;logoColor=FBB040&amp;color=B45309" alt="Homebrew 收录的 GitHalo 版本" /></a>
</p>

---

<p align="center">
  <img src="docs/screenshots/zh-dashboard.png" alt="GitHalo 深色主题主界面：多仓分组同步看板、嵌套子仓库树、斜体预览/常驻仓库标签与抗锯齿提交图谱" width="100%" />
</p>

| **16.2 MiB** | **7.1 ms** | **约 52 ms** | **约 15 ms** |
| :---: | :---: | :---: | :---: |
| Apple Silicon DMG<br /><sub>v0.10.21</sub> | 回访时画出缓存历史<br /><sub>100 个标签 · 三轮中位数</sub> | 后台语法高亮<br /><sub>17,526 行 JS 样本</sub> | 聚合跨分支差异<br /><sub>31 条提交样本</sub> |

[测试条件与完整数据](#性能表现)

> **macOS** · 已安装 [Homebrew](#macos) 的用户可在终端运行 `brew install --cask githalo`。Apple Silicon 和 Intel Mac 也可下载已签名并公证的 DMG。
>
> [GitHub Releases](https://github.com/chobitsX/githalo/releases/latest) 还提供 **Windows x64 安装程序和便携 ZIP**（支持 WSL2）、**Ubuntu amd64 DEB** 及[适用于其他 Linux 发行版的 AppImage](#linux-x86-64-appimage)。

---

## 为什么换用 GitHalo？

### 自动发现子仓库

前端、订单和支付服务各有一个独立的 Git 仓库。把父仓库 `commerce-suite` 拖进 GitHalo 一次，就可以开始工作。GitHalo 会在后台自动查找子仓库，**无需预先配置 Git Submodules**。

<p align="center">
  <a href="docs/screenshots/zh-nested-found.png"><img src="docs/screenshots/zh-nested-found.png" width="370" alt="GitHalo 在 commerce-suite 下自动发现 3 个子仓库，提示用户选择是否纳管" /></a>
  <a href="docs/screenshots/zh-nested-tree.png"><img src="docs/screenshots/zh-nested-tree.png" width="370" alt="确认后，父仓下列出 order-api、payment-core 和 web-app 各自的分支、改动和同步状态" /></a>
</p>

1. **选择要管理的子仓库。** 点击「纳管…」，核对路径并勾选确认。可以把它们挂在父仓库下，也可以单独建组。
2. **收起看汇总，展开看明细。** 父仓上的 `3 子仓 · 2/1` 表示共有 3 个子仓库，其中 2 个待同步，1 个有本地改动。展开就能看到 `order-api` 落后上游 1 个提交、领先 2 个。选择「获取主仓及全部子仓库」可以一起获取远端更新。
3. **跨服务追踪一次改动。** 从分组标题搜索 `checkout`，即使子仓库已折叠，也能一起查。逐条预览差异，直接定位到对应仓库的提交，无需切换分支。每个仓库仍有独立的暂存区和提交历史。

[查看跨仓搜索截图](docs/screenshots/zh-cross-search.png)

### 切换仓库，保留工作进度

- **仓库标签**分别保留筛选条件、选中提交、滚动位置和提交草稿。需要同时处理另一条分支时，可以用关联工作树保留当前改动。
- **回到刚看过的仓库。** 在 Apple 芯片 Mac 上打开 100 个标签，首次访问目标仓库时画出历史行的中位耗时为 92.7 毫秒，回访时绘制缓存历史为 [7.1 毫秒](#性能表现)。Git 会在后台继续核对状态。
- **代码和图片一起审查。** 按差异块暂存修改，拖动分隔线比较图片版本，用三方编辑器解决冲突。GitHalo 调用本机 Git，沿用已有的 SSH、GPG 和 Git 钩子配置。
- **数据与联网。** 仓库内容在本机处理，无需 GitHalo 账号，应用不收集使用分析数据。默认会联机检查更新、定时获取当前仓库的远端变化，并在没有已保存偏好时启用在线头像。可在设置中调整，详见[隐私政策](PRIVACY.md#中文)。

### 核心能力一览

以下操作示例来自各项目的公开文档，核对日期为 2026 年 12 月 29 日。表格只列出部分功能，各平台和订阅方案可能有差异。

| 客户端 | 仓库与工作树 | 提交与审查 |
| --- | --- | --- |
| **GitHalo** | 扫描嵌套仓库，按组获取更新，批量快进拉取或新建并切换同名分支 | [跨仓哈希定位](https://github.com/chobitsX/githalo/releases/tag/v0.10.20)、[行内修改工作区文本](https://github.com/chobitsX/githalo/releases/tag/v0.10.19)、合并后先检查再提交 |
| [Fork](https://git-fork.com/) | [仓库管理器、目录重扫和工作树](https://git-fork.com/releasenotes) | 按行暂存、交互式变基、内置冲突处理和图片对比 |
| [Sublime Merge](https://www.sublimemerge.com/) | [多仓标签和工作树管理](https://www.sublimemerge.com/download) | 按行或块暂存、直接编辑暂存文件、查看逐行归属 |
| [GitKraken Desktop](https://help.gitkraken.com/gitkraken-desktop/workspaces/) | 本地目录同步、批量获取和拉取、[工作树管理](https://help.gitkraken.com/gitkraken-desktop/worktrees/) | [文件编辑](https://help.gitkraken.com/gitkraken-desktop/editing-files/)和[交互式变基](https://help.gitkraken.com/gitkraken-desktop/interactive-rebase/)，[编辑冲突解决结果](https://help.gitkraken.com/gitkraken-desktop/branching-and-merging/)需付费许可 |
| [GitHub Desktop](https://github.com/desktop/desktop) | [同时添加多个仓库](https://docs.github.com/en/desktop/adding-and-cloning-repositories/adding-a-repository-from-your-local-computer-to-github-desktop)，[创建、切换、重命名和删除工作树](https://docs.github.com/en/desktop/making-changes-in-a-branch/managing-worktrees-in-github-desktop) | [调整提交顺序、压缩提交和拣选](https://docs.github.com/en/desktop/managing-commits/options-for-managing-commits-in-github-desktop) |
| [Sourcetree](https://www.sourcetreeapp.com/) | [按文件夹整理仓库书签](https://support.atlassian.com/sourcetree/kb/bookmarks-column-repository-browser-overview/) | 本地提交检索、按文件或块或行暂存、[交互式变基](https://www.atlassian.com/blog/sourcetree/interactive-rebase-sourcetree) |

在 Windows 上管理 WSL2 仓库时，GitHalo 可从 Windows 客户端调用目标发行版的 Git。[GitKraken 的 WSL2 指南](https://help.gitkraken.com/gitkraken-desktop/windows-subsystem-for-linux/)介绍了在发行版内运行 Linux 客户端的方式。

---

## 核心亮点

### 1. 子仓库管理、多仓标签与跨仓搜索

- **左侧全局仓库栏 + 顶部双态仓库标签（斜体预览 / 常驻保留）**：
  - **预览与常驻。** 单击仓库名会复用同一个*斜体预览标签*。双击仓库名或标签，或开始填写提交草稿，即可让标签常驻。关闭标签后，仓库仍保留在左侧分组中。
  - **重启后继续浏览。** GitHalo 会恢复标签顺序、预览标签、当前仓库和窗口大小，并在桌面环境允许时恢复窗口位置。退出前关闭所有标签，下次启动就不会自动打开仓库。
  - **标签状态与导航**：每个标签独立记住当前页面（文件 / 历史 / Commit / Worktree / Stash）、历史筛选条件、选中提交、滚动位置与提交草稿。标签旁的 `+` 支持按名称、路径或当前分支速搜已登记仓库；标签较多时自动收窄并支持横向滚动、两侧箭头翻动，点右端计数可直接搜索已打开标签。活动标签底部的渐变亮线跟随切换（可在「偏好设置 → 工作区与工具 → 减少动态效果」中关闭动效）。
- **跨仓搜索、预览与返回**
  - **只知道提交哈希，怎么找到仓库？** 点击仓库栏标题「＋」左侧的放大镜，粘贴完整哈希或至少 7 位十六进制前缀并按 Enter。即使未打开标签页，也能搜索全部已登记工作树，包括折叠组和子仓库。哈希匹配不受日期限制，每个命中的工作树各占一行，可在其他仓库仍在搜索时预览。没有前缀命中时，还可用至少 7 位的中间片段或尾号查找，每仓最多检查本地分支、远端跟踪分支和标签可达的最近 50,000 条提交。更早的提交可用哈希开头或完整哈希查找。搜索仅读取本地对象，不自动获取远端更新。
  - **按说明查找提交。** 日期范围用于筛选本地分支和远端跟踪分支上的提交标题及正文，结果显示在哈希匹配下方。从组标题进入只搜索该组。从历史页进入会带入当前搜索词，首次默认搜索已打开标签最近 7 天的记录。
  - 支持 `↑ / ↓` 快速切换结果并在右侧直接预览文件 Diff；点击**定位提交**，保留命中提交前后的历史，**无需切换 Git 分支**。定位到较早的提交时，可用「载入较新提交」向上浏览。[顶部定位横幅](docs/screenshots/zh-located.png)同时提供**返回搜索结果**与**返回原页**（完整恢复该标签定位前的视图状态）。搜索可随时中止，个别仓库读取失败不影响浏览已有结果，并可单独重试失败仓库。

<p align="center">
  <img src="docs/screenshots/zh-cross-search.png" alt="GitHalo 跨仓搜索：按关键词与日期范围并发检索多个仓库提交，直接预览 Diff 并一键定位至目标仓库" width="100%" />
</p>

- **按项目组织仓库**
  - 将本地仓库归入不同业务组，同一仓库可属于多个分组并共享实时状态。可以从访达或文件资源管理器拖入仓库，也可以在应用内跨组拖拽。拖入包含多个 Git 项目的普通目录，选择「按目录层级导入」可将分组关联到该目录。点击「刷新目录」核对新增和失效路径，仅应用勾选的变化。移出本组仍保留仓库登记、备注、子仓库和其他分组关系。
  - **切换显示方式**。右键分组标题或点击「…」，在「组内视图」选择「平铺」或「按目录」。设置会应用到本组所有仓库及其子仓库，后来加入的仓库也会沿用。右键父仓库可单独调整它在本组的「子仓库视图」，其他分组不受影响。再次选择组内视图即可统一。重启后保留视图和目录折叠状态。切换不会重新扫描磁盘或移动仓库。引导线连接仓库和上级目录。没有直属仓库、没有分叉的连续目录可以合并为一行。点击路径中的目录名可从该层折叠，点箭头收展整行。包含子仓库的仓库只占一行，点箭头收展下级，点名称打开仓库。搜索时自动展开匹配路径，清空搜索后恢复。
  - **排列侧栏**：把分组标题、仓库或同一父仓下的子仓拖到目标行上半部或下半部，指示线标出插入位置。重启后保留顺序，「未分组」固定在末尾。有本地改动或待同步的子仓默认靠前，仍可拖到任意同级位置。每轮只前置一次。手动拖动后，继续编辑、暂存或待同步数量变化都不会打乱顺序。等本地改动和待同步提交都清零，再有改动时才会重新前置。要始终保留手动顺序，在 **偏好设置 → 工作区与工具** 关闭「有改动或待同步的子仓优先显示」。
  - **仓库备注**仅保存在本机。克隆时点「添加备注」，也可以右键点击侧栏中的仓库或子仓，添加或编辑多行备注。悬停在仓库行上可预览备注，清空内容并保存即可删除。
  - **补充扫描**。磁盘上新增子仓库后，可从父仓菜单重新扫描。自动扫描最多向下查找 4 层、检查 4,000 个目录，跳过符号链接和常见依赖、构建目录，遇到 Git 仓库就停止向下查找。需要跨越仓库边界时，右键父仓库打开「扫描子仓库…」，选择「深度扫描」，核对路径后再纳管。深度扫描最多查找 16 层，检查 16,000 个目录、500,000 个目录项，返回至多 2,000 个结果。
- **同步状态与分支树布局**
  - 用 **全部 / 有改动 / 待同步** 筛选仓库。侧栏用不同标记显示本地改动、`↓` 落后、`↑` 领先和关联工作树数量。
  - 点击「文件」左侧布局图标（Shift 反向轮换、右键直选，或按 `⌘B` / `Ctrl+B`），可在**仓库列表下方、标签页内历史左侧、完全隐藏**三种分支与标签树位置间自由切换；仓库栏也可通过 `⌘\` / `Ctrl+\` 一键收起，把完整画布留给历史图谱或代码。
- **获取全部仓库**。点击仓库栏顶部的云朵箭头，或从 Git 菜单选择「获取全部仓库」，按各远端配置获取更新，涵盖折叠分组、未分组仓库和已登记的子仓库。悬停在分组上可用同样的图标仅获取本组。批量获取可在仓库栏顶部取消。双箭头按钮用于重读本地状态。获取不会合并代码。
- **批量拉取或建分支。** 多选仓库，逐仓查看检查结果，再确认要操作的仓库。批量拉取只允许快进，也可以在所选仓库分别新建并切换到同名本地分支。
- **按分支预览拉取和推送**。仓库行的 `↓N` 和 `↑N` 分别汇总本地各分支与可比较的上游、推送目标之间的提交差。同一提交可能计入多条分支。点击数字查看明细，每次选一条分支预览并确认。拉取预览会根据本地引用列出最新的待拉入提交（最多 50 条），确认前即可了解改动内容和作者。拉取其他分支只允许快进，不切换工作区。顶部工具栏显示当前分支。单击「拉取」可在安全时直接快进。要先看提交，点击「拉取」右侧的下拉箭头。右键、Shift 单击或 ⌘T / Ctrl+T 可查看完整拉取选项。侧栏 ↑N 按实际推送目标列出待推送提交。点击列表中的短哈希可复制完整提交 ID。
- **分支比较**。在拉取预览中点某条提交查看变更文件和逐行差异，或点「查看完整比较」分页浏览上游与本地各自独有的提交。文件汇总只显示从共同祖先起所选一侧的变更。选择「两端快照」可直接比较两个分支。历史中右键单条提交可与本地工作树比较，包含已跟踪文件尚未提交的改动。预览不会自动获取远端更新，拉取时实际结果可能变化。
- **自动获取**默认约每十分钟检查一次当前仓库。GitHalo 运行期间，切换到其他应用也会继续检查。可在「偏好设置 → Git 设置 → 自动获取」中调整频率、单独关闭后台获取或关闭定时获取。
  - 选择「当前仓库和全部顶级仓库」即可涵盖折叠分组和未分组仓库。当前仓库会完整获取，其他仓库分批检查当前分支的上游更新。子仓库仅在选中时获取。自动获取不会合并代码。
  - **切回 GitHalo 时获取全部仓库** 默认关闭。启用后，从其他应用切回并停留 600 毫秒，就会静默获取全部已登记仓库（含子仓）的各远端更新，关闭定时获取后仍可使用。从菜单或文件选择器返回不会触发获取。已有批量任务运行或取消中时跳过本次切回。
  - 悬停在仓库行可查看上次成功获取时间或失败提示。也可以手动获取单个仓库、父仓及全部子仓库，或整个分组。
- **并行工作树**
  - 按 `⌘4` / `Ctrl+4` 打开 **Worktree**。按任务目录整理工作树，从磁盘刷新列表，查看各自的本地改动和相对主工作树的提交差。切入关联工作树后，顶栏用 `WT · <name>` 标明当前目录，可从这里返回主工作树。
  - 选择「**同步主工作树**」预览目标目录、基准分支和待合入提交。核对推荐的快进、Rebase `--autostash` 或合并策略后，在目标工作树内执行。出现冲突时可在提交页处理。

### 2. 提交、分支与冲突处理

- **在终端中打开**　点右上角「… → 在终端中打开」，或在输入框和代码编辑器外按 <kbd>Ctrl</kbd> + <kbd>`</kbd>，进入当前工作树。右键仓库、标签页、工作树、项目目录或文件可直接打开对应目录，无须先切仓。首次检测到多个终端时，可选「仅本次打开」或「设为默认并打开」。所有仓库共用默认终端。在「偏好设置 → 工作区与工具 → 外部终端」可更改、测试默认终端，手动选择程序或恢复「下次重新询问」。支持标签页的终端默认优先新开标签页，也可以按程序选择新窗口。Windows Terminal 可指定已有的配置文件。对自选可执行程序，点「添加参数…」，每行输入一个参数。含空格的值无需加引号。需要目录参数时点「插入工作目录」。参数保存在本机，请勿填写密钥或口令。Windows 上的 WSL 工作树使用所属发行版的 Shell。
- **历史中的分支与标签**　通过眼睛菜单或右键表头，选择说明左侧、说明右侧、独立列或仅数量。拖动独立列左边界调整宽度，双击重置。悬停或用 Tab 聚焦可看全名，点名称可选择要复制的引用，点 **+N** 只看折叠的部分。
- **历史列表与哈希**　哈希列默认关闭。显示偏好会自动保存，重启后仍然生效。点击「提交详情」旁的眼睛图标或右键单击表头，可选择哈希、作者和时间列，也可调整头像、分支与标签的折叠方式和合并提交标记。窄窗会暂时隐藏放不下的列，放宽后自动恢复。悬停短哈希可在底部状态栏查看完整值，单击复制完整哈希，按住 Shift 单击复制前 8 位，右键可连同提交说明一起复制。列表获得焦点时，按 `⌘C` / `Ctrl+C` 复制选中提交的完整哈希，加按 Shift 复制短哈希。
- **作者头像**　点击历史页的眼睛图标，再点「显示作者头像」右侧的状态。「在线头像」默认开启，每个仓库的选择都会保留，重启后仍然生效。GitHalo 优先使用本地图片，开启联网时可通过公开提交或邮箱匹配缺失的头像。右键头像可查看来源或设置本地图片。「更多选项」里可以将当前选择设为默认，或清除下载缓存。[头像隐私说明](PRIVACY.md)
- **选择提交范围。** 默认「合并视图」的勾选只记录本次选择，不会提前暂存。橙色 `U` 表示未跟踪文件。切换到「已暂存 / 未暂存」可按文件或变更块暂存、取消暂存和局部提交，`−` 表示部分暂存。提交时 GitHalo 会重新校验索引和所选改动。可用 `⌘Enter` / `Ctrl+Enter` 提交，支持提交前审查、历史消息、`-s`、`--no-verify` 和 Conventional Commits 前缀。
- **在差异中修改文本。** 在提交页的并排或单栏视图中编辑未暂存文本，保存只更新工作文件，已暂存内容保持不变。支持换行一致且无 BOM 的 UTF-8 文件，最大 2 MiB、50,000 行、每行 8 KiB。
- **双模式分支与标签树**：按 `HEAD / Local / Remote / Tags` 分组展示，支持 `/` 目录折叠、星标置顶、实时搜索、单击筛选历史，以及完整右键菜单（检出远端跟踪分支、Checkout & Rebase、修订对比、与工作树 Diff、`F2` 重命名与安全删除）。
- **标签位置**　前台窗口显示展开的标签列表或提交详情中的标签时，GitHalo 会在后台核对所选远端。两处共用五分钟内的结果，刷新期间保留上次的图标。手动获取成功后也会复查当前仓库。电脑、云朵、带勾云朵和警告图标分别表示仅本地、仅远端、两端一致和同名差异，悬停可查看目标及核对时间。问号表示需要选择远端，或核对失败且没有上次结果。点击「标签」旁的刷新图标可重试。核对只读取远端引用，不会下载对象或修改标签。
- **可视化交互式 Rebase 与中断恢复**：支持标准 Rebase（含 `--autostash`）与可视化交互式 Rebase（上下调序、`Pick / Reword / Squash / Fixup / Drop` 与改写提交说明）；冲突中断后显示持久进度横幅，重启应用仍可无缝 `Continue / Skip / Abort`。
- **内置三方冲突解决器**：按操作语义（Merge / Rebase / Cherry-pick / Revert）清晰标注 `Base / Yours / Theirs`，支持一键采用本地、采用传入、保留双方，或在内置多行编辑器中直接修改并保存暂存。
- **提交前检查**　在「非快进合并」中选择「先检查再提交」。GitHalo 使用 `--no-ff --no-commit` 更新工作区与暂存区，当前分支保持不动。检查变更、暂存需要的修改并编辑合并说明。完成时只提交整个暂存区，即使原本可以快进，也会保留两个父提交。中止前请备份要保留的修改，包括新暂存的文件。
- **其他历史操作**　支持标准合并、仅快进和压缩合并，以及 Cherry-pick（`-x` 和 `-m`）、撤销提交（`--soft HEAD^`）、重置（Soft、Mixed、Hard、Keep）与 Revert。
- **一体双仓搁置体系：Stash 与独立 Shelf** *（统一整合于 `Stash` 视图顶部的 `Stash | Shelf` 分段开关）*：
  - **Stash**：按已暂存、未暂存、未跟踪三层独立预览逐文件 Diff，支持 Apply（保留原记录）、Pop（恢复并移除）、Drop 以及从原基点恢复到新分支。
  - **Shelf**：独立补丁存储于 `<git-common-dir>/githalo-shelf/`，完全不触碰 `refs/stash`；支持按文件选择性搁置、补丁 Diff 预览、Unshelve（保留或移出）及删除。
- **远端、分支、标签、默认克隆目录与分仓库 Git 路由**：支持 Clone（配置**默认本地克隆目录**后，粘贴 HTTPS/SSH 地址自动推断仓库名并拼接路径）、Init、多 Remotes 管理、上游跟踪绑定/解除、轻量与附注标签管理；Pull 支持 `--ff-only` / `Merge` / `Rebase --autostash`；Push 清晰核对实际目标远端与分支（尤其适合 Fork 上游与推送目标不同的场景），支持 `--force-with-lease` 安全强推与「推送至此提交」。偏好设置支持全局默认 Git 与分仓库/父目录独立 Git 二进制覆盖（内存零 I/O 最长前缀路由、**父仓配置自动继承给全部子仓**、后台探测版本号），并在 macOS / Unix 图形界面启动时自动补齐常用 `PATH` 目录，开箱兼容 Homebrew Git 与 `git-lfs`。

### 3. 文本与图片差异、内置编辑器

- **大文件差异。** 提交、工作区、Stash 和 Shelf 按可见范围绘制差异，先呈现文本和词级改动，再在后台用 `syntect` 补充语法高亮。旧版与新版分开解析，每个变更块重置状态。超出嵌套或时间预算时限制高亮。
- **全屏查看完整文件。** 在历史提交的全屏对比中，单击左侧文件可直接切换，点「文件」可收起列表。窄窗口中列表临时覆盖在正文上方，按 `Esc` 先关闭列表，再按一次返回最后选中的文件。顶栏 ↑ ↓ 在差异块间移动，← → 切换文件，也可拖动标尺定位。可以显示空白符或忽略空白差异。暂存、取消暂存和回滚按钮按当前视图及可用范围显示。
- **原生图片可视 Diff 与项目图片只读预览**：
  - 全面覆盖**提交历史、暂存区、工作区改动与 Stash**，支持 `PNG / JPEG / GIF / WebP / BMP / ICO` 原生图像比对（自动识别 Git LFS 指针并设置单图体积、边长与总像素安全上限，后台线程异步解码且带代次校验防串图）。
  - 可以选择**对照**模式并排查看两张图片，或选择**滑动**模式拖动分隔线比较不同版本。支持滚轮缩放、适应窗口 / 原始像素（1:1）、拖拽平移、**透明网格背景**切换以及分辨率、格式、位深与体积元信息展示；在「文件」视图中点击图片也可直接高清只读预览。
- **代码与差异**　在偏好设置中搜索本机字体。悬停或用方向键在示例 Diff 中试用，点击或按 Enter 应用到所有代码视图，按 Esc 或点击外部取消。点击字号可选常用值，使用加减按钮在 10–22 px 之间微调，也可通过 `⌥⌘= / - / 0` 或 `Ctrl+Alt+= / - / 0` 缩放。同页还可调整行高、Tab 宽度和差异视图及编辑器的默认选项。
- **灵活提交详情停靠、多选提交净变更聚合与批量操作**：提交详情支持一键切换「右侧停靠」或「日志下方宽屏分栏」并记忆分隔高度。日志中支持 `Shift+点击`、`⌘/Ctrl+点击`、`Shift+↑/↓`、`⌘A` 多选任意提交——连续区间直出净变更，非连续跨分支提交通过 `git log --stdin` 和 `git diff-tree --stdin` 批量读取；支持批量 Cherry-pick、Revert、修订对比与复制，并异步展示所属分支与标签胶囊。
- **原生一体化代码编辑器与行号槽 Git 集成**：项目文件树配备 30+ 种彩色矢量文件图标与实时筛选，支持 50+ 门语言（含 HTML 内嵌 CSS/JS）后台防抖异步高亮、撤销/重做、智能缩进、中文 IME、查找/替换（`⌘F`/`⌥⌘F`）、跳转行（`⌘G`）、软换行、书签（`F3`）、**行内嵌入式 Git Blame 栏**以及**行号槽实时变更色条与单块 Diff 预览/可撤销回滚**。
- **临时预览文件**。在「文件」页单击文件，用同一个斜体标签只读预览。双击文件或标签可固定，支持编辑的文本文件随即进入编辑状态。切回「历史」时保留之前选中的提交。
- **调整文件列表宽度**。拖动文件列表右侧的分隔线，切换仓库或重启后仍会保留上次的宽度。双击分隔线可恢复自动宽度。
- **搜索当前工作树的文件**。在「文件」页输入文件名或相对路径，无需展开目录。输入 `login/ts` 或 `lgn/idx` 都能找到 `src/pages/Login/index.tsx`，完整路径匹配优先。点击滚动条轨道或拖动滑块可跳到全部结果中的任意位置。按 ↑、↓ 选择，单击预览，回车或双击固定，点击定位图标在目录树中找到文件，按 Esc 清空搜索并返回原来的目录视图。
- **Git 忽略状态**。文件树淡化显示被忽略的文件和目录，选中后悬停在划线眼睛图标上可查看说明。默认搜索包含未被忽略的新文件，开启「包含已忽略项」可在本次搜索中查找 Git 忽略的文件。
- **抗锯齿贝塞尔提交图谱、精细时间与结构化检索**：双段曲率连续贝塞尔曲线按设备像素对齐并后台预栅格化缓存复用，搭配双环 `HEAD` 节点、Conventional 前缀弱化、作者头像、相对时间与本地日期一键切换（点时钟/日历图标，同步至全部仓库与文件历史，悬停或详情可看秒数），支持关键词与 `author:`、`branch:`、`after:`、`before:` 组合筛选、单文件历史/逐行 Blame 与任意修订对比。

### 4. 标签切换、后台任务与本机 Git

- **切换仓库。** 回访时优先恢复目标工作树可用的历史与计数，再在后台核对。快速切换时丢弃过时结果，写操作单独核验真实状态。
- **后台任务。** Git 查询、图片解码和语法高亮在后台执行。不同仓库可并行拉取和推送，同一仓库的操作互斥。顶栏和侧栏显示进度。
- **Windows 与 WSL2。** 添加 `\\wsl.localhost\<distro>\...` 或 `\\wsl$\<distro>\...` 下的仓库。GitHalo 解析路径时无需探测磁盘，再通过 `wsl.exe -d <distro> --exec` 调用发行版内的 Git。支持在该发行版中打开终端，也可以为每个仓库指定 Linux Git 路径。
- **原生桌面打磨、静默更新与全局自适应缩放**：完整 7 组 macOS 原生菜单栏、侧栏仓库原生向外拖拽目录至终端/访达/编辑器、Windows x64 安装程序与便携 ZIP（含 SHA-256 校验更新）、Ubuntu amd64 `.deb` 安装包、**无打扰按小时静默检查更新**、底部状态栏悬停预览与持久化 `90%`–`130%` 全局缩放。
- **本机 Git 与语言设置。** GitHalo 调用本机 `git`，使用其 SSH、GPG、钩子、`includeIf` 和凭据助手配置。可在简体中文和英文之间切换，也可跟随系统语言。

---

## 界面实机预览

以下均为深色主题原生渲染实拍，点击任意图片可查看高清原图。应用同时完整支持浅色主题与自动跟随系统外观。

<table>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/screenshots/zh-image-diff.png"><img src="docs/screenshots/zh-image-diff.png" alt="原生图片可视 Diff · 拖动分割线滑动对比修改前后图像，支持透明网格、缩放平移与分辨率元信息" width="100%" /></a>
      <br /><strong>原生图片可视 Diff（滑动分割线 + 透明网格）</strong><br />支持并排对照与拖动分割线滑动对比，覆盖提交历史、暂存区、工作区与 Stash，配备透明棋盘格、缩放平移与位深/体积元信息。
    </td>
    <td width="50%" valign="top">
      <a href="docs/screenshots/zh-branches.png"><img src="docs/screenshots/zh-branches.png" alt="三态分支与标签树 · 分支树停靠历史左侧，清晰浏览本地分支、远端和标签并单击筛选" width="100%" /></a>
      <br /><strong>三态分支与标签树</strong><br />将分支树停靠至历史左侧（或底栏抽屉 / 隐藏），按目录分组浏览本地分支、远端与标签，单击即筛选日志。
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/screenshots/zh-commit-diff.png"><img src="docs/screenshots/zh-commit-diff.png" alt="在合并视图选择要提交的文件，支持词级高亮与单块精准操作" width="100%" /></a>
      <br /><strong>选择提交范围</strong><br />勾选文件时不提前暂存。查看词级差异，也可按块暂存。
    </td>
    <td width="50%" valign="top">
      <a href="docs/screenshots/zh-fullscreen-diff.png"><img src="docs/screenshots/zh-fullscreen-diff.png" alt="全屏全文件 Diff 阅读器 · 完整文件上下文、可拖拽差异缩略标尺与并排/统一视图切换" width="100%" /></a>
      <br /><strong>全屏全文件 Diff 阅读器</strong><br />在完整文件上下文中审阅改动，保留逐块暂存/回滚按钮、右侧可拖拽差异缩略标尺与并排/统一视图切换。
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/screenshots/zh-files-editor.png"><img src="docs/screenshots/zh-files-editor.png" alt="项目文件树与一体化代码编辑器 · 彩色矢量图标、行号槽变更标记、文件历史与行内 Blame" width="100%" /></a>
      <br /><strong>项目文件树与一体化代码编辑器</strong><br />直接编辑代码或只读预览项目图片；行号槽实时标示本地变更，一键查看单文件历史与逐行 Blame。
    </td>
    <td width="50%" valign="top">
      <a href="docs/screenshots/zh-located.png"><img src="docs/screenshots/zh-located.png" alt="跨仓定位与一键返回 · 不切换 Git 分支直达目标提交，顶部横幅可返回搜索结果或恢复原页" width="100%" /></a>
      <br /><strong>跨仓定位与一键返回原页</strong><br />从跨仓搜索一键跳入目标仓库提交图而不切换分支，顶部横幅随时返回搜索结果或恢复定位前的原页面。
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/screenshots/zh-worktree.png"><img src="docs/screenshots/zh-worktree.png" alt="一等公民 Worktree 工作区 · 多分支独立目录并行开发，实时汇总本地改动与提交差" width="100%" /></a>
      <br /><strong>一等公民 Worktree 工作区</strong><br />同时管理多棵关联工作树的独立目录，实时展示各自本地改动与相对主仓的 <code>↓ / ↑</code> 差值，点击无感切入。
    </td>
    <td width="50%" valign="top">
      <a href="docs/screenshots/zh-worktree-sync.png"><img src="docs/screenshots/zh-worktree-sync.png" alt="一键同步主工作树与智能策略预览 · 核对目标目录、基准分支与引入提交，智能推荐同步策略" width="100%" /></a>
      <br /><strong>一键同步主工作树与智能策略预览</strong><br />同步前清晰核对目标目录、基准分支与待引入提交，智能推荐 Fast-Forward / Rebase <code>--autostash</code> / Merge。
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/screenshots/zh-stash.png"><img src="docs/screenshots/zh-stash.png" alt="Stash 与 Shelf 一体化管理 · 三层差异独立预览，支持不污染 Stash 的独立 Shelf 补丁搁置" width="100%" /></a>
      <br /><strong>Stash 与独立 Shelf 一体化管理</strong><br />在恢复前分别审阅已暂存、未暂存与未跟踪三层 Diff；一键切至 Shelf，将指定文件存为独立补丁。
    </td>
    <td width="50%" valign="top">
      <a href="docs/screenshots/zh-code-settings.png"><img src="docs/screenshots/zh-code-settings.png" alt="代码与差异排版设置 · 实时拟真 Diff 预览，调节等宽字体、字号、行高与 Tab 宽度" width="100%" /></a>
      <br /><strong>代码与差异</strong><br />试用字体并预览字号、行高与 Tab 宽度，确认后应用。
    </td>
  </tr>
</table>

---

## 性能表现

### 打开 100 个仓库时，回访一个标签需要多久？

我们在一台搭载 Apple 芯片的 Mac 上运行优化过的开发版，登记 100 个本地样本仓库，每个仓库各打开一个标签页。每轮从 1 号仓库出发，依次访问 2、3、2 号。**7.1 毫秒**是第二次访问 2 号仓库时首次画出缓存历史的中位耗时。后台校验仍在继续。

| 场景 | 更新选中状态 | 首次画出历史行 | 后台校验后绘制 |
| --- | ---: | ---: | ---: |
| 首次打开目标仓库 | **0.22 ms** | **92.7 ms** | 235.9 ms |
| 返回刚看过的仓库 | **0.16 ms** | **7.1 ms** | 218.0 ms |
| 连续切换 6 次，最后打开未访问仓库 | **0.33 ms** | **94.8 ms** | 295.7 ms |

> 各列从发出首次选择前开始计时，取三轮中位数，不含显示器刷新。三列时间无需相加。[测量方法与三轮数据](docs/interaction-performance_ZH.md#readme-计时方法)

### v0.10.21 的六种下载包

[正式版](https://github.com/chobitsX/githalo/releases/tag/v0.10.21)的 macOS DMG 均已签名并公证，Apple Silicon 版 **16.2 MiB**、Intel 版 **17.4 MiB**。Windows x64 安装程序 **12.2 MiB**、便携 ZIP **16.1 MiB**。Ubuntu amd64 DEB **16.8 MiB**、Linux x86-64 AppImage **20.6 MiB**。

### 以往的性能测量样本

以下是不同开发阶段的独立测量，使用的构建和工作负载各不相同。

- **差异高亮。** 一个 17,526 行、30 个变更块的 JavaScript 样本，后台语法高亮耗时约 **52 ms**。这项计时只覆盖高亮。
- **跨分支聚合。** 同一组 31 条提交改为批量读取后，子进程由至少 97 个降至 3 个，耗时从约 **1.6 s** 降至 **15 ms**。
- **提交图曲线。** 常见跨度的曲线准备与 CPU 绘制提交耗时中位数从 **318.6 µs** 降至 **28.0 µs**。超宽跨度从 599.0 µs 降至 588.9 µs。
- **Debug 窗口。** 首帧可交互时间 232–402 ms，稳态内存 RSS 为 68.7–69.4 MiB。
- **8 仓工作区。** 早期 Release 构建、热缓存，三轮中位数如下。
  - 恢复 SQLite 登记与分组：**3.1 ms**
  - 展开组至全部 8 仓本地 `↓ / ↑` 计数就绪：**463.7 ms**
  - 切仓至首个文本 Diff 解析就绪：**184.0 ms**
  - 整组 8 仓后台并发 Fetch 完成：**860.2 ms**

> 8 仓数据层基准使用 Apple 芯片 Mac、Git 2.50.1 和离线样本 `client/src/git/fixtures/sync.bundle`。在项目根目录运行下面的命令可测量本机的 8 仓工作区事件。百仓页面绘制另见上方测量方法。

```bash
cd client
cargo test --release --locked --no-default-features --test integration first_release_timings -- --ignored --nocapture
```

---

## 高频快捷键

| macOS | Windows / Linux | 功能 |
| --- | --- | --- |
| `⌘O` | `Ctrl+O` | 打开并添加本地仓库 |
| `⌘1` | `Ctrl+1` | 显示仓库栏并回到历史 |
| `⌘2` / `⌘3` / `⌘4` / `⌘5` | `Ctrl+2` / `Ctrl+3` / `Ctrl+4` / `Ctrl+5` | 分别打开文件、Commit、Worktree、Stash（含 Shelf） |
| `⌘\` | `Ctrl+\` | 显示或隐藏全局仓库栏 |
| `⌘B` | `Ctrl+B` | 在分支树停靠位置间切换（隐藏时恢复上次位置） |
| `⌘L` | `Ctrl+L` | 聚焦提交历史搜索与筛选栏 |
| `⌘K` / `⇧⌘K` | `Ctrl+K` / `Ctrl+Shift+K` | 打开 Commit 提交页 / Push 推送确认 |
| `⌘T` | `Ctrl+T` | 打开 Pull 拉取对话框 |
| `⇧⌘P` | `Ctrl+Shift+P` | 在 `···` 菜单中查找命令与设置 |
| `⌘S` | `Ctrl+S` | 保存内置编辑器中的文件 |
| `⌘=` / `⌘-` / `⌘0` | `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | 全局自适应缩放（`90%`–`130%`）/ 重置；加按 `Option` / `Alt` 调整代码与 Diff 字号（`10–22px`） |
| `←` / `→` | `←` / `→` | 在全宽提交 Diff 中切换上一份 / 下一份变更文件 |

---

## 安装与快速开始

运行 GitHalo 需要可用的 **Git 2.43+**。macOS 可通过 Homebrew 安装，各平台安装包均可从 **[GitHub Releases](https://github.com/chobitsX/githalo/releases/latest)** 下载。首次启动后按 `⌘O` / `Ctrl+O` 即可添加本地仓库。

### macOS

在 macOS 13 或更高版本上，[Homebrew 官方 Cask](https://formulae.brew.sh/cask/githalo) 会自动选择适用于 Apple Silicon 或 Intel 的安装包。在终端运行以下命令即可安装。

```sh
brew install --cask githalo
```

如需手动安装，请从 [GitHub Releases](https://github.com/chobitsX/githalo/releases/latest) 下载对应本机架构的 `.dmg`，将 **GitHalo.app** 拖入 `/Applications`。

- **Apple Silicon（M1 / M2 / M3 / M4+）**：`GitHalo-<version>-macos-arm64.dmg`
- **Intel Mac（x86_64）**：`GitHalo-<version>-macos-x86_64.dmg`

应用内的**检查更新**会自动匹配本机架构并校验安装包 SHA-256。

> **已签名并通过 Apple 官方公证**：官方发布的 macOS 安装包均使用 Apple Developer ID 证书（Hardened Runtime）签名、通过 Apple Notary Service 公证并离线装订票据，拖入 `/Applications` 后即可直接运行，无 Gatekeeper 隔离告警。

### Windows x64 与 WSL2

请先安装 Git for Windows 并确保终端可执行 `git`，按需选择以下安装包：

- **安装程序** `GitHalo-<version>-windows-x86_64-setup.exe`：支持简体中文与英文，当前用户免管理员权限安装，可自定义安装目录与桌面快捷方式；卸载时保留仓库列表与偏好设置。
- **便携版** `GitHalo-<version>-windows-x86_64.zip`：解压至独立目录，保留同目录所有 DLL 后直接运行 **GitHalo.exe**。

两种版本默认都使用 `%LOCALAPPDATA%\githalo`。Windows 安装包目前尚未配备 Authenticode 签名，系统可能弹出未知发布者提示。

**重装 Windows 时保留工作区**

1. 在 ZIP 版中打开「偏好设置 → 工作区与工具 → 应用数据 → 管理…」，选择「跟随程序」将数据保存在程序旁的 `GitHaloData` 中，或选择重装时会保留的本机磁盘上的自定义文件夹。程序目录需可写。
2. 「复制并重启」会复制仓库清单、分组、备注、常用偏好和本地头像。原数据保留，两份数据不会同步。请重新检查代理、Git 和终端设置。新副本默认关闭自动获取、在线头像和自动检查更新。仓库代码仍需单独备份。
3. 重装后直接运行保留下来的程序。如果重新解压了 ZIP，从欢迎页「从文件夹恢复…」或位置设置「使用已有数据…」选择可信的原数据目录，核对仓库和分组数量后切换。数据盘未连接时可以重试或重新定位。仓库本身的路径变动后需重新定位相应仓库。
4. 「检查更新」会为 ZIP 版选择带校验文件的 ZIP。退出应用后解压到原程序目录，保留 `GitHalo.zip-info`、位置记录 `GitHalo.data.ini` 和数据目录。安装版仍使用 Windows 用户目录。环境变量 `GITHALO_DB` 或旧版 `GIT_CLIENT_DB` 指定的路径优先于界面选择。

**原生 WSL2 仓库支持**：可直接添加或拖入 `\\wsl.localhost\<distro>\...` 或 `\\wsl$\<distro>\...` 下的仓库。GitHalo 自动通过无窗口 `wsl.exe --exec` 调用发行版内原生 Linux `git`，支持在对应发行版内打开终端及分仓库指定 Linux Git 路径。若 Windows Git 提示仓库根路径超长，可改用 `D:\repos` 等较短路径。

<details>
<summary>在 Windows 上本地打包安装包</summary>

在已安装 Rust、C++ 桌面开发工具和 Windows SDK 的 x64 Visual Studio Developer PowerShell 中运行 `.\client\windows\package.ps1`，将在 Cargo 目标目录的 `packages` 下生成便携 ZIP 及 `.sha256` 校验文件。

如需同时生成安装程序，请安装 Inno Setup 7.1.1 并运行 `.\client\windows\package.ps1 -Installer -IsccPath 'C:\path\to\ISCC.exe'`；也可对已有 ZIP 直接运行 `.\client\windows\installer.ps1 -ArchivePath 'C:\path\to\GitHalo-<version>-windows-x86_64.zip' -IsccPath 'C:\path\to\ISCC.exe'`。两种格式均包含所需 C++ 运行时 DLL 与 SHA-256 校验文件。

</details>

### Ubuntu amd64

从 [GitHub 最新发行版](https://github.com/chobitsX/githalo/releases/latest)下载 `GitHalo-<version>-linux-amd64.deb` 与同名 `.sha256` 文件并单独置于同一目录（自动安装校验覆盖 Ubuntu 24.04 与 26.04 x86-64）。已满足系统依赖时可直接安装：

```bash
sha256sum --check GitHalo-*-linux-amd64.deb.sha256 &&
  sudo dpkg -i ./GitHalo-*-linux-amd64.deb
```

首次安装或需要自动补齐依赖时，推荐使用 APT（通过临时副本避免 `_apt` 无法读取私有下载目录权限，不改动主目录权限）：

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

如果发行版不使用 DEB，可在 [GitHub Releases](https://github.com/chobitsX/githalo/releases) 选择提供 AppImage 的版本。将 `GitHalo-<version>-linux-x86_64.AppImage` 和对应的 `.sha256` 单独放在同一目录中，以普通用户身份运行。Ubuntu 用户仍可选择 [DEB 安装包](#ubuntu-amd64)。

```bash
sha256sum --check GitHalo-*-linux-x86_64.AppImage.sha256 &&
  chmod +x GitHalo-*-linux-x86_64.AppImage &&
  ./GitHalo-*-linux-x86_64.AppImage
```

需要 x86-64 Linux、glibc 2.35 或更高版本、Git 2.43+、Wayland 或 X11 桌面、支持 Vulkan 的驱动、libxcb 和系统字体。文件选择器依赖桌面门户。AppImage 使用系统 Git、凭据助手和 SSH 配置。与 DEB 共用工作区和偏好设置。更新时先退出应用，校验新文件后替换原文件并重新授予执行权限。

正常启动使用 FUSE 按需读取。系统限制 FUSE 时，可使用 `./GitHalo-*-linux-x86_64.AppImage --appimage-extract-and-run`。经常使用时，在空目录中用 `--appimage-extract` 解包一次，以后直接运行 `./squashfs-root/AppRun`，省去每次解包的时间。

### 从源码构建并运行

需要支持 Rust 2024 Edition 的稳定版 Rust 工具链；macOS 还需安装 Xcode 命令行工具。其他平台依赖详见[贡献指南](CONTRIBUTING.md)。

```bash
git clone https://github.com/chobitsX/githalo.git
cd githalo

# 构建并启动 Release 优化版本
cargo run --release --manifest-path client/Cargo.toml --locked
```

常用运行环境变量：

```bash
# 选择“跟随系统”时临时指定界面语言（"en" 或 "zh"）
GITHALO_LANG=en ./client/target/release/githalo

# 临时指定外观主题（"light" 或 "dark"，默认跟随系统外观）
GITHALO_THEME=light ./client/target/release/githalo

# 指定独立的 SQLite 工作区数据库（适合体验或隔离测试）
GITHALO_DB=/tmp/githalo-demo.sqlite3 ./client/target/release/githalo
```

仓库登记、分组与 Fetch 记录保存在本地应用数据目录，视图与语言偏好保存在同目录的 `preferences.ini` 中：

- **macOS**：`~/Library/Application Support/githalo/workspace.sqlite3`
- **Windows**：`%LOCALAPPDATA%\githalo\workspace.sqlite3`

---

## 平台支持与路线图

| 平台 | 当前状态 | 说明 |
| --- | --- | --- |
| **macOS (Apple Silicon)** | [Homebrew 或 DMG](#macos) | [v0.10.21](https://github.com/chobitsX/githalo/releases/tag/v0.10.21) 发版前，默认桌面测试通过 782 项 |
| **macOS (Intel x64)** | [Homebrew 或 DMG](#macos) | 独立签名并公证的 `macos-x86_64.dmg`，复用 GPUI Metal 后端 |
| **Ubuntu amd64** | 预编译 DEB | [安装说明](#ubuntu-amd64) · 已在虚拟 GNOME Wayland 会话验证窗口操作 |
| **其他 Linux 发行版** | 实验性支持 | [x86-64 AppImage](#linux-x86-64-appimage) · 也可从源码构建 Wayland / X11 原生客户端 |
| **Windows（x64 & WSL2）** | Windows 11 实机验证 | GPUI 原生桌面客户端，内置 WSL2 `wsl.exe` 自动路由，提供安装程序与便携 ZIP |

**后续规划**
- 自定义主题与用户配色方案扩展
- Git Submodules 与 Git LFS 专项工作流
- 更多 Linux 安装包格式

---

## 参与贡献

非常欢迎提交 Issue 和 Pull Request！开发环境配置、架构模块说明与验证规范请参考 [CONTRIBUTING.md](CONTRIBUTING.md)。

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
- **[LINUX DO](https://linux.do)**：热心的中文开源与开发者社区，感谢社区与佬友的交流与反馈。

完整第三方许可与归属声明见 [NOTICE](NOTICE)。

## 开源协议

GitHalo 基于 [Apache License 2.0](LICENSE) 协议开源。

本地存储、网络连接与数据控制说明见[隐私政策](PRIVACY.md#中文)。
