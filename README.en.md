<p align="center">
  <img src="src-tauri/icons/128x128.png" width="88" alt="">
</p>

<h1 align="center">TamioX</h1>

<p align="center">SSH terminals, SFTP and live server monitoring for macOS, Windows and Linux</p>

<p align="center">
  <a href="README.md">简体中文</a> · English ·
  <a href="docs/guide.zh-CN.md">User guide (中文)</a> ·
  <a href="docs/parity.md">Feature comparison</a> ·
  <a href="docs/desktop.md">Build and test</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="LICENSE">MITNC-1.1</a>
</p>

TamioX is an independent desktop port of [Tamio 0.3.3](https://github.com/missuo/tamio/tree/v0.3.3). Click a Home card to inspect processes and containers, double-click to open an SSH terminal, or choose **Files** to transfer a directory over SFTP. All three platforms share the same Tauri 2, Rust and React code.

> **This README covers the unreleased `main` branch.** The [v0.2.0 release](https://github.com/Albert-Li-Sz/TamioX/releases/tag/v0.2.0) has six MCP tools and predates continuous encrypted sync, jump host support and in-app updates. To try the new features and all 23 tools, choose a [Desktop build from main](https://github.com/Albert-Li-Sz/TamioX/actions/workflows/desktop.yml?query=branch%3Amain) or [build from source](#build-from-source).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/en-dark.png">
  <img src="docs/images/en-light.png" alt="Ten example servers on the TamioX dashboard, with system information, load and a CPU usage chart for the selected host">
</picture>

*Home with sample hosts and simulated readings. The layout may vary by version.*

## Download and install

- **Release builds** are under **Assets** on [GitHub Releases](https://github.com/Albert-Li-Sz/TamioX/releases/latest). Check your download against the accompanying `SHA256SUMS` file.
- **Unreleased builds** are under **Artifacts** in successful [Desktop workflow runs on main](https://github.com/Albert-Li-Sz/TamioX/actions/workflows/desktop.yml?query=branch%3Amain). Choose a run by commit, as the package may still carry the release version number. Export an encrypted backup before trying a build. By default it uses the same TamioX vault under your OS account.

| Platform | Format | Installation |
| --- | --- | --- |
| Windows x64 | MSI | Open the installer and follow the prompts. |
| macOS 14+ (Apple Silicon) | DMG | Open the disk image and drag TamioX to Applications. |
| Linux x64 | AppImage | Run `chmod +x TamioX_*.AppImage` in the download folder, then open the file. |
| Debian / Ubuntu x64 | DEB | Run `sudo apt install ./TamioX_*.deb` in the download folder. |

**First launch on macOS.** Version 0.2.0 fixes the incomplete signature in v0.1.0. If v0.1.0 was reported as damaged, replace the old copy in Applications with one from the new DMG. The app has an ad hoc signature and has not been notarized by Apple. If macOS cannot verify the developer, check the file and its source before using **Open Anyway** in **System Settings → Privacy & Security**. See [Apple’s guidance](https://support.apple.com/en-us/102445). Stop if macOS reports the new copy as damaged.

## Connect or migrate

- **First connection.** Choose **New** on Home, paste `ssh ops@example.org -p 2222`, select a sign-in method and click **Connect**. Compare the full fingerprint with a trusted copy before choosing **Trust and connect**. A changed key blocks the connection. To open a local shell, press **Cmd+T** on macOS or **Ctrl+T** outside the terminal on Windows and Linux.
- **Moving from Tamio 0.3.3.** Save changes in Tamio and switch to TamioX on the same Mac. Open **Settings → General → Import from Tamio → Tamio on this Mac → Preview**. Allow Keychain access only if you initiated the import. Review additions and skipped records, then click **Import**. The source and existing TamioX records stay unchanged. Imported snippets never run automatically. Review proxy commands and servers marked **Set up login**.
- **Moving between computers.** Export and restore through **Settings → General → Encrypted backups**. You can import from Tamio on a Mac first, then transfer a TamioX backup to Windows or Linux. All platforms also accept an existing encrypted **Tamio sync file** and its passphrase for a one-time import.

**If you still use v0.2.0**, import and backup controls are directly under **Settings**. That version skips Tamio servers that need proxy commands and permanently deletes local items from the Files view.

## Desktop features on main

| Area | What you can do |
| --- | --- |
| Servers and identities | Find hosts by group or tag, see last use, hide names or addresses, and preview OpenSSH imports. Use passwords, private keys, shared identities, an SSH agent or 1Password. Generate an Ed25519 key and copy its public key. Approve automatic login, custom agent sockets and proxy commands on each device. |
| Sessions and snippets | Switch between terminals, files and monitoring by server. Open multiple terminals, duplicate a session, or close a group. SSH can retry after network interruptions. Search and insert snippets, review a batch run, then check output and exit codes by server. |
| Terminal settings | Search seven categories, preview themes, edit colors and shortcuts, and control multiline paste and clipboard writes. TamioX uses xterm.js, so some text rendering and keyboard behavior differ from Tamio’s Ghostty terminal. |
| Dual-pane SFTP | Point either pane at a local or remote folder. Copy between servers, follow the terminal directory, handle conflicts, and track, cancel or retry transfers. Choose **Prepare for drag out** before dragging a remote file to the desktop. Local deletions go to the Trash. Remote deletions are permanent. |
| Monitoring and tray | Read CPU, memory, disk, load and network usage on Linux and macOS hosts over SSH. Confirm process termination or Docker actions, follow logs, open a container shell, or pin a server to the menu bar or system tray. Pinned servers and open monitors keep sampling when you turn off live status. |
| Port forwarding | Start local or remote TCP forwards on loopback. Request a free port, reconnect after network loss or stop all forwards. Tunnels can stay open after you close a terminal. |
| Updates | Check GitHub releases under **Settings → About**. Opt into daily checks and background downloads. You install the package after SHA-256 verification. TamioX does not use Tamio’s Sparkle installer for macOS. |

### Backups and sync

TamioX stores its encrypted SQLite vault locally. The system credential service holds the key. Encrypted backups restore missing records by ID. Continuous sync is off by default. Choose any of seven categories covering servers, identities, snippets, port forwards, known hosts, settings and agent activity.

Choose a folder your cloud provider syncs, including iCloud Drive on macOS. Enter the passphrase on each device the first time. TamioX uses its own `TamioX.sync` file. It cannot read Tamio’s private iCloud key-value store or distribute the passphrase through iCloud Keychain. There is no built-in WebDAV client. Deletions sync across devices, so keep a separate backup.

### MCP approvals and activity

Copy the Claude Code command, Codex configuration or generic stdio settings from **Settings → MCP**. The optional [TamioX skill](skills/tamiox/SKILL.md) lists all 23 tools. Check the client, targets and full action before declining or allowing once. **Allow for 1 Hour** and **Always Allow** cover all servers for that client. Revoke access on the same settings page. Some sensitive actions always require a separate approval.

Tools keep saved passwords and private keys out of responses. Clients can read snippet code and command output, so keep secrets out of both. Reuse a `task` name across related steps to review activity by server and task. Permissions stay on the device that granted them.

<details>
<summary>View the MCP server status and client permissions with sample data</summary>

![MCP settings showing the server switch, status and a revoke button for each approved client](docs/images/mcp-en.png)

</details>

See the [Chinese user guide](docs/guide.zh-CN.md) and the [desktop comparison with Tamio 0.3.3](docs/parity.md).

## Build from source

Install Node.js 24, npm, stable Rust and the tools for your platform.

| Platform | Build requirements |
| --- | --- |
| macOS 14+ | Xcode Command Line Tools |
| Windows x64 | MSVC Rust toolchain, Visual Studio C++ Build Tools, Windows SDK, WebView2, Perl and NASM |
| Ubuntu 24.04 | WebKitGTK and other build dependencies, plus a running Secret Service for the vault |

```sh
git clone --branch main https://github.com/Albert-Li-Sz/TamioX.git
cd TamioX
npm ci
npm run desktop
```

See the [desktop guide](docs/desktop.md) for prerequisites, tests and packaging.

## Credits and license

Thanks to the contributors to [Tamio](https://github.com/missuo/tamio), [catussh](https://github.com/mizorewww/catussh) and [Rayon](https://github.com/Lakr233/Rayon). TamioX is maintained and versioned independently.

Original TamioX contributions are source-available under [MIT + No Capture 1.1](LICENSE) ([official template](https://github.com/the-shop/mitnc)). Upstream Tamio material retains its [MIT license](LICENSE-Tamio). [Third-party assets and libraries](src/licenses/) retain their respective licenses.
