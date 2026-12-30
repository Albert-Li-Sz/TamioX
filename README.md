<p align="center">
  <img src="src-tauri/icons/128x128.png" width="88" alt="TamioX">
</p>

<h1 align="center">TamioX</h1>

<p align="center">面向 macOS、Windows 和 Linux 的安全服务器工作台</p>

<p align="center">
  简体中文 · <a href="README.en.md">English</a> ·
  <a href="docs/guide.zh-CN.md">使用指南</a> ·
  <a href="docs/desktop.md">开发与打包</a> ·
  <a href="CHANGELOG.md">更新日志</a> ·
  <a href="LICENSE">MITNC-1.1</a>
</p>

TamioX 是基于 [Tamio 0.3.3](https://github.com/missuo/tamio/tree/v0.3.3) 的独立跨平台移植版。它使用 Tauri 2、Rust 和 React，共享一套代码构建桌面端。

## 能做什么

- SSH 终端、主机指纹校验、身份管理、片段和端口转发
- SSH 监控、进程与容器查看、SSH/SFTP 双栏文件传输
- Telnet 终端，以及 FTP、WebDAV 和 NFS 文件浏览与基础目录操作
- MCP 请求审批、一次 / 定时 / 永久授权和可撤销授权
- 加密 MCP 审计、完整脱敏输出、对话 ID 与标题、链完整性验证
- 从 Tamio 本机数据、SSH 配置或加密同步文件导入
- Windows MSI、macOS DMG、Linux AppImage 与 DEB

> SMB、VNC 和 RDP 的配置模型已纳入跨平台目录。当前发行构建会对尚未接入原生适配器的会话给出明确提示，不会伪装成可用连接。

## 下载

从 [GitHub Releases](https://github.com/Albert-Li-Sz/TamioX/releases/latest) 选择对应平台的安装包。发布清单带有 SHA-256 和独立 Ed25519 签名，可使用 `SHA256SUMS.sig` 验证。

| 平台 | 文件 | 安装 |
| --- | --- | --- |
| Windows | `.msi` | 运行安装向导 |
| macOS | `.dmg` | 拖入 Applications |
| Linux | `.AppImage` | `chmod +x` 后运行 |
| Debian / Ubuntu | `.deb` | `sudo apt install ./TamioX_*.deb` |

## 从源码构建

需要 Node.js 24、npm 和稳定版 Rust。

```sh
npm ci
npm run build
npm run desktop
```

提交前建议运行完整检查。

```sh
npm test
node scripts/check-i18n.mjs
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo test --manifest-path src-tauri/Cargo.toml --locked
cargo clippy --manifest-path src-tauri/Cargo.toml --locked --all-targets -- -D warnings
```

## 设计与性能

界面遵循 Tamio 的像素和信息密度，并参考 [awesome-design-md](https://github.com/VoltAgent/awesome-design-md) 的设计文档方法。页面动效采用 [GSAP](https://github.com/greensock/GSAP) 的可清理、低开销动画，遵守系统的减少动态效果设置。

## 安全

凭据和审计记录保存在本机加密保险库。MCP 工具默认需要批准，主机指纹在发送凭据前校验，审计输出会脱敏。请在升级前导出加密备份，生产环境先核对发布清单签名。

## 许可证

TamioX 新增代码采用 [MITNC-1.1](LICENSE)。来自 Tamio 的内容保留 [LICENSE-Tamio](LICENSE-Tamio) 中的原许可证。第三方依赖和资源见 [src/licenses](src/licenses)。
