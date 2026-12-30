# GitHalo Privacy Policy / 隐私政策

Effective date / 生效日期: 2026-12-11

## English

### 1. Local processing

GitHalo is an open-source desktop Git client and does not require a GitHalo account. It processes repository paths, file contents, commit history, and author names and email addresses contained in commits on your device to provide repository management and Git functionality. This information is not automatically uploaded to the project maintainers as telemetry or analytics.

### 2. Local storage

GitHalo stores repository registrations, groups, recent repository references, preferences, and synchronization state locally. To restore your session, local preferences include open repository IDs, the active and preview tabs, window size and position, and a display identifier when available. On Windows, the default application data directory is `%LOCALAPPDATA%\githalo`. Repositories, commits, and Shelf patches remain in their respective local repository locations. Downloaded updates are stored in a local cache. The Windows installer also creates local installation logs.

In the Windows ZIP build you can store app data beside the executable or in a local folder you choose. GitHalo records the selected folder and a profile identifier in `GitHalo.data.ini` beside the program and may retain the previous location record there. Copying creates a separate workspace and leaves the original intact. A new copy excludes proxy settings, external tool paths and arguments, update mirror addresses, downloaded avatars and update packages. Opening an existing folder uses that folder’s preferences, which may contain private information. Select only trusted folders and protect both copies.

GitHalo checks known local locations for terminal applications on demand. On macOS, it also reads their icons locally. Choosing a default saves the system terminal choice or the application path in local preferences. Opening a terminal once leaves the default unchanged. GitHalo passes the requested directory to the terminal. The test button opens the active worktree.

If you configure a custom proxy, its address, bypass rules, and repository-specific settings are saved in the local preferences file. Any username or password included in a proxy URL is saved with that URL; the preferences file is not encrypted. These settings are not uploaded to the project maintainers.

### 3. Network connections

Automatic update checks are enabled by default and contact the GitHub API. The request User-Agent includes the GitHalo version. Update downloads use GitHub by default. If you choose a custom mirror, it receives your IP address and the public GitHub package URL. GitHalo still checks versions and retrieves checksums from GitHub. A one-time retry from GitHub preserves your mirror setting. These services receive information necessary for network requests, such as the source IP address and request information. Update requests do not include repository files, commit contents, or your local repository list. Automatic update checks can be disabled in settings.

Clone, fetch, pull, and push operations use your local Git installation to communicate with remote services you configure. By default, GitHalo checks the selected repository about every ten minutes while the app is open, including when its window is inactive. In **Preferences → Git → Automatic Fetch**, you can disable background checks, change the interval, include other top-level repositories, or disable scheduled fetching. A separate option, off by default, fetches updates from all registered repositories, including nested repositories, when you return from another app. Turn off both options to stop automatic fetching. Checking more repositories or running checks in the background may increase network and battery use. Remote services receive the authentication and Git protocol data required for these operations, including commits and file contents when pushed.

Tag comparison uses a separate read-only Git request to the selected remote of the active repository. When the foreground window displays the expanded Tags list or tags in commit details, GitHalo can request tag names and object IDs even if automatic fetch is off. It reuses results for five minutes. Collapse both lists to stop these visibility-based checks. A manual fetch or tag push can also trigger a check.

**Online avatars** is on by default when there is no saved preference. GitHalo remembers the switch for the current repository and its linked worktrees across restarts. Previously saved choices, including local-only settings, are preserved. In **More options**, you can make that choice the default for repositories without their own setting. Local pictures take priority. When a lookup has no result, GitHalo displays initials.

- With automatic matching enabled, GitHalo uses HTTPS to read up to 100 recent public commits from the default branch of a supported GitHub.com or GitLab.com project. Matching happens locally. The host receives the project path, and picture requests use GitHub account IDs or same-host GitLab avatar paths. GitHalo does not send local commit IDs or Git credentials. Supported self-managed hosts starting with `gitlab.` require the repository switch. If an explicitly authorized project changes, online lookups pause until you re-enable the switch.
- When no project account matches or the public history is unavailable, GitHalo can look up pictures by email. GitHub receives the account ID or username for GitHub noreply addresses. Gravatar receives a SHA-256 hash of other trimmed, lowercased email addresses. Someone who knows an address can match its hash.
- A previous email-only or project-only permission keeps its original scope until you turn online avatars off and back on. Turning the switch off stops lookups and hides downloaded pictures in that repository. Project matches stay in memory. Thumbnails are cached on disk. **Turn off all lookups and clear cache** also removes project permissions and downloaded thumbnails.

Local PNG avatars are stored by author email across repositories. They take precedence over online lookups and can be removed from the avatar menu.

Connections may use system, Git, or application proxy settings. A configured proxy receives connection information and any proxy authentication required by your configuration. When you request a connectivity test, GitHalo may connect to the configured proxy or query an HTTP/HTTPS Git remote using Git. Your Git configuration, hooks, credential helpers, and other external tools may perform additional processing or network requests. Third-party services handle information under their own privacy policies.

### 4. Credentials and analytics

GitHalo relies on your local Git authentication configuration, including SSH agents and credential helpers. It does not maintain a separate store of Git hosting account passwords or tokens. Custom proxy credentials are handled as described above. The current version includes no usage analytics, advertising trackers, or automatic crash-report uploads.

### 5. Voluntary feedback

If you submit feedback through GitHub Issues or similar channels, maintainers receive the information you provide and your public account information. Public submissions may be visible to others. Remove credentials, tokens, private code, and other sensitive information before sharing logs, screenshots, or examples.

### 6. Control and contact

You can disable automatic update checks and automatic fetching, change or remove proxy settings, and remove repository registrations without deleting the repositories themselves. Uninstalling the Windows installer edition preserves application settings and repository data. Local settings remain until you change or remove them; cached updates may be replaced or cleaned up by the application. You may remove local application data after closing GitHalo. Removing application data does not remove repository contents or data already held by third-party services.

For privacy questions, contact the maintainers through the [project's GitHub Issues](https://github.com/chobitsX/githalo/issues) without posting sensitive information publicly. This policy will be updated when data-handling practices change.

## 中文

### 1. 本地数据处理

GitHalo 是开源桌面 Git 客户端，无需注册 GitHalo 账号。为提供仓库管理、历史浏览、文件比较和 Git 操作功能，应用会在用户设备上读取和处理仓库路径、文件内容、提交记录，以及提交记录中的作者姓名和电子邮箱等信息。这些数据不会作为遥测或分析数据自动上传给项目维护者。

### 2. 本地存储

GitHalo 在本地保存仓库登记、分组、最近访问记录、界面偏好和同步状态等数据。为恢复上次会话，本地偏好文件会记录已打开的仓库编号、当前标签和预览标签、窗口大小与位置，以及系统可提供的显示器标识。Windows 默认数据目录为 `%LOCALAPPDATA%\githalo`。Git 仓库、提交记录及 Shelf 补丁保存在相应的本地仓库位置；下载的更新包保存在本地缓存目录。Windows 安装器还会在本地生成安装日志。

Windows ZIP 版可将应用数据保存在程序旁或指定的本地目录。GitHalo 将选择的位置和数据标识保存在程序旁的 `GitHalo.data.ini`，并可能在同一目录保留前一次位置记录。复制会创建独立工作区并保留原件。新副本不包含代理配置、外部工具路径和参数、更新镜像地址、下载的头像和更新包。打开已有数据目录时会沿用该目录的偏好，其中可能包含私人信息。请只打开可信目录，并妥善保管两份数据。

GitHalo 按需在本机常用位置查找终端程序，在 macOS 上还会读取应用图标。设置默认终端时，系统终端选项或所选程序路径保存在本地偏好文件中。仅本次打开不更改默认值。打开终端时，GitHalo 会将目标目录传给终端程序。设置中的测试按钮会打开当前工作树。

如果用户配置自定义代理，代理地址、绕过规则及按仓库设置将保存在本地偏好文件中。代理 URL 中包含的用户名或密码会随该 URL 一同保存；偏好文件不加密。这些设置不会上传给项目维护者。

### 3. 网络连接

GitHalo 默认启用自动检查更新，通过 GitHub API 获取发布信息；检查请求的 User-Agent 包含 GitHalo 版本号。用户下载更新时，应用会连接 GitHub 及其下载基础设施。相关服务会收到网络连接所必需的信息，例如来源 IP 地址和请求信息。更新请求不包含仓库文件、提交内容或本地仓库列表。用户可以在设置中关闭自动检查更新。 如配置自定义镜像，镜像会收到请求的 IP 地址及公开的 GitHub 安装包链接。版本和校验文件仍从 GitHub 获取。单次从官方源重试会保留镜像设置。

克隆、获取、拉取和推送通过本机 Git 连接用户指定的远端服务。GitHalo 运行期间默认约每十分钟自动获取当前仓库的远端更新，窗口处于后台时也会继续。可在「偏好设置 → Git 设置 → 自动获取」中单独关闭后台获取、调整频率、纳入更多顶级仓库或关闭定时获取。另可选择在从其他应用切回时获取所有已登记仓库（含子仓）的远端更新，该选项默认关闭。关闭定时获取和切回获取即可停用全部自动获取。扩大范围或允许后台获取可能增加网络流量和耗电。远端服务会按照相应操作接收必要的认证信息、Git 协议数据，以及推送时的提交和文件内容。

标签核对会通过 Git 向当前仓库所选远端单独发起只读请求。即使关闭自动获取，前台窗口显示展开的标签列表或提交详情中的标签时，GitHalo 仍可能查询远端标签名和对象 ID，结果复用五分钟。收起这两处列表即可停止由显示标签触发的核对。手动获取或推送标签也可能触发核对。

未保存过偏好时，「在线头像」默认开启。当前仓库及其关联工作树共用这项设置，重启后仍然生效。升级时保留已有选择，包括仅使用本地头像的设置。可在「更多选项」中将当前选择设为其他未单独设置仓库的默认值。GitHalo 优先使用本地图片，没有匹配时显示姓名缩写。

- 开启自动匹配后，对于受支持的 GitHub.com、GitLab.com 项目，GitHalo 通过 HTTPS 读取默认分支最近 100 条公开提交，在本机匹配作者。平台会收到项目路径。获取图片时，GitHub 会收到账号 ID，GitLab 会收到同一站点的头像路径。GitHalo 不发送本地提交 ID 或 Git 凭据。主机名以 `gitlab.` 开头的受支持自建站点需在该仓库单独开启。已单独授权的项目发生变化时，暂停联网查询，重新打开开关后恢复。
- 未匹配到项目账号或无法读取公开提交时，GitHalo 会尝试按邮箱查找。对于 GitHub 隐私邮箱，GitHub 会收到账号 ID 或用户名。对于其他邮箱，GitHalo 去除首尾空白并转为小写后，将 SHA-256 摘要发送给 Gravatar。已知邮箱仍可通过摘要匹配。
- 旧版仅按邮箱或仅按项目匹配的授权范围保持不变，关闭后重新开启可使用自动匹配。关闭开关会停止当前仓库的查询并隐藏在线图片。项目匹配结果只保留在内存中，缩略图缓存在本地。「关闭所有在线头像并清除缓存」还会移除各仓库的平台授权和下载的缩略图。

本地 PNG 头像按作者邮箱跨仓库使用，优先于在线查询，可在头像菜单中移除。

连接可能使用系统、Git 或应用配置的代理。配置的代理会收到连接信息，以及用户配置所要求的代理认证信息。用户主动发起连通性测试时，GitHalo 可能连接配置的代理，或通过 Git 查询 HTTP/HTTPS 远端。用户配置的 Git、钩子、凭证助手及其他外部工具可能另行处理数据或发起网络请求。第三方服务对信息的处理适用其自身的隐私政策。

### 4. 凭证与统计

GitHalo 使用本机 Git 及其配置的认证机制，例如 SSH Agent 和凭证助手，不单独维护 Git 托管账号密码或令牌库。自定义代理凭证按上述方式处理。当前版本没有内置使用行为统计、广告追踪或自动崩溃报告上传功能。

### 5. 用户主动反馈

用户通过 GitHub Issues 等渠道主动提交反馈时，维护者可以看到用户提交的信息及其公开账号信息。公开反馈可能被其他人查看，请在提交日志、截图或仓库示例前移除密码、令牌、私有代码及其他敏感信息。

### 6. 数据控制与联系

用户可以关闭自动检查更新和自动获取远端更新，修改或移除代理设置，并从应用中移除仓库登记。移除登记不会删除实际仓库。Windows 安装版卸载时保留应用配置和仓库数据。本地设置会保留至用户修改或删除；更新缓存可能由应用替换或清理。用户可在退出应用后自行删除相应的本地应用数据目录。删除应用数据不会删除实际仓库内容或第三方服务已持有的数据。

隐私问题可通过[项目 GitHub 仓库的 Issues](https://github.com/chobitsX/githalo/issues) 联系维护者，请勿在公开 Issue 中提交敏感信息。本政策将在数据处理行为发生变化时更新。
