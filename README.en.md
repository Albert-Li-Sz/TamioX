<p align="center">
  <img src="src-tauri/icons/128x128.png" width="88" alt="">
</p>

<h1 align="center">TamioX</h1>

<p align="center">
  SSH terminals, SFTP and live server monitoring for macOS, Windows and Linux
</p>

<p align="center">
  <a href="README.md">简体中文</a> · English ·
  <a href="docs/desktop.md">Desktop guide</a> ·
  <a href="https://github.com/Albert-Li-Sz/TamioX/releases/latest">Download</a> ·
  <a href="LICENSE">MITNC-1.1</a>
</p>

TamioX puts your servers on one screen. Click a card to see which processes
are using CPU, double-click to open a shell, or choose **Files** to transfer
a directory over SFTP. The same Tauri 2, Rust and React application runs on
all three platforms.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/en-dark.png">
  <img src="docs/images/en-light.png" alt="Ten example servers on the TamioX dashboard, with CPU, memory, disk and network readings for the selected Ubuntu host">
</picture>

*Home with sample hosts and simulated readings.*

## Download and install

Choose your package under **Assets** on [GitHub Releases](https://github.com/Albert-Li-Sz/TamioX/releases/latest).
Check your download against the included `SHA256SUMS` file.

| Platform | Download | Installation |
| --- | --- | --- |
| Windows x64 | `.msi` | Open the installer and follow the prompts. |
| macOS 14+ (Apple Silicon) | `.dmg` | Open the disk image and drag TamioX to Applications. |
| Linux x64 | `.AppImage` | Run `chmod +x TamioX_*.AppImage` in the download folder, then open the file. |
| Debian / Ubuntu x64 | `.deb` | Run `sudo apt install ./TamioX_*.deb` in the download folder. |

**First launch on macOS.** Version 0.2.0 fixes the incomplete signature in
v0.1.0. If you saw a damaged-app warning on v0.1.0, download the new DMG
and replace the older copy in Applications. The app has an ad hoc signature
and has not been notarized by Apple. If macOS cannot verify the developer,
check the file and its source before using **Open Anyway** in **System
Settings → Privacy & Security**. See [Apple's guidance](https://support.apple.com/en-us/102445).
Stop if the new copy is reported as damaged.

## Build from source

| Platform | Build requirements in addition to Node.js 24 and stable Rust |
| --- | --- |
| macOS 14+ | Xcode Command Line Tools |
| Windows x64 | MSVC Rust toolchain, Visual Studio C++ Build Tools, Windows SDK, WebView2, Perl and NASM |
| Ubuntu 24.04 | [WebKitGTK and other build dependencies](docs/desktop.md#build-and-test), plus a running Secret Service for the vault |

```sh
git clone https://github.com/Albert-Li-Sz/TamioX.git
cd TamioX
npm ci
npm run desktop
```

For a first connection, choose **New** and paste an address such as
`ssh ops@example.org -p 2222`. Choose your authentication method, then
compare the server fingerprint with a trusted copy before accepting it.
For a local shell, press **Cmd+T** on macOS or **Ctrl+T** on Windows and Linux.

## Work with your servers

- **Connections and terminals.** Organize hosts by group and tag, import simple OpenSSH host blocks, and reuse saved identities. Run startup snippets or paste a saved command into an xterm.js session.
- **Live status.** Check CPU, memory, root disk usage, load and traffic on Linux and macOS hosts over SSH. Open the process list or inspect Docker containers from the same panel.
- **Files and tunnels.** Drag files or folders between local and remote panes. Queue, cancel or retry transfers. Create local and remote TCP forwards that listen on loopback.
- **Encrypted backups.** TamioX stores its encrypted SQLite vault locally. The system keyring holds the vault key. Use **Settings → Encrypted backups** to move records between computers.
- **MCP with approval.** Copy the stdio configuration from **Settings → MCP**. A separate window shows each request and its targets. Approve it once or decline it. Review recorded activity by server and task.

## Moving from Tamio

TamioX is an independent desktop port based on [Tamio 0.3.3](https://github.com/missuo/tamio/tree/v0.3.3).
It uses a separate vault. Version 0.2.0 adds direct import on the same Mac.

1. Save your changes in Tamio and switch to TamioX on the same Mac.
   Open **Settings → Import from Tamio**.
2. Choose **Tamio on this Mac → Preview**. Confirm any Keychain request
   only if you initiated the import.
3. Review the counts for servers, identities, snippets and port forwards.
   Click **Import** to add new records. Both the source and existing entries
   in TamioX stay unchanged.

Verify host fingerprints before connecting. Choose **Set up login** for
servers that need authentication. Proxy-dependent servers are skipped and
startup snippets remain disabled.

To move to Windows or Linux, import on the Mac first, then use **Settings →
Encrypted backups** to transfer records. All platforms also accept an existing
encrypted **Tamio sync file** with its sync passphrase. Ongoing iCloud and
WebDAV sync, jump hosts and automatic updates are still pending.

For package commands, tests, backup behavior and the six MCP tools, see the
[desktop guide](docs/desktop.md).

## Credits and license

TamioX builds on [Tamio](https://github.com/missuo/tamio),
[catussh](https://github.com/mizorewww/catussh) and
[Rayon](https://github.com/Lakr233/Rayon).

Original TamioX contributions are source-available under
[MIT + No Capture 1.1](LICENSE) ([official template](https://github.com/the-shop/mitnc)).
Upstream Tamio material retains its [MIT license](LICENSE-Tamio).
Third-party assets and libraries retain their respective licenses.
