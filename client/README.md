# GitHalo Rust + GPUI 工程

本目录是 **GitHalo** 的独立 Cargo 工程（包名与可执行文件名均为 `githalo`）。完整产品介绍见根目录 [README.md](../README.md) 与 [README_ZH.md](../README_ZH.md)，参与开发与测试规范见 [CONTRIBUTING.md](../CONTRIBUTING.md)。

## 启动与使用

在项目根目录执行 `cargo run --manifest-path client/Cargo.toml --locked`（或 Release 版 `cargo run --release --manifest-path client/Cargo.toml --locked`）。首次启动从空列表添加本地工作树。左栏的加号菜单可新建分组、克隆或初始化仓库，组菜单可向指定组添加工作树，仓库行菜单可管理所属分组或修正登记路径。

### 仓库与标签

- **自动发现子仓库**。添加父仓库后，GitHalo 在后台查找其中的独立 Git 仓库，无需配置 Git Submodules。点击「纳管…」勾选确认，可挂在父仓下或单独建组。折叠父仓也能看到有改动和待同步的子仓数。右键父仓可重新扫描或选择「刷新主仓及全部子仓库」。[查看纳管前后对比](../README_ZH.md#自动发现子仓库)
- **仓库栏**管理所有仓库。使用「全部 / 有改动 / 待同步」筛选，点分组或仓库的刷新图标在后台获取更新。`↓` 和 `↑` 分别表示落后和领先所配置上游的提交数。展开父仓请点箭头或子仓数量。
- **标签栏**管理当前打开的仓库。单击仓库名复用一个临时标签，双击仓库名或标签即可常驻。标签旁的 `+` 能查找已登记仓库，点 `×` 关闭标签会保留登记。
- **重启**会恢复标签顺序、临时标签和当前仓库。关闭全部标签后重启会保持空白。窗口会恢复上次大小，位置受桌面环境限制。原显示器断开时，窗口会回到主屏幕。
- **标签内导航**包含文件、历史、Commit、Worktree 和 Stash。切仓后再回来，历史筛选、选择和滚动位置会恢复。右键点击「文件」左侧的布局图标，可将分支树放在仓库列表下方、历史左侧或隐藏。[查看布局与快捷键](../README_ZH.md#高频快捷键)

- **外部终端**　通过「… → 在终端中打开」或 <kbd>Ctrl</kbd> + <kbd>`</kbd> 打开当前工作树。右键项目文件会打开文件所在目录。首次使用时在后台检测常用终端。只找到系统终端时直接打开，检测到多个时可仅用一次或设为所有仓库的默认终端。「偏好设置 → 工作区与工具 → 外部终端」支持更改、测试、下次重新询问，也可手动选择支持工作目录的应用或可执行文件。程序路径保存在本地，不解析命令行模板。

### 历史与跨仓搜索

点历史页眼睛图标或右键表头可调整分支与标签的位置。独立列可拖动左边界，双击恢复默认。窗口过窄时临时改用行内显示，放宽后恢复。点标签查看该提交的直接引用，选择一项复制完整名称。

「历史」默认读取最近 200 条可达提交，可继续加载。支持组合使用 `author:`、`branch:`、`after:`、`before:`、提交说明和哈希进行筛选。选中提交后，单击变更文件预览，双击展开全宽 Diff。文本支持并排与统一视图、文件历史和逐行 Blame；常见图片格式（PNG / JPEG / GIF / WebP / BMP / ICO）支持对照与可拖拽分割线滑动对比、缩放平移及透明网格预览（覆盖历史、暂存区、工作区与 Stash，项目文件树亦支持只读图片预览）。

从仓库标题栏「＋」左侧的放大镜进入「跨仓搜索」，默认搜索全部已登记工作树。历史页入口首次默认选中打开的标签，分组入口只搜索该组。输入完整提交哈希或至少 7 位十六进制前缀后按 Enter，即可跨日期查找本地提交，无需 Fetch。没有前缀命中时，尝试在每仓最近 50,000 条提交中匹配哈希中部或尾部。定位优先保留目标仓库的历史范围，较早的结果可向两个方向加载。提交说明和正文按日期检索。结果逐步返回时可以直接预览、停止或定位，个别仓库失败时可单独重试。点「返回原页」恢复目标标签先前的状态。[查看产品亮点](../README_ZH.md#核心亮点)

### 导出与应用补丁

- 在「历史」右键单次提交，或选中多次提交后右键，选择「导出提交补丁…」。GitHalo 使用 Git format-patch 生成一个标准 .patch 文件，按历史列表从旧到新的顺序包含所选提交及二进制变更。合并提交有多个父提交，不能直接导出为普通提交补丁。仅需完整文件时可使用「导出存档…」。
- 通过右上角「… → 应用补丁…」选择文件，或将补丁拖到仓库行、仓库标签页或当前工作区。导入前检查目标路径和分支，按左右键切换提交、上下键切换文件。选择多份文件时会按文件名排序，建议保留 Git 生成的数字前缀。
- 标准提交补丁在确认后通过 Git am 创建新提交，保留原作者和说明，新提交 ID 可能变化。请先提交或搁置已跟踪文件的本地修改。普通 Git diff 只应用到工作区，不提交、不暂存。两种补丁请分开导入。单次最多 64 份提交或文件、32 MiB、10,000 项文件变更。
- 确认前和执行时都会检查可用性。若仓库钩子等导致 Git am 在写入期间中断，在目标仓库检查状态后使用 `git am --continue` 继续，或使用 `git am --abort` 中止。

### 本地数据与语言

工作树登记、组成员、展开状态和 Fetch 记录保存在系统本地应用数据目录的 `githalo/workspace.sqlite3`（macOS 默认为 `~/Library/Application Support/githalo/workspace.sqlite3`），视图偏好保存在同目录的 `preferences.ini`。可通过 `GITHALO_DB` 指定独立的 SQLite 工作区文件（向后兼容 `GIT_CLIENT_DB`），选择“跟随系统”时可通过 `GITHALO_LANG=en` 或 `GITHALO_LANG=zh` 临时指定语言。未知语言和缺失译文回退到英文。维护翻译请参考[贡献指南](../CONTRIBUTING.md#writing-user-facing-messages)。

### 暂存、提交与分支

在当前仓库标签中打开 **Commit**。合并列表支持勾选要提交的文件，单纯勾选不会改变 Git 暂存区。切到已暂存 / 未暂存视图可分别查看两侧的 Diff。文本文件支持按变更块暂存、取消暂存和局部提交。新增、删除、二进制等以整文件操作为主。存在冲突时先解决冲突。

填写提交说明会让临时标签自动常驻。每个工作树的草稿保留在当前窗口中。提交前可用审查窗口核对范围和实际差异。外部变更导致预览过期，或两侧重叠改动无法安全分开时，界面会给出原因。提交沿用本机 Git 的钩子和签名配置。

在顶栏分支菜单新建或切换本地分支。Pull 默认仅快进，也可根据需要选择其他整合方式。Push 显示实际推送远端和目标分支，便于核对推送地址与上游不同的情况。

### 并行工作树

在 **Worktree** 中查看主工作树及关联工作树的目录、分支和本地改动。打开关联工作树后，顶栏会显示当前工作树。同步前先查看目标路径、基准分支和即将引入的提交，再选择可用的快进、合并或变基方式。

### Stash 与 Shelf

进入当前仓库标签的 **Stash** 页面，点「保存…」填写说明，可选择包含未跟踪文件或保留暂存区。点一条记录可分别查看已暂存、未暂存和未跟踪文件的差异。

选择「应用并保留…」（Apply）可保留原记录。「应用并移除…」（Pop）会在恢复成功后移除条目。需要恢复原暂存区时，勾选「恢复暂存状态」。当前分支已有较多新提交时，可用「恢复到新分支…」从原基点继续。关联工作树共享 Stash 列表，操作前请核对目标目录、分支和条目。

切到 **Shelf** 可搁置和恢复指定文件。补丁存放在 `<git-common-dir>/githalo-shelf/`，不修改 `refs/stash`。

Pop 遇到冲突时，先查看状态提示中的文件，原 Stash 仍在。使用 reftable 引用格式且有多条记录时，可用 Apply 恢复。Pop、Drop 和恢复到新分支有移除记录的步骤，当前版本会在写入前提示这一限制。

## 本地验证

本轮验证环境为 macOS Apple Silicon、Rust/Cargo 1.98.1、Xcode 26.6 和本机 Git 2.50.1。Git 需支持 `fetch --porcelain`、`show-ref --exists`，同文件两侧的局部提交还会用到 `merge-file --object-id`。首次构建需要取得清单中指定修订的 GPUI 源码和锁文件中的依赖。macOS 后端使用系统字体和运行时编译的 Metal 着色器。通过 rustup 安装工具链的终端若找不到 Cargo，可执行 `export PATH="$HOME/.cargo/bin:$PATH"`。

```sh
cd client
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

去掉默认的 `desktop` 特性也可运行整个数据层和集成测试。Git 测试使用[内置离线夹具](src/git/fixtures/README.md)和临时目录。手动基准覆盖后台结果应用到工作区的耗时。导航改动还需按[交互性能验收步骤](../docs/interaction-performance_ZH.md)检查有缓存、首次打开、快速切换及慢请求的画面。

```sh
cargo test --locked --no-default-features
cargo test --release --locked --no-default-features --test integration first_release_timings -- --ignored --nocapture
```

## 模块入口

- [桌面入口](src/main.rs) 与 [GPUI 窗口](src/ui.rs) 负责原生窗口、目录选择、导航和交互。
- [导航布局](src/ui/navigation.rs) 区分全局仓库栏与仓内工具。[仓库标签](src/ui/repo_tabs.rs) 管理临时标签、常驻标签和视图恢复。
- [跨仓搜索窗口](src/ui/cross_search.rs) 负责范围、预览及跳转。[搜索逻辑](src/cross_history.rs) 在后台查询和合并多个仓库的提交。
- [工作区](src/workspace.rs) 管理当前工作树、后台任务与数据归属。[只读计数](src/workspace/indicators.rs) 维持校验期间的显示，[后台任务队列](src/workspace/runtime.rs) 丢弃过期读取。[登记存储](src/registry.rs) 持久化分组和按实际上游核验的获取记录。
- [Git 同步](src/git.rs)、[历史与 Diff](src/history.rs)、[图片解码与版本读取](src/image_diff.rs)和[项目目录](src/project_files.rs)分别读取引用、提交、图像和磁盘文件。[图片对比视图](src/ui/image_diff.rs)负责对照/滑动对比、缩放平移与只读预览。[工作树模型](src/worktree.rs)以稳定 ID 和路径版本标识请求目标。
- [暂存与局部提交](src/staging.rs)、[分支与远端操作](src/branch_ops.rs) 和[写操作调度](src/workspace/daily.rs) 共同校验预览、执行目标和完成结果。
- [Stash 列表与恢复](src/stash.rs)、[保存](src/stash/save.rs)及[条目内容](src/stash/content.rs)读写记录并按原始 Git 对象预览三部分 Diff。[工作区](src/workspace/stashes.rs)维护选中条目和切仓后的结果归属。
