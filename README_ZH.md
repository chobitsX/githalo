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
  <img src="https://img.shields.io/badge/Tests-440%2B%20项测试通过-brightgreen" alt="440+ 项测试通过" />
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

| **~16.2 MiB** | **~52 ms** | **7.1 ms** | **~100×** | **100%** |
| :---: | :---: | :---: | :---: | :---: |
| Apple Silicon DMG<br /><sub>无 Electron / 无 JVM</sub> | 17,500+ 行大文件 Diff<br /><sub>点击即开 · 后台异步高亮</sub> | 百仓标签热切换<br /><sub>首帧画出可读历史</sub> | 30+ 跨分支提交聚合<br /><sub>批量管线 ~15 ms 完成</sub> | 本机 Git CLI 兼容<br /><sub>SSH / GPG / Hooks 开箱即用</sub> |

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
- **原生性能**来自 Rust 和 GPUI。在测试用 Mac 上打开 100 个标签，切回最近访问的仓库时，[7.1 毫秒即可看到缓存的历史记录](#性能表现)，Git 随后在后台完成校验。
- **代码和图片一起审查。** 按差异块暂存修改，拖动分隔线比较图片版本，用三方编辑器解决冲突。GitHalo 调用本机 Git，沿用已有的 SSH、GPG 和 Git 钩子配置。

### 核心能力一览

| 维度 | GitHalo | Rebased / IntelliJ Git | GitKraken | Fork / Sublime Merge | GitHub Desktop |
| --- | :---: | :---: | :---: | :---: | :---: |
| **开源免费** | Apache-2.0 | Apache-2.0 | 闭源付费 | 闭源付费 | MIT |
| **底层引擎** | **Rust + GPUI (GPU 加速)** | JVM | Electron | 原生 / C++ | Electron |
| **多仓分组同步看板 (`↓ / ↑`) + 预览/常驻标签** | **原生内置（分组 + 双态标签）** | 单项目视角 | 收藏夹 + 标签 | 仅标签页 | 单仓切换 |
| **跨仓历史搜索、Diff 预览与无损定位** | **原生内置（并发检索 + 一键返回）** | 仅当前工程 | 不支持 | 不支持 | 不支持 |
| **自动发现子仓库** | **勾选纳管、折叠汇总、整树刷新** | 仅平铺检测 | 不支持 | 不支持 | 不支持 |
| **拖拽文件夹入组 & 容器目录批量建组** | **原生内置** | 手动添加 | 基础拖拽 | 基础拖拽 | 基础拖拽 |
| **Git Worktrees 一等管理** | **完整支持（独立面板 + 一键同步主工作树）** | 完整支持 | 有限支持 | 有限支持 | 不支持 |
| **按块暂存与局部提交 (Hunk Commit)** | **完整支持** | 完整支持 | 付费版 | 完整支持 | 按行暂存 |
| **交互式 Rebase & 内置三方解冲突** | **完整支持** | 完整支持 | 付费版 | 完整支持 | 不支持 |
| **独立 Shelf 补丁搁置（不污染 Stash）** | **完整支持** | 完整支持 | 不支持 | 不支持 | 不支持 |
| **大文件多变动 & 全屏全文件 Diff** | **毫秒级秒开（~52 ms）+ 全屏模式** | 完整支持 | 易卡顿 | 较快 | 基础对比 |
| **图片可视 Diff（对照 / 滑动分割线 + 透明网格）** | **原生内置（历史 / 暂存 / 工作区 / Stash）** | 基础对比 | 有限支持 | 支持 | 支持 |
| **多选提交净变更聚合 & 批量操作** | **完整支持（批量管线）** | 完整支持 | 有限支持 | 完整支持 | 不支持 |
| **本机 Git 兼容 & 分仓库 Git 版本** | **100% 原生 + 分仓独立配置** | 原生 | libgit2 | 原生 | 原生 |
| **Windows WSL2 仓库原生直连路由** | **原生内置（`wsl.exe` 零 I/O 自动路由）** | 部分支持 | 较慢 / 受限 | 受限 | 受限 |
| **跨平台原生桌面支持** | **macOS (Apple Silicon & Intel), Windows x64 + WSL2, Ubuntu amd64** | JVM | Electron | 原生 / C++ | Electron |
| **原生中 / 英双语** | **原生内置（随系统切换）** | 需插件 | 仅英文 | 仅英文 | 仅英文 |

---

## 核心亮点

### 1. 子仓库管理、多仓标签与跨仓搜索

- **左侧全局仓库栏 + 顶部双态仓库标签（斜体预览 / 常驻保留）**：
  - **预览与常驻。** 单击仓库名会复用同一个*斜体预览标签*。双击仓库名或标签，或开始填写提交草稿，即可让标签常驻。关闭标签后，仓库仍保留在左侧分组中。
  - **重启后继续浏览。** GitHalo 会恢复标签顺序、预览标签、当前仓库和窗口大小，并在桌面环境允许时恢复窗口位置。退出前关闭所有标签，下次启动就不会自动打开仓库。
  - **全状态独立记忆与百仓丝滑切换**：每个标签独立记住当前页面（文件 / 历史 / Commit / Worktree / Stash）、历史筛选条件、选中提交、滚动位置与提交草稿。标签旁的 `+` 支持按名称、路径或当前分支速搜已登记仓库；标签较多时自动收窄并支持横向滚动、两侧箭头翻动，点右端计数可直接搜索已打开标签。活动标签底部的渐变亮线跟随切换（可在「偏好设置 → 工作区与工具 → 减少动态效果」中关闭动效）。
- **跨仓历史搜索、即时 Diff 预览与一键无损定位**：
  - **只知道提交哈希，怎么找到仓库？** 点击仓库栏标题「＋」左侧的放大镜，粘贴完整哈希或至少 7 位十六进制前缀并按 Enter。即使未打开标签页，也能搜索全部已登记工作树，包括折叠组和子仓库。哈希匹配不受日期限制，每个命中的工作树各占一行，可在其他仓库仍在搜索时预览。没有前缀命中时，还可用至少 7 位的中间片段或尾号查找，每仓最多检查本地分支、远端跟踪分支和标签可达的最近 50,000 条提交。更早的提交可用哈希开头或完整哈希查找。搜索仅读取本地对象，不自动获取远端更新。
  - **按说明查找提交。** 日期范围用于筛选本地分支和远端跟踪分支上的提交标题及正文，结果显示在哈希匹配下方。从组标题进入只搜索该组。从历史页进入会带入当前搜索词，首次默认搜索已打开标签最近 7 天的记录。
  - 支持 `↑ / ↓` 快速切换结果并在右侧直接预览文件 Diff；点击**定位提交**，保留命中提交前后的历史，**无需切换 Git 分支**。定位到较早的提交时，可用「载入较新提交」向上浏览。[顶部定位横幅](docs/screenshots/zh-located.png)同时提供**返回搜索结果**与**返回原页**（完整恢复该标签定位前的视图状态）。搜索可随时中止，个别仓库读取失败不影响浏览已有结果，并可单独重试失败仓库。

<p align="center">
  <img src="docs/screenshots/zh-cross-search.png" alt="GitHalo 跨仓搜索：按关键词与日期范围并发检索多个仓库提交，直接预览 Diff 并一键定位至目标仓库" width="100%" />
</p>

- **按项目组织仓库**
  - 将本地仓库归入不同业务组，同一仓库可属于多个分组并共享实时状态。可以从访达或文件资源管理器拖入仓库，也可以在应用内跨组拖拽。拖入包含多个 Git 项目的普通目录，选择「按目录层级导入」可将分组关联到该目录。点击「刷新目录」核对新增和失效路径，仅应用勾选的变化。移出本组仍保留仓库登记、备注、子仓库和其他分组关系。
  - **切换显示方式**。右键分组标题或点击「…」，在「组内视图」选择「平铺」或「按目录」。设置会应用到本组所有仓库及其子仓库，后来加入的仓库也会沿用。右键父仓库可单独调整它在本组的「子仓库视图」，其他分组不受影响。再次选择组内视图即可统一。重启后保留视图和目录折叠状态。切换不会重新扫描磁盘或移动仓库。连续目录会合并，最多显示两层可折叠目录，更深的路径随仓库名显示。搜索时自动展开匹配路径，清空搜索后恢复。
  - **排列侧栏**：把分组标题、仓库或同一父仓下的子仓拖到目标行上半部或下半部，指示线标出插入位置。重启后保留顺序，「未分组」固定在末尾。有本地改动或待同步的子仓默认靠前，仍可拖到任意同级位置。每轮只前置一次。手动拖动后，继续编辑、暂存或待同步数量变化都不会打乱顺序。等本地改动和待同步提交都清零，再有改动时才会重新前置。要始终保留手动顺序，在 **偏好设置 → 工作区与工具** 关闭「有改动或待同步的子仓优先显示」。
  - **仓库备注**仅保存在本机。克隆时点「添加备注」，也可以右键点击侧栏中的仓库或子仓，添加或编辑多行备注。悬停在仓库行上可预览备注，清空内容并保存即可删除。
  - **补充扫描**。磁盘上新增子仓库后，可从父仓菜单重新扫描。自动扫描最多向下查找 4 层、检查 4,000 个目录，跳过符号链接和常见依赖、构建目录，遇到 Git 仓库就停止向下查找。需要跨越仓库边界时，右键父仓库打开「扫描子仓库…」，选择「深度扫描」，核对路径后再纳管。
- **零噪音实时同步看板 & 分支树三态自由布局**：
  - 仓库栏内置 **`全部 / 有改动 / 待同步`** 即时筛选，仅在存在变动或提交差时显示紧凑彩色改动数、`↓ 落后 / ↑ 领先` 胶囊与 `{n} wt` 关联工作树徽章（彻底消除 `0 / 0` 噪音）。
  - 点击「文件」左侧布局图标（Shift 反向轮换、右键直选，或按 `⌘B` / `Ctrl+B`），可在**仓库列表下方、标签页内历史左侧、完全隐藏**三种分支与标签树位置间自由切换；仓库栏也可通过 `⌘\` / `Ctrl+\` 一键收起，把完整画布留给历史图谱或代码。
- **获取全部仓库**。点击仓库栏顶部的云朵箭头，或从 Git 菜单选择「获取全部仓库」，按各远端配置获取更新，涵盖折叠分组、未分组仓库和已登记的子仓库。悬停在分组上可用同样的图标仅获取本组。批量获取可在仓库栏顶部取消。双箭头按钮用于重读本地状态。获取不会合并代码。
- **按分支预览拉取和推送**。仓库行的 `↓N` 和 `↑N` 分别汇总本地各分支与可比较的上游、推送目标之间的提交差。同一提交可能计入多条分支。点击数字查看明细，每次选一条分支预览并确认。拉取预览会根据本地引用列出最新的待拉入提交（最多 50 条），确认前即可了解改动内容和作者。拉取其他分支只允许快进，不切换工作区。顶部工具栏显示当前分支。单击「拉取」可在安全时直接快进。要先看提交，点击「拉取」右侧的下拉箭头。右键、Shift 单击或 ⌘T / Ctrl+T 可查看完整拉取选项。侧栏 ↑N 按实际推送目标列出待推送提交。点击列表中的短哈希可复制完整提交 ID。
- **分支比较**。在拉取预览中点某条提交查看变更文件和逐行差异，或点「查看完整比较」分页浏览上游与本地各自独有的提交。文件汇总只显示从共同祖先起所选一侧的变更。选择「两端快照」可直接比较两个分支。历史中右键单条提交可与本地工作树比较，包含已跟踪文件尚未提交的改动。预览不会自动获取远端更新，拉取时实际结果可能变化。
- **自动获取**默认约每十分钟检查一次当前仓库。GitHalo 运行期间，切换到其他应用也会继续检查。可在「偏好设置 → Git 设置 → 自动获取」中调整频率、单独关闭后台获取或关闭定时获取。
  - 选择「当前仓库和全部顶级仓库」即可涵盖折叠分组和未分组仓库。当前仓库会完整获取，其他仓库分批检查当前分支的上游更新。子仓库仅在选中时获取。自动获取不会合并代码。
  - **切回 GitHalo 时获取全部仓库** 默认关闭。启用后，从其他应用切回并停留 600 毫秒，就会静默获取全部已登记仓库（含子仓）的各远端更新，关闭定时获取后仍可使用。从菜单或文件选择器返回不会触发获取。已有批量任务运行或取消中时跳过本次切回。
  - 悬停在仓库行可查看上次成功获取时间或失败提示。也可以手动获取单个仓库、父仓及全部子仓库，或整个分组。
- **一等公民 Git Worktree 工作区 & 一键同步主工作树**：
  - 独立 **`Worktree`** 视图（`⌘4` / `Ctrl+4`）专为多分支并行开发与 AI Coding Agent 工作树场景打造——无感切入任意关联 worktree（完整接管文件、历史、Commit、Diff 与分支树而**不污染主仓库树**），顶栏展示 `WT · <name>` 身份胶囊与一键回主仓按钮，失效路径可自动清理自愈。
  - 异步汇总每棵工作树的本地改动数与相对主工作树的 `↓ / ↑` 提交差，选择「**同步主工作树**」时先预览目标目录、基准分支与即将引入的提交，再智能推荐 Fast-Forward / Rebase `--autostash` / Merge（主仓领先远端时可切换同步基准），全流程隔离在目标工作树内执行，遇冲突自动跳入 Commit 三方解冲突闭环。

### 2. 完整的专业级 Git 工作流

- **在终端中打开**　点右上角「… → 在终端中打开」，或在输入框和代码编辑器外按 <kbd>Ctrl</kbd> + <kbd>`</kbd>，进入当前工作树。右键仓库、标签页、工作树、项目目录或文件可直接打开对应目录，无须先切仓。首次检测到多个终端时，可选「仅本次打开」或「设为默认并打开」。所有仓库共用默认终端。在「偏好设置 → 工作区与工具 → 外部终端」可更改、测试默认终端，手动选择程序或恢复「下次重新询问」。Windows 上的 WSL 工作树使用所属发行版的 Shell。
- **历史中的分支与标签**　通过眼睛菜单或右键表头，选择说明左侧、说明右侧、独立列或仅数量。拖动独立列左边界调整宽度，双击重置。悬停或用 Tab 聚焦可看全名，点名称可选择要复制的引用，点 **+N** 只看折叠的部分。
- **历史列表与哈希**　哈希列默认关闭。显示偏好会自动保存，重启后仍然生效。点击「提交详情」旁的眼睛图标或右键单击表头，可选择哈希、作者和时间列，也可调整头像、分支与标签的折叠方式和合并提交标记。窄窗会暂时隐藏放不下的列，放宽后自动恢复。悬停短哈希可在底部状态栏查看完整值，单击复制完整哈希，按住 Shift 单击复制前 8 位，右键可连同提交说明一起复制。列表获得焦点时，按 `⌘C` / `Ctrl+C` 复制选中提交的完整哈希，加按 Shift 复制短哈希。
- **作者头像**　点击历史页的眼睛图标，再点「显示作者头像」右侧的状态。「在线头像」默认开启，每个仓库的选择都会保留，重启后仍然生效。GitHalo 优先使用本地图片，开启联网时可通过公开提交或邮箱匹配缺失的头像。右键头像可查看来源或设置本地图片。「更多选项」里可以将当前选择设为默认，或清除下载缓存。[头像隐私说明](PRIVACY.md)
- **双模式变更树与精准局部提交**：默认**合并视图**采用**纯 UI 复选框原子提交**——以醒目橙色 `U` 徽标区分未跟踪文件，勾选不提前污染 Git 暂存区、文件列表绝不跳动瞬移；同时支持一键切换经典「已暂存 / 未暂存」双区视图（三态复选框直连 Git Index，局部 Hunk 自动呈现半选态 `−`）。支持按文件或单个变更块暂存/取消暂存/局部提交，内置 7 键专业工具栏、右键加入 `.gitignore` / 回滚 / 搁置 / 编辑器打开、提交历史消息下拉、`⌘Enter` / `Ctrl+Enter` 快速提交、提交前审查窗口以及 `-s` Signed-off-by、`--no-verify`、Conventional 前缀选项。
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

### 3. 万行级大文件 Diff 秒开、图片可视对比、代码排版引擎与内置编辑器

- **万行级大文件 Diff 毫秒秒开（零主线程卡顿）**：提交 Diff、工作区 Diff、Stash Diff 与 Shelf Diff 全部采用可见区虚拟化渲染，点击文件**即刻呈现 Diff 正文与词级行内差异**，再由后台线程池无感异步贴上 `syntect` TextMate 语法高亮（自动丢弃过期任务）。针对超大改动与压缩文件，内置新旧流分离、按 Hunk 重置解析状态与嵌套深度/耗时熔断保护，哪怕面对 **17,500+ 行 / 30 Hunks** 的巨型改动文件也能毫秒级展开、丝滑滚动。
- **全屏全文件 Diff、空白符控制与丝滑交互**：清透三色语义（修改冰蓝 / 新增薄荷绿 / 删除柔玫瑰），配备中间双行号、GPUI 矢量三次贝塞尔连接带、右侧**可拖拽差异缩略标尺**、左右同步横向滚动、**自由文本划词复制**及 `↑ / ↓` 差异跳转。支持一键切入**全屏完整文件 Diff 阅读器**（完整保留按块暂存/取消暂存/回滚按钮与 `← / →` 文件翻页），全链路贯通 `--ignore-all-space`（开启时自动护栏防止局部 Hunk 破坏索引），并通过纯 Canvas 覆盖层可视化空格/Tab/行尾空白，确保划词复制 100% 纯净。
- **原生图片可视 Diff 与项目图片只读预览**：
  - 全面覆盖**提交历史、暂存区、工作区改动与 Stash**，支持 `PNG / JPEG / GIF / WebP / BMP / ICO` 原生图像比对（自动识别 Git LFS 指针并设置单图体积、边长与总像素安全上限，后台线程异步解码且带代次校验防串图）。
  - 可以选择**对照**模式并排查看两张图片，或选择**滑动**模式拖动分隔线比较不同版本。支持滚轮缩放、适应窗口 / 原始像素（1:1）、拖拽平移、**透明网格背景**切换以及分辨率、格式、位深与体积元信息展示；在「文件」视图中点击图片也可直接高清只读预览。
- **代码与差异**　在偏好设置中搜索本机字体。悬停或用方向键在示例 Diff 中试用，点击或按 Enter 应用到所有代码视图，按 Esc 或点击外部取消。点击字号可选常用值，使用加减按钮在 10–22 px 之间微调，也可通过 `⌥⌘= / - / 0` 或 `Ctrl+Alt+= / - / 0` 缩放。同页还可调整行高、Tab 宽度和差异视图及编辑器的默认选项。
- **灵活提交详情停靠、多选提交净变更聚合与批量操作**：提交详情支持一键切换「右侧停靠」或「日志下方宽屏分栏」并记忆分隔高度。日志中支持 `Shift+点击`、`⌘/Ctrl+点击`、`Shift+↑/↓`、`⌘A` 多选任意提交——连续区间直出净变更，非连续跨分支提交经单进程 `git --stdin` 批量管线毫秒聚合；支持批量 Cherry-pick、Revert、修订对比与复制，并异步展示所属分支与标签胶囊。
- **原生一体化代码编辑器与行号槽 Git 集成**：项目文件树配备 30+ 种彩色矢量文件图标与实时筛选，支持 50+ 门语言（含 HTML 内嵌 CSS/JS）后台防抖异步高亮、撤销/重做、智能缩进、中文 IME、查找/替换（`⌘F`/`⌥⌘F`）、跳转行（`⌘G`）、软换行、书签（`F3`）、**行内嵌入式 Git Blame 栏**以及**行号槽实时变更色条与单块 Diff 预览/可撤销回滚**。
- **临时预览文件**。在「文件」页单击文件，用同一个斜体标签只读预览。双击文件或标签可固定，支持编辑的文本文件随即进入编辑状态。切回「历史」时保留之前选中的提交。
- **调整文件列表宽度**。拖动文件列表右侧的分隔线，切换仓库或重启后仍会保留上次的宽度。双击分隔线可恢复自动宽度。
- **搜索当前工作树的文件**。在「文件」页输入文件名或相对路径，无需展开目录。输入 `login/ts` 或 `lgn/idx` 都能找到 `src/pages/Login/index.tsx`，完整路径匹配优先。点击滚动条轨道或拖动滑块可跳到全部结果中的任意位置。按 ↑、↓ 选择，单击预览，回车或双击固定，点击定位图标在目录树中找到文件，按 Esc 清空搜索并返回原来的目录视图。
- **Git 忽略状态**。文件树淡化显示被忽略的文件和目录，选中后悬停在划线眼睛图标上可查看说明。默认搜索包含未被忽略的新文件，开启「包含已忽略项」可在本次搜索中查找 Git 忽略的文件。
- **抗锯齿贝塞尔提交图谱、精细时间与结构化检索**：双段曲率连续贝塞尔曲线按设备像素对齐并后台预栅格化缓存复用（绘制提速约 11 倍，1×/2× 屏零锯齿），搭配双环 `HEAD` 节点、Conventional 前缀弱化、作者头像、相对时间与本地日期一键切换（点时钟/日历图标，同步至全部仓库与文件历史，悬停或详情可看秒数），支持关键词与 `author:`、`branch:`、`after:`、`before:` 组合筛选、单文件历史/逐行 Blame 与任意修订对比。

### 4. 为极致性能、零闪烁交互、Windows WSL2 与原生桌面质感而生

- **切仓零闪烁与显示/写权限严格分离**：回到已访问的仓库时，先瞬时恢复该工作树自有历史与计数快照，再在后台静默核对——数据未变时 Commit / Stash 计数保持稳定绝不先清空再闪烁。校验期间缓存不授予任何写入权限；快速连切时过时读取自动丢弃，迟到结果绝不串仓或覆盖草稿。
- **性能优先架构 & Pull/Push 实时流式进度**：所有 Git 子进程、磁盘 I/O、图像解码与语法高亮全部运行在后台线程池；内联弹出菜单消除窗口焦点切换与着色器编译卡顿。Pull / Push 支持跨仓并发执行（同仓互斥），实时流式解析 `git --progress` 阶段与百分比，同步呈现在顶栏、进度横幅、侧栏胶囊与状态栏。
- **Windows WSL2 仓库原生直连支持（`wsl.exe` 自动路由）**：在 Windows 上直接添加或拖入 `\\wsl.localhost\<distro>\...` / `\\wsl$\<distro>\...` 下的 WSL2 仓库——GitHalo 零磁盘 I/O 自动识别，通过无窗口 `wsl.exe -d <distro> --exec` 直连发行版内原生 Linux `git`，彻底告别跨 9P 运行 Windows `git.exe` 的卡顿与权限/行尾异常；支持发行版内直开终端、分仓库指定 Linux Git 路径、侧栏悬停展示 `WSL2 (<distro>)`，发行版未启动时安全隔离报错。
- **原生桌面打磨、静默更新与全局自适应缩放**：完整 7 组 macOS 原生菜单栏、侧栏仓库原生向外拖拽目录至终端/访达/编辑器、Windows x64 安装程序与便携 ZIP（含 SHA-256 校验更新）、Ubuntu amd64 `.deb` 安装包、**无打扰按小时静默检查更新**、底部状态栏悬停预览与持久化 `90%`–`130%` 全局缩放。
- **100% 直接驱动本机 Git CLI、显式确认与原生中/英双语**：不依赖 `libgit2` 重写协议层，天然兼容本机 SSH Agent、GPG 签名、Git Hooks、`.gitconfig` `includeIf` 与凭据管理器；破坏性及远端写入操作均带明确确认预览；界面原生提供简体中文与英文，随系统自动切换或手动指定。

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
      <a href="docs/screenshots/zh-commit-diff.png"><img src="docs/screenshots/zh-commit-diff.png" alt="合并视图纯 UI 勾选与按需提交 · 不污染暂存区，支持词级高亮与单块精准操作" width="100%" /></a>
      <br /><strong>合并视图纯 UI 勾选与按需提交</strong><br />纯 UI 复选框按需勾取本次提交文件（不污染暂存区、不跳行），右侧支持词级高亮与单 Hunk 精准暂存。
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
      <a href="docs/screenshots/zh-code-settings.png"><img src="docs/screenshots/zh-code-settings.png" alt="无锁代码与差异排版设置 · 实时拟真 Diff 预览，调节等宽字体、字号、行高与 Tab 宽度" width="100%" /></a>
      <br /><strong>无锁「代码与差异」排版设置</strong><br />调节等宽字体、字号、行距与 Tab 宽度时提供实时拟真 Diff 预览，修改即刻同步至全部代码与对比视图。
    </td>
  </tr>
</table>

---

## 性能表现

**极致性能与零卡顿高体感是 GitHalo 的第一工程准则。** 所有 Git 子进程、磁盘 I/O、图像解码与语法高亮均在后台线程池异步执行；长提交图、万级文件树与巨型 Diff 一律采用可见区虚拟化渲染（`uniform_list`）及预计算索引，杜绝渲染热路径全量扫描。

### 百仓标签切换实测（无闪烁等待帧）

回到已访问仓库时，GitHalo 先恢复该工作树自有历史与计数，再在后台核对；快速连切时自动取消/丢弃过时读取，且缓存绝不授予写入权限：

| 100 个仓库标签 | 更新选中状态 | 首次画出可读历史 | 后台核对完成后绘制 |
| --- | ---: | ---: | ---: |
| 首次打开目标仓库 | **0.22 ms** | **92.7 ms** | 235.9 ms |
| 返回刚看过的仓库 | **0.16 ms** | **7.1 ms** | 218.0 ms |
| 连续切换 6 次，最后打开未访问仓库 | **0.33 ms** | **94.8 ms** | 295.7 ms |

> 在 Apple Silicon Mac 上使用优化构建的开发版与 100 个本地示例仓库测试三轮，取各列中位数（均从收到首次选择起算，不含显示器刷新）。详见[测量方法与交互性能回归步骤](docs/interaction-performance_ZH.md#仓库标签的等待帧)。

### 渲染、大文件 Diff 与数据层实测样本（macOS Apple Silicon）

- **[v0.10.21](https://github.com/chobitsX/githalo/releases/tag/v0.10.21) 安装包体积** · macOS 的两款 DMG 均已签名并公证，Apple Silicon 版为 **16.2 MiB**，Intel 版为 **17.4 MiB**。Windows x64 安装程序为 **12.2 MiB**，Ubuntu amd64 `.deb` 为 **16.8 MiB**。
- **万行级大文件多变动 Diff 秒开（主线程 0 ms 阻塞）**：打开真实工程中 **17,500+ 行 / 30 个 Hunk** 的重度改动 JS 文件时，点击即刻虚拟化呈现正文与词级差异，全量后台 `syntect` 语法贴色仅需 **~52 ms**，配合新旧流分离、按 Hunk 重置与熔断保护，超大改动或压缩代码也能丝滑滚动。
- **跨分支多选提交约百倍提速**：选中 **30+ 条跨分支提交**聚合变更文件与 Diff，经单进程 `git log --stdin` + `git diff-tree --stdin` 批量管线仅需 **~15 ms**（相比逐条调用 90+ 子进程的 ~1.6 s 提速约 **100 倍**）。
- **抗锯齿贝塞尔提交图谱提速约 11 倍**：设备像素对齐的双段贝塞尔曲线后台预栅格化缓存复用，常见跨度单帧 CPU 绘制中位数由 **318.6 µs 降至 28.0 µs**。
- **原生窗口与内存占用（Debug 构建）**：首帧可交互 **232–402 ms**，稳态内存 RSS **68.7–69.4 MiB**。
- **8 仓库分组工作区（Release 数据层基准，热缓存，3 轮中位数）**：
  - 恢复 SQLite 登记与分组：**3.1 ms**
  - 展开组至全部 8 仓本地 `↓ / ↑` 计数就绪：**463.7 ms**
  - 切仓至首个文本 Diff 解析就绪：**184.0 ms**
  - 整组 8 仓后台并发 Fetch 完成：**860.2 ms**

> 数据层基准基于 Apple Silicon macOS、本机 Git 2.50.1 与内置离线测试夹具（`client/src/git/fixtures/sync.bundle`）。可在本地一键复跑：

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

运行 GitHalo 需要可用的 **Git 2.43+**（使用 `git fetch --porcelain`、`git show-ref --exists` 及局部块提交所需的 `git merge-file --object-id`）。macOS 可通过 Homebrew 安装，各平台安装包均可从 **[GitHub Releases](https://github.com/chobitsX/githalo/releases/latest)** 下载。首次启动后按 `⌘O` / `Ctrl+O` 即可添加本地仓库。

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

通过**检查更新 → 下载更新**获取新版本，GitHalo 校验 SHA-256 后可打开安装程序按提示更新（便携版解压至新目录启动即可继承配置）。工作区位于 `%LOCALAPPDATA%\githalo`。Windows 安装包目前尚未配备 Authenticode 签名，系统可能弹出未知发布者提示。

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
| **macOS (Apple Silicon)** | [Homebrew 或 DMG](#macos) | 完整桌面交互与 440+ 项自动化测试回归验证 |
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
