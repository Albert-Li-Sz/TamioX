<div align="center">
  <img src="src-tauri/icons/128x128.png" width="112" alt="TamioX">
  <h1>TamioX</h1>
  <p>One cross-platform workspace for remote connections</p>
  <p>
    <a href="https://github.com/Albert-Li-Sz/TamioX/actions/workflows/desktop.yml"><img src="https://github.com/Albert-Li-Sz/TamioX/actions/workflows/desktop.yml/badge.svg" alt="Desktop build"></a>
    <a href="https://github.com/Albert-Li-Sz/TamioX/releases"><img src="https://img.shields.io/github/v/tag/Albert-Li-Sz/TamioX?sort=semver" alt="Latest tag"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MITNC--1.1-7cf7c5" alt="License"></a>
  </p>
  <p><a href="https://albert-li-sz.github.io/TamioX/">Website</a> · <a href="https://albert-li-sz.github.io/TamioX/download.html">Downloads</a> · <a href="https://albert-li-sz.github.io/TamioX/guide.html">User guide</a> · <a href="README.md">简体中文</a></p>
</div>

TamioX puts terminals, files, desktops, monitoring, port forwarding and MCP audit into one desktop workspace built with Tauri 2, Rust and React for macOS, Windows and Linux.

## Capabilities

- **Terminal** Connect over SSH, Telnet or serial. Drag two terminals into rows or columns. SSH and SFTP share one host profile, and SSH supports quick file transfers with lrzsz.
- **Files** SFTP, FTP, SMB, WebDAV and NFS. File sessions open only the file manager.
- **Desktop** VNC and RDP. Desktop sessions open only the desktop window.
- **Monitoring** SSH system information with CPU, memory and disk status on host cards.
- **Host profiles** Reuse one address while keeping each enabled protocol’s port, folder, credentials and protocol fields independent. Device presets are tags. The default protocol controls the card connection button.
- **MCP and audit** Codex and Google Antigravity skill setup, explicit authorization, redacted output, encrypted local storage and audit integrity checks.

## Direct downloads

These links point to the v0.9.2 release assets. The release also includes SHA-256 checksums and an independent Ed25519 signature.

| Platform | Package |
| --- | --- |
| Windows x64 | [MSI](https://github.com/Albert-Li-Sz/TamioX/releases/download/v0.9.2/TamioX_0.9.2_x64_en-US.msi) |
| macOS Apple Silicon | [DMG](https://github.com/Albert-Li-Sz/TamioX/releases/download/v0.9.2/TamioX_0.9.2_aarch64.dmg) |
| Linux x64 | [AppImage](https://github.com/Albert-Li-Sz/TamioX/releases/download/v0.9.2/TamioX_0.9.2_amd64.AppImage) · [DEB](https://github.com/Albert-Li-Sz/TamioX/releases/download/v0.9.2/TamioX_0.9.2_amd64.deb) |

## Development, testing and packaging

Requirements are Node.js 24, npm and stable Rust.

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

Desktop development and packaging are documented in [`docs/desktop.md`](docs/desktop.md). Run `python3 scripts/test-loopback.py` for the SSH/SFTP loopback check. GitHub Actions builds Windows MSI, macOS DMG, Linux AppImage and Linux DEB packages. It also archives the app from the DMG for in-app macOS updates.

## Security

Credentials and audit records live in a local encrypted vault. TamioX verifies host fingerprints before sending credentials, requires explicit MCP approval by default and records the protocol and authorization source. The updater verifies release signatures and file hashes before installation. There is no iCloud-specific sync entry. Cross-platform encrypted sync uses a folder chosen by the user.

## Changelog

See [`CHANGELOG.md`](CHANGELOG.md) and the [Pages release notes](https://github.com/Albert-Li-Sz/TamioX/releases).

## License

New TamioX code uses [MITNC-1.1](LICENSE). Original Tamio and third-party licenses are collected under [`src/licenses`](src/licenses), including [`Tamio-LICENSE.txt`](src/licenses/Tamio-LICENSE.txt) and [`third-party.txt`](src/licenses/third-party.txt).
