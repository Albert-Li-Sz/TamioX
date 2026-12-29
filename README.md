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

**macOS 首次打开**　应用使用临时签名，未经 Apple 公证。若系统提示无法验证开发者，请先核对下载文件并确认来源可信，再按 [Apple 指引](https://support.apple.com/zh-cn/102445) 在「系统设置 → 隐私与安全性」中选择「仍要打开」。如果提示「已损坏」，请停止使用该副本，重新下载并校验。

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

TamioX 基于 [Tamio 0.3.3](https://github.com/missuo/tamio/tree/v0.3.3) 独立开发，使用单独的凭据库。配置完成前，请保留原客户端及数据。当前版本尚未支持自动迁移 Swift 版数据、iCloud 和 WebDAV 同步、跳板机及自动更新。

打包命令、测试方法、备份恢复规则和六个 MCP 工具的说明见[桌面版指南](docs/desktop.md)。

## 致谢与许可

感谢 [Tamio](https://github.com/missuo/tamio)、[catussh](https://github.com/mizorewww/catussh) 和 [Rayon](https://github.com/Lakr233/Rayon) 的贡献者。

TamioX 的原创部分采用源码可用许可证 [MIT + No Capture 1.1](LICENSE)，详见[许可证官方项目](https://github.com/the-shop/mitnc)。来自 Tamio 的内容保留[原 MIT 许可证](LICENSE-Tamio)，第三方资源和依赖沿用各自的许可证。
