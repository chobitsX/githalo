# GitHalo Privacy Policy / 隐私政策

Effective date / 生效日期: 2026-12-11

## English

### 1. Local processing

GitHalo is an open-source desktop Git client and does not require a GitHalo account. It processes repository paths, file contents, commit history, and author names and email addresses contained in commits on your device to provide repository management and Git functionality. This information is not automatically uploaded to the project maintainers as telemetry or analytics.

### 2. Local storage

GitHalo stores repository registrations, groups, recent repository references, preferences, and synchronization state locally. On Windows, the default application data directory is `%LOCALAPPDATA%\githalo`. Repositories, commits, and Shelf patches remain in their respective local repository locations. Downloaded updates are stored in a local cache. The Windows installer also creates local installation logs.

If you configure a custom proxy, its address, bypass rules, and repository-specific settings are saved in the local preferences file. Any username or password included in a proxy URL is saved with that URL; the preferences file is not encrypted. These settings are not uploaded to the project maintainers.

### 3. Network connections

Automatic update checks are enabled by default and contact the GitHub API. The request User-Agent includes the GitHalo version. Update downloads use GitHub by default. If you choose a custom mirror, it receives your IP address and the public GitHub package URL. GitHalo still checks versions and retrieves checksums from GitHub. A one-time retry from GitHub preserves your mirror setting. These services receive information necessary for network requests, such as the source IP address and request information. Update requests do not include repository files, commit contents, or your local repository list. Automatic update checks can be disabled in settings.

Clone, fetch, pull, and push operations use your local Git installation to communicate with remote services you configure. By default, GitHalo checks the selected repository about every ten minutes while the app is open, including when its window is inactive. In **Preferences → Git → Automatic Fetch**, you can disable background checks, change the interval, include other top-level repositories, or disable scheduled fetching. A separate option, off by default, fetches updates from all registered repositories, including nested repositories, when you return from another app. Turn off both options to stop automatic fetching. Checking more repositories or running checks in the background may increase network and battery use. Remote services receive the authentication and Git protocol data required for these operations, including commits and file contents when pushed.

Tag comparison uses a separate read-only Git request to the selected remote of the active repository. When the foreground window displays the expanded Tags list or tags in commit details, GitHalo can request tag names and object IDs even if automatic fetch is off. It reuses results for five minutes. Collapse both lists to stop these visibility-based checks. A manual fetch or tag push can also trigger a check.

Online avatars are off by default. The History setting applies across repositories. Select **Local only for this repository** to exclude a repository and its linked worktrees. For GitHub noreply addresses, GitHub receives the account ID or username. For other addresses, Gravatar receives a SHA-256 hash of the trimmed, lowercased author email. This hash can still identify a known email address. GitHalo caches downloaded pictures locally. Turning the setting off cancels pending lookups and hides downloaded pictures. You can turn it off and clear downloaded pictures together. This keeps local overrides.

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

GitHalo 在本地保存仓库登记、分组、最近访问记录、界面偏好和同步状态等数据。Windows 默认数据目录为 `%LOCALAPPDATA%\githalo`。Git 仓库、提交记录及 Shelf 补丁保存在相应的本地仓库位置；下载的更新包保存在本地缓存目录。Windows 安装器还会在本地生成安装日志。

如果用户配置自定义代理，代理地址、绕过规则及按仓库设置将保存在本地偏好文件中。代理 URL 中包含的用户名或密码会随该 URL 一同保存；偏好文件不加密。这些设置不会上传给项目维护者。

### 3. 网络连接

GitHalo 默认启用自动检查更新，通过 GitHub API 获取发布信息；检查请求的 User-Agent 包含 GitHalo 版本号。用户下载更新时，应用会连接 GitHub 及其下载基础设施。相关服务会收到网络连接所必需的信息，例如来源 IP 地址和请求信息。更新请求不包含仓库文件、提交内容或本地仓库列表。用户可以在设置中关闭自动检查更新。 如配置自定义镜像，镜像会收到请求的 IP 地址及公开的 GitHub 安装包链接。版本和校验文件仍从 GitHub 获取。单次从官方源重试会保留镜像设置。

克隆、获取、拉取和推送通过本机 Git 连接用户指定的远端服务。GitHalo 运行期间默认约每十分钟自动获取当前仓库的远端更新，窗口处于后台时也会继续。可在「偏好设置 → Git 设置 → 自动获取」中单独关闭后台获取、调整频率、纳入更多顶级仓库或关闭定时获取。另可选择在从其他应用切回时获取所有已登记仓库（含子仓）的远端更新，该选项默认关闭。关闭定时获取和切回获取即可停用全部自动获取。扩大范围或允许后台获取可能增加网络流量和耗电。远端服务会按照相应操作接收必要的认证信息、Git 协议数据，以及推送时的提交和文件内容。

标签核对会通过 Git 向当前仓库所选远端单独发起只读请求。即使关闭自动获取，前台窗口显示展开的标签列表或提交详情中的标签时，GitHalo 仍可能查询远端标签名和对象 ID，结果复用五分钟。收起这两处列表即可停止由显示标签触发的核对。手动获取或推送标签也可能触发核对。

在线头像默认关闭。在历史列表中启用后，可以勾选「此仓库仅使用本地头像」来排除某个仓库及其关联工作树。对于 GitHub 隐私邮箱，GitHub 会收到账号 ID 或用户名。对于其他邮箱，GitHalo 去除首尾空白并转为小写后，将邮箱的 SHA-256 摘要发送给 Gravatar。已知邮箱仍可通过摘要匹配。下载的头像缓存在本地。关闭开关后，GitHalo 会取消待处理的请求并隐藏已下载的头像。也可以在关闭时一并清理下载缓存，本地指定的头像会保留。

本地 PNG 头像按作者邮箱跨仓库使用，优先于在线查询，可在头像菜单中移除。

连接可能使用系统、Git 或应用配置的代理。配置的代理会收到连接信息，以及用户配置所要求的代理认证信息。用户主动发起连通性测试时，GitHalo 可能连接配置的代理，或通过 Git 查询 HTTP/HTTPS 远端。用户配置的 Git、钩子、凭证助手及其他外部工具可能另行处理数据或发起网络请求。第三方服务对信息的处理适用其自身的隐私政策。

### 4. 凭证与统计

GitHalo 使用本机 Git 及其配置的认证机制，例如 SSH Agent 和凭证助手，不单独维护 Git 托管账号密码或令牌库。自定义代理凭证按上述方式处理。当前版本没有内置使用行为统计、广告追踪或自动崩溃报告上传功能。

### 5. 用户主动反馈

用户通过 GitHub Issues 等渠道主动提交反馈时，维护者可以看到用户提交的信息及其公开账号信息。公开反馈可能被其他人查看，请在提交日志、截图或仓库示例前移除密码、令牌、私有代码及其他敏感信息。

### 6. 数据控制与联系

用户可以关闭自动检查更新和自动获取远端更新，修改或移除代理设置，并从应用中移除仓库登记。移除登记不会删除实际仓库。Windows 安装版卸载时保留应用配置和仓库数据。本地设置会保留至用户修改或删除；更新缓存可能由应用替换或清理。用户可在退出应用后自行删除相应的本地应用数据目录。删除应用数据不会删除实际仓库内容或第三方服务已持有的数据。

隐私问题可通过[项目 GitHub 仓库的 Issues](https://github.com/chobitsX/githalo/issues) 联系维护者，请勿在公开 Issue 中提交敏感信息。本政策将在数据处理行为发生变化时更新。
