<div align="center">
  <img src="src-tauri/icons/128x128.png" width="112" alt="TamioX">
  <h1>TamioX</h1>
  <p>统一的跨平台远程连接工作台</p>
  <p>
    <a href="https://github.com/Albert-Li-Sz/TamioX/actions/workflows/desktop.yml"><img src="https://github.com/Albert-Li-Sz/TamioX/actions/workflows/desktop.yml/badge.svg" alt="Desktop build"></a>
    <a href="https://github.com/Albert-Li-Sz/TamioX/releases"><img src="https://img.shields.io/github/v/tag/Albert-Li-Sz/TamioX?sort=semver" alt="Latest tag"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MITNC--1.1-7cf7c5" alt="License"></a>
  </p>
  <p><a href="https://albert-li-sz.github.io/TamioX/">官网</a> · <a href="https://albert-li-sz.github.io/TamioX/download.html">下载</a> · <a href="https://albert-li-sz.github.io/TamioX/guide.html">使用指南</a> · <a href="README.en.md">English</a></p>
</div>

TamioX 将终端、文件、桌面、监控、端口转发和 MCP 审计放进一个桌面工作区，使用 Tauri 2、Rust 和 React 支持 macOS、Windows 与 Linux。

## 功能概览

- **终端** 支持 SSH、Telnet 和串口，可拖拽切换左右或上下分屏。SSH 与 SFTP 共用一套主机配置，支持通过 lrzsz 快速上传和下载文件。
- **文件** 支持 SFTP、FTP、SMB、WebDAV 和 NFS，文件会话只进入文件管理器。
- **桌面** 支持 VNC 和 RDP，桌面会话只进入桌面窗口。
- **监控** 使用 SSH 采集系统信息，并在主机卡片显示 CPU、内存和磁盘状态。
- **主机配置** 地址可以复用，每个启用协议独立维护端口、目录、凭据和专属参数。设备预设只作为标签，默认协议控制卡片上的连接按钮。
- **MCP 和审计** Codex 与 Google Antigravity 技能安装入口、明确授权、脱敏输出、本机加密存储和审计完整性校验。

## 直接下载

以下链接指向 v0.9.2 Release 的安装包。发布清单同时提供 SHA-256 和独立 Ed25519 签名。

| 平台 | 安装包 |
| --- | --- |
| Windows x64 | [MSI](https://github.com/Albert-Li-Sz/TamioX/releases/download/v0.9.2/TamioX_0.9.2_x64_en-US.msi) |
| macOS Apple Silicon | [DMG](https://github.com/Albert-Li-Sz/TamioX/releases/download/v0.9.2/TamioX_0.9.2_aarch64.dmg) |
| Linux x64 | [AppImage](https://github.com/Albert-Li-Sz/TamioX/releases/download/v0.9.2/TamioX_0.9.2_amd64.AppImage) · [DEB](https://github.com/Albert-Li-Sz/TamioX/releases/download/v0.9.2/TamioX_0.9.2_amd64.deb) |

## 开发、测试与打包

环境要求是 Node.js 24、npm 和稳定版 Rust。

```sh
npm ci
npm test
node scripts/check-i18n.mjs
node scripts/third-party-notices.mjs --check
npm run build
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo test --manifest-path src-tauri/Cargo.toml --locked
cargo clippy --manifest-path src-tauri/Cargo.toml --locked --all-targets -- -D warnings
```

桌面开发和打包说明在 [`docs/desktop.md`](docs/desktop.md)。SSH/SFTP 回环测试可以运行 `python3 scripts/test-loopback.py`。GitHub Actions 会构建 Windows MSI、macOS DMG、Linux AppImage 和 Linux DEB，并从 DMG 生成用于 macOS 应用内更新的完整应用压缩包。

## 安全说明

凭据和审计记录保存在本机加密保险库。TamioX 在发送凭据前验证主机指纹，MCP 操作默认需要明确授权，并记录协议和授权来源。更新器在安装前验证发布签名和文件哈希。iCloud 专属同步入口不包含在项目中，跨平台加密同步使用用户选择的文件夹。

## 更新日志

请查看 [`CHANGELOG.md`](CHANGELOG.md) 和 [Pages 更新日志](https://github.com/Albert-Li-Sz/TamioX/releases)。

## 许可证

TamioX 新增代码采用 [MITNC-1.1](LICENSE)。Tamio 和第三方依赖的原始许可统一收录在 [`src/licenses`](src/licenses)，其中包括 [`Tamio-LICENSE.txt`](src/licenses/Tamio-LICENSE.txt) 和 [`third-party.txt`](src/licenses/third-party.txt)。
