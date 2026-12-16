# Code signing policy

[简体中文](#中文)

## Windows signing status

GitHalo is testing Windows code signing. The publicly released Windows packages for v0.10.2 are unsigned. The self-signed test certificate is for internal verification only. Do not install it as a trusted certificate or distribute test builds.

Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

## Review and signing

- **Committers and reviewers** are [@chobitsX](https://github.com/chobitsX) and [@ymss1987](https://github.com/ymss1987). A maintainer reviews contributions from other authors, including changes to build scripts and workflows, before merging.
- **Signing approver** is [@ymss1987](https://github.com/ymss1987). Each production signing request requires manual approval after checking the source revision, build origin and intended files.

GitHub-hosted runners build GitHalo from [this repository](https://github.com/chobitsX/githalo). The Windows workflow signs `GitHalo.exe` first, then builds and signs the installer containing that executable. Both must identify GitHalo and match the package version. Third-party runtime libraries retain their original signatures.

For a production-signed release, download the installer or portable archive from [GitHub Releases](https://github.com/chobitsX/githalo/releases). Compare its SHA-256 with the matching checksum. Check **Properties → Digital Signatures → Details** on the installer or extracted `GitHalo.exe`. The signature must be valid and identify **SignPath Foundation**. A test signature does not meet this requirement.

See the [Privacy Policy](PRIVACY.md#english) for local storage, automatic update checks, Git network operations and external services.

## 中文

GitHalo 正在测试 Windows 代码签名。已发布的 v0.10.2 Windows 版尚未签名。自签名测试证书仅用于内部验证，请勿把它安装为受信任的证书，也请勿分发测试构建。

免费代码签名服务由 [SignPath.io](https://signpath.io/) 提供，生产证书由 [SignPath Foundation](https://signpath.org/) 提供。

- **代码提交与审查**由 [@chobitsX](https://github.com/chobitsX) 和 [@ymss1987](https://github.com/ymss1987) 负责。其他贡献者的修改，包括构建脚本和工作流，须经维护者审查后合并。
- **签名审批**由 [@ymss1987](https://github.com/ymss1987) 负责。每次生产签名均须人工核对源代码提交、构建来源和待签文件后批准。

GitHub 托管的运行器从[项目仓库](https://github.com/chobitsX/githalo)构建 Windows 版，先签署 `GitHalo.exe`，再用签过名的主程序制作并签署安装程序。两个文件的产品名均须为 GitHalo，版本号须与软件包一致。第三方运行库保留原签名。

下载带生产签名的版本时，请从 [GitHub Releases](https://github.com/chobitsX/githalo/releases) 获取安装包或便携压缩包并核对 SHA-256。右键点击安装程序或解压后的 `GitHalo.exe`，在 **属性 → 数字签名 → 详细信息** 中确认签名有效，且签署者为 **SignPath Foundation**。测试签名不能用于验证正式发布版本。

本地存储、自动更新检查、Git 网络操作和第三方服务的说明见[隐私政策](PRIVACY.md#中文)。
