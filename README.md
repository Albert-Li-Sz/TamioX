<p align="center">
  <img src="src-tauri/icons/128x128.png" width="88" alt="">
</p>

<h1 align="center">TamioX</h1>

<p align="center">适用于 macOS、Windows 和 Linux 的 SSH 终端、SFTP 文件管理与服务器监控客户端</p>

<p align="center">
  简体中文 · <a href="README.en.md">English</a> ·
  <a href="docs/desktop.md">桌面版指南</a> ·
  <a href="https://github.com/Albert-Li-Sz/TamioX/releases/latest">下载最新版</a> ·
  <a href="LICENSE">MITNC-1.1</a>
</p>

在概览页就能看到每台服务器的负载。单击卡片查看哪个进程占用了 CPU，双击打开 SSH 终端，选择「文件」即可通过 SFTP 传输目录。三个桌面平台共用一套 Tauri 2、Rust 和 React 代码。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/zh-dark.png">
  <img src="docs/images/zh-light.png" alt="TamioX 概览页列出十台示例服务器，右侧显示选中主机的处理器、内存、磁盘和网络用量">
</picture>

*截图中的主机和监控读数均为演示数据。*

## 下载与安装

在 [GitHub Releases](https://github.com/Albert-Li-Sz/TamioX/releases/latest) 的 **Assets** 中下载对应平台的安装包。可用同一页面的 `SHA256SUMS` 核对文件。

| 平台 | 下载格式 | 安装方式 |
| --- | --- | --- |
| Windows x64 | `.msi` | 双击安装包，按向导完成安装。 |
| macOS 14+（Apple Silicon） | `.dmg` | 打开磁盘映像，将 TamioX 拖入「应用程序」。 |
| Linux x64 | `.AppImage` | 在下载目录执行 `chmod +x TamioX_*.AppImage`，然后打开文件。 |
| Debian / Ubuntu x64 | `.deb` | 在下载目录执行 `sudo apt install ./TamioX_*.deb`。 |

**macOS 首次打开**　v0.2.0 修复了旧版应用签名未覆盖资源文件的问题。如果 v0.1.0 提示「已损坏」，请下载新 DMG，把 TamioX 拖到「应用程序」并替换旧副本。新版使用临时签名，未经 Apple 公证。若系统提示无法验证开发者，请先核对文件和来源，再按 [Apple 指引](https://support.apple.com/zh-cn/102445) 在「系统设置 → 隐私与安全性」中选择「仍要打开」。如果新版仍提示「已损坏」，请停止使用该副本。

## 从源码构建

三个平台都需要 Node.js 24 和稳定版 Rust。其余依赖如下。

| 平台 | 环境要求 |
| --- | --- |
| macOS 14 及以上 | Xcode 命令行工具 |
| Windows x64 | MSVC 版 Rust、Visual Studio C++ 构建工具、Windows SDK、WebView2、Perl 和 NASM |
| Ubuntu 24.04 | [WebKitGTK 等构建依赖](docs/desktop.md#build-and-test)，以及已启动的 Secret Service 密钥服务 |

```sh
git clone https://github.com/Albert-Li-Sz/TamioX.git
cd TamioX
npm ci
npm run desktop
```

首次连接时，点击「新建」，在地址栏粘贴 `ssh ops@example.org -p 2222` 这样的连接命令。选择认证方式，通过可信渠道核对服务器指纹后再确认连接。打开本地终端可在 macOS 上按 **Cmd+T**，在 Windows 和 Linux 上按 **Ctrl+T**。

## 功能

- **连接与终端**　按分组和标签管理主机，导入简单的 OpenSSH 主机配置，复用身份凭证。支持在连接时执行启动片段，也可以在 xterm.js 终端里粘贴已保存的命令。
- **实时监控**　通过 SSH 查看 Linux 和 macOS 主机的 CPU、内存、根分区、负载及网络流量。详情面板还提供进程和 Docker 容器列表。
- **文件与端口转发**　在本地和远程双栏间拖放文件或文件夹，支持排队、取消和重试。可创建本地与远程 TCP 转发，监听地址限定为回环地址。
- **加密备份**　加密数据保存在本地 SQLite 数据库中，密钥由系统凭据服务保管。通过「设置 → 加密备份」可以在不同电脑之间转移记录。
- **MCP 审批**　从「设置 → MCP」复制标准输入输出配置。每次请求都会在独立窗口中展示操作和目标主机，由你决定单次允许或拒绝。可按服务器和任务查看活动记录。

## 从 Tamio 迁移

TamioX 基于 [Tamio 0.3.3](https://github.com/missuo/tamio/tree/v0.3.3) 独立开发，使用单独的凭据库。从 **v0.2.0** 开始，可以在同一台 Mac 上直接导入原版 Tamio 的数据。

1. 在原版 Tamio 中保存更改，切换到同一台 Mac 上的 TamioX。打开 **设置 → 从 Tamio 导入**。
2. 选择 **本机 Tamio → 预览**。若 macOS 请求访问 Tamio 的钥匙串条目，确认操作由你发起后再授权。
3. 核对服务器、身份凭证、代码片段和端口转发规则的新增及跳过数量，点击 **导入**。原版数据和 TamioX 已有记录保持不变。

首次连接前请核对主机指纹。标有「设置登录方式」的服务器需先选择认证方式。依赖代理命令的服务器会跳过，导入的启动片段不会自动执行。

迁移到 Windows 或 Linux 时，可先在 Mac 上完成导入，再使用 **设置 → 加密备份** 导出并在目标电脑恢复。已有原版加密同步文件和同步口令时，三个平台均可选择 **Tamio 同步文件**。这是一项单次导入功能，当前尚未支持 iCloud 和 WebDAV 持续同步、跳板机及自动更新。

打包命令、测试方法、备份恢复规则和六个 MCP 工具的说明见[桌面版指南](docs/desktop.md)。

## 致谢与许可

感谢 [Tamio](https://github.com/missuo/tamio)、[catussh](https://github.com/mizorewww/catussh) 和 [Rayon](https://github.com/Lakr233/Rayon) 的贡献者。

TamioX 的原创部分采用源码可用许可证 [MIT + No Capture 1.1](LICENSE)，详见[许可证官方项目](https://github.com/the-shop/mitnc)。来自 Tamio 的内容保留[原 MIT 许可证](LICENSE-Tamio)，第三方资源和依赖沿用各自的许可证。
