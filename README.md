<p align="center">
  <img src="src-tauri/icons/128x128.png" width="88" alt="">
</p>

<h1 align="center">TamioX</h1>

<p align="center">适用于 macOS、Windows 和 Linux 的 SSH 终端、SFTP 文件管理与服务器监控客户端</p>

<p align="center">
  简体中文 · <a href="README.en.md">English</a> ·
  <a href="docs/guide.zh-CN.md">使用指南</a> ·
  <a href="docs/parity.md">功能对照</a> ·
  <a href="docs/desktop.md">开发与打包</a> ·
  <a href="CHANGELOG.md">更新日志</a> ·
  <a href="LICENSE">MITNC-1.1</a>
</p>

TamioX 是基于 [Tamio 0.3.3](https://github.com/missuo/tamio/tree/v0.3.3) 的独立桌面移植版。单击「概览」卡片查看进程和容器，双击打开 SSH 终端，切到「文件」即可通过 SFTP 传输目录。三个平台共用 Tauri 2、Rust 和 React 代码。

> **[下载 TamioX v0.5.0](https://github.com/Albert-Li-Sz/TamioX/releases/tag/v0.5.0)**　新增 MCP 审计页和更新签名验证。Windows 和 Linux 用户可选择安装时机。

**升级前请导出加密备份，并检查服务器启动片段。** 从 v0.4.0 及更早版本升级需手动安装一次。每次成功重连 SSH 都会再次执行已启用的片段，包括自动重连。只应运行一次的命令请先解除关联。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/zh-dark.png">
  <img src="docs/images/zh-light.png" alt="TamioX 概览页列出十台示例服务器，右侧显示选中主机的系统信息、负载和处理器趋势">
</picture>

*截图使用示例服务器和模拟读数，界面可能随版本变化。*

## 下载与安装

- **正式版**　从 [GitHub Releases](https://github.com/Albert-Li-Sz/TamioX/releases/latest) 的 **Assets** 下载安装包，可用同页的 `SHA256SUMS` 核对文件。项目使用 Ed25519 为这份清单签名，签名文件为 `SHA256SUMS.sig`。
- **未发布版**　在 [Desktop](https://github.com/Albert-Li-Sz/TamioX/actions/workflows/desktop.yml?query=branch%3Amain) 中打开 `main` 上对应提交的成功构建，在 **Artifacts** 下载。构建包可能沿用正式版版本号，请按提交区分。默认使用同一系统账户下的 TamioX 保险库，试用前请导出加密备份。

| 平台 | 格式 | 安装方式 |
| --- | --- | --- |
| Windows x64 | MSI | 双击安装包，按向导安装。 |
| macOS 14+（Apple Silicon） | DMG | 打开磁盘映像，将 TamioX 拖入「应用程序」。 |
| Linux x64 | AppImage | 在下载目录执行 `chmod +x TamioX_*.AppImage`，然后打开文件。 |
| Debian / Ubuntu x64 | DEB | 在下载目录执行 `sudo apt install ./TamioX_*.deb`。 |

**macOS 首次打开**　v0.2.0 修复了 v0.1.0 的签名不完整问题。若旧版提示「已损坏」，请从新 DMG 替换「应用程序」中的旧副本。v0.5.0 使用临时签名，未经 Apple 公证。若系统无法验证开发者，请先核对文件和来源，再按 [Apple 指引](https://support.apple.com/zh-cn/102445) 使用「系统设置 → 隐私与安全性 → 仍要打开」。如果新副本仍提示已损坏，请停止使用。

## 连接或迁移服务器

- **首次连接**　在「概览」点「新建」，粘贴 `ssh ops@example.org -p 2222`，选择登录方式，点「连接」。通过可信渠道核对完整主机指纹，匹配后再点「信任并连接」。主机密钥变更会阻止连接。打开本地终端可用 ⌘T，Windows 和 Linux 在终端外用 Ctrl+T。
- **从 Tamio 0.3.3 迁移**　在 Mac 上保存 Tamio 的更改，切到 TamioX，选「设置 → 通用 → 从 Tamio 或 SSH 配置导入 → 本机 Tamio → 预览」。仅在自己发起导入时允许读取钥匙串。按类别和记录选择需要的内容，核对新增、更新、删除和跳过项，选择有变化时重新预览。导入保留 Tamio 原数据，默认不更新现有记录或启用启动片段。请检查标有「设置登录方式」的服务器和代理命令。
- **换电脑**　从「设置 → 通用 → 加密备份」导出并在目标电脑恢复。原版 Tamio 用户可先在 Mac 上导入再转移。已有 Tamio 加密同步文件和口令时，三个平台都可选「Tamio 同步文件」进行一次性导入。

**仍在使用 v0.2.0 时**，导入和备份入口直接位于「设置」。该版会跳过依赖代理命令的 Tamio 服务器，文件页删除本地项目不会移入废纸篓。

## 桌面功能

| 场景 | 可用操作 |
| --- | --- |
| 服务器和身份 | 按分组、标签、SSH 横幅或代理命令查找服务器。在「服务器 → 导入 SSH 配置」核对别名、跳板和密钥，配置变更后需重新导入。可用密码、私钥、共享身份、SSH Agent 或 1Password，生成 Ed25519 密钥并拷贝公钥。自动登录、自定义套接字和代理命令需在本机批准。 |
| 终端和片段 | 按服务器切换终端、文件和监控。批量打开时优先复用现有终端。多选后，行尾 × 仅关闭该行对应的会话或整组。搜索或插入片段，批量执行前核对主机与命令，逐台查看退出码和输出。 |
| 终端设置 | 在 7 类终端设置中搜索、预览主题、编辑调色板和快捷键，控制多行粘贴及程序写入剪贴板的权限。终端使用 xterm.js，支持Kitty 直传图片与动画、SIXEL 和 iTerm 图片。字体与输入行为仍有别于 Ghostty。 |
| 双栏 SFTP | 两栏均可连接本地或远端，支持服务器间复制、目录跟随、冲突处理、传输进度、取消和重试。涉及远端的同名目录复制选「替换」会保留目标独有的文件，纯本地目录替换会移除原内容。拖出远端文件前先「准备拖出到本地」。本地删除移入废纸篓，远端删除无法撤销。 |
| 监控与托盘 | 通过 SSH 查看 Linux 和 macOS 主机的 CPU、内存、磁盘、负载与流量。确认后可终止进程或启停 Docker 容器。支持查看日志、进入容器终端、固定服务器到菜单栏或托盘。关闭实时状态后，已固定的服务器和独立监控页仍会采样。 |
| 端口转发 | 建立本地或远程 TCP 转发，监听回环地址。支持自动分配端口和重试。关闭终端不影响转发，删除服务器后保留停用的规则，重新指定服务器即可再次启动。 |
| 更新 | 在「设置 → 关于」检查 GitHub 正式版。新装发行构建默认每日检查，后台下载可选。v0.5.0 起，正式版会验证更新清单签名并核对安装包的 SHA-256。 |

### v0.5.0 新增功能

- **[选择更新安装时机](docs/guide.zh-CN.md#检查更新)**　带项目更新公钥的 Windows 和 Linux 构建可在验证签名后选择立即更新并重启、退出时安装或稍后提醒。自动执行默认关闭。更新前会等待传输和命令结束，断开会话或转发前会请你确认。macOS 继续手动安装 DMG。
- **[追溯 MCP 操作与授权](docs/guide.zh-CN.md#mcp-审计)**　按任务和服务器核对命令、授权依据及脱敏结果，筛选后导出。审计记录在本机加密保存，可单独选择加密备份。默认保留输出 90 天、操作与授权记录 365 天，容量上限为 1 GiB，均可调整。

### 备份与同步

TamioX 使用独立的本地加密 SQLite 保险库，密钥由系统凭据服务保管。加密备份可选设置、受信指纹与活动。恢复时默认按 ID 补缺，可逐项决定替换。原库打不开时，可将可信备份恢复到独立的新保险库。持续同步默认关闭，可选择服务器、身份凭证、代码片段、转发规则、已知主机、设置和智能体活动。启用后留意「待处理的更改」，在本机核对启动命令和另选的终端输入设置。

选择由云盘同步的文件夹，Mac 也可选 iCloud 云盘。每台设备首次使用时需输入同步口令。TamioX 使用自己的 `TamioX.sync` 文件，无法直接读取 Tamio 的私有 iCloud 键值存储，也不通过 iCloud 钥匙串分发口令。应用没有内置 WebDAV 客户端。同步会传播删除操作，请另留备份。

### MCP 审批与活动记录

在「设置 → MCP」复制 Claude Code 命令、Codex 配置或通用 stdio 配置，也可安装 [TamioX 技能](skills/tamiox/SKILL.md)。它列出了全部 23 个工具。从原版迁移时请手动替换客户端中的旧配置。读取也需授权。核对客户端、目标和完整操作后选择拒绝或允许一次，审批从排队起两分钟内有效。「允许 1 小时」与「始终允许」覆盖该客户端对所有服务器的操作，可在同页撤销。部分敏感操作仍需单次审批。

已保存的登录密码和私钥不会由工具返回。客户端能读取片段正文和命令输出，请勿写入敏感信息。为同一任务的步骤指定相同的 `task`，即可按服务器和任务查看活动。可勾选显示成功的只读任务。授权只在本机生效，停用 MCP 会清除临时授权。

<details>
<summary>查看 MCP 服务器状态和客户端授权列表（示例数据）</summary>

![MCP 设置页显示服务开关、运行状态和逐个撤销授权的按钮](docs/images/mcp-zh.png)

</details>

详见[中文使用指南](docs/guide.zh-CN.md)和[与 Tamio 0.3.3 的桌面功能对照](docs/parity.md)。

## 从源码构建

准备 Node.js 24、npm、稳定版 Rust 及对应平台工具。

| 平台 | 构建环境 |
| --- | --- |
| macOS 14+ | Xcode 命令行工具 |
| Windows x64 | MSVC 版 Rust、Visual Studio C++ 构建工具、Windows SDK、WebView2、Perl 和 NASM |
| Ubuntu 24.04 | WebKitGTK 等构建依赖、已启动的 Secret Service 密钥服务 |

```sh
git clone --branch main https://github.com/Albert-Li-Sz/TamioX.git
cd TamioX
npm ci
npm run desktop
```

平台依赖、测试方法与打包命令见[开发与打包指南](docs/desktop.md)。

## 致谢与许可

感谢 [Tamio](https://github.com/missuo/tamio)、[catussh](https://github.com/mizorewww/catussh) 和 [Rayon](https://github.com/Lakr233/Rayon) 的贡献者。TamioX 独立维护并单独发布版本。

TamioX 的原创部分采用源码可用许可证 [MIT + No Capture 1.1](LICENSE)，详见[许可证官方项目](https://github.com/the-shop/mitnc)。来自 Tamio 的内容保留[原 MIT 许可证](LICENSE-Tamio)。[第三方资源和依赖](src/licenses/)沿用各自许可证。
