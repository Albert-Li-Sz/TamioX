# TamioX

![TamioX](src-tauri/icons/128x128.png)

跨平台的服务器工作台。用一套 Tauri 2、Rust 和 React 代码连接、观察并审计 macOS、Windows 与 Linux 上的服务器。

[![Desktop](https://github.com/Albert-Li-Sz/TamioX/actions/workflows/desktop.yml/badge.svg)](https://github.com/Albert-Li-Sz/TamioX/actions/workflows/desktop.yml)
[![Latest tag](https://img.shields.io/github/v/tag/Albert-Li-Sz/TamioX?sort=semver)](https://github.com/Albert-Li-Sz/TamioX/tags)
[![License](https://img.shields.io/badge/license-MITNC--1.1-7cf7c5)](LICENSE)

**[官网](https://albert-li-sz.github.io/TamioX/)** · **[下载](https://github.com/Albert-Li-Sz/TamioX/releases)** · **[使用指南](docs/guide.zh-CN.md)** · **[English](README.en.md)**

## 为什么是 TamioX

TamioX 把终端、文件、监控、端口转发和 MCP 审计放进同一个桌面工作区。它从 [Tamio 0.3.3](https://github.com/missuo/tamio/tree/v0.3.3) 迁移而来，继续保留原有的信息密度和像素尺度，同时面向全平台维护。

## 能力概览

- **连接** 每台机器可单独启用 SSH + SFTP、Telnet、VNC、RDP、FTP、SMB、WebDAV 和 NFS，SSH 保持为 Linux 服务器的默认能力
- **工作区** 终端、主机监控、进程与容器查看、双栏文件传输、代码片段和端口转发
- **自动化** MCP 工具调用、明确审批、一次 / 定时 / 永久授权与可撤销权限
- **审计** 加密本地记录、对话 ID 与标题、完整脱敏输出、授权追溯和链完整性验证
- **迁移** 从 Tamio 本机数据、OpenSSH 配置或加密同步文件导入
- **平台** Windows MSI、macOS DMG、Linux AppImage 与 DEB

在服务器编辑器中可以随时调整启用的连接方式。默认连接方式决定终端或文件工作区打开的路由，能力清单会保留在机器记录中，便于后续接入对应工作区。当前发行构建对 SMB、VNC 和 RDP 会明确提示适配器状态，不会伪装成可用连接。

## 安装

从 [GitHub Releases](https://github.com/Albert-Li-Sz/TamioX/releases) 选择对应平台的安装包。正式发布清单会同时提供 SHA-256 和独立 Ed25519 签名。

| 平台 | 文件 | 安装方式 |
| --- | --- | --- |
| Windows | `.msi` | 运行安装程序 |
| macOS | `.dmg` | 将 TamioX 拖入 Applications |
| Linux | `.AppImage` | `chmod +x TamioX_*.AppImage && ./TamioX_*.AppImage` |
| Debian / Ubuntu | `.deb` | `sudo apt install ./TamioX_*.deb` |

## 开发

环境要求是 Node.js 24、npm 和稳定版 Rust。

```sh
npm ci
npm run build
npm run desktop
```

提交前运行项目的完整检查。

```sh
npm test
node scripts/check-i18n.mjs
node scripts/third-party-notices.mjs --check
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo test --manifest-path src-tauri/Cargo.toml --locked
cargo clippy --manifest-path src-tauri/Cargo.toml --locked --all-targets -- -D warnings
```

## 文档

- [桌面使用指南](docs/guide.zh-CN.md)
- [Desktop guide in English](docs/guide.en.md)
- [开发、测试与打包](docs/desktop.md)
- [功能对照](docs/parity.md)
- [功能设计](docs/product-design.md)
- [更新日志](CHANGELOG.md)

## 安全边界

凭据与审计记录保存在本机加密保险库。TamioX 在发送凭据前校验主机指纹，MCP 工具默认需要明确批准，审计输出会脱敏。升级前请导出加密备份，生产环境请核对发布清单签名。

## 许可证

TamioX 新增代码采用 [MITNC-1.1](LICENSE)。来自 Tamio 的内容保留 [LICENSE-Tamio](LICENSE-Tamio) 中的原许可证。第三方依赖和资源见 [src/licenses](src/licenses)。
