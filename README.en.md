# TamioX

![TamioX](src-tauri/icons/128x128.png)

A cross-platform server workspace. Connect, observe and audit servers on macOS, Windows and Linux from one Tauri 2, Rust and React codebase.

[![Desktop](https://github.com/Albert-Li-Sz/TamioX/actions/workflows/desktop.yml/badge.svg)](https://github.com/Albert-Li-Sz/TamioX/actions/workflows/desktop.yml)
[![Latest tag](https://img.shields.io/github/v/tag/Albert-Li-Sz/TamioX?sort=semver)](https://github.com/Albert-Li-Sz/TamioX/tags)
[![License](https://img.shields.io/badge/license-MITNC--1.1-7cf7c5)](LICENSE)

**[Website](https://albert-li-sz.github.io/TamioX/)** · **[Downloads](https://github.com/Albert-Li-Sz/TamioX/releases)** · **[User guide](docs/guide.en.md)** · **[简体中文](README.md)**

## Why TamioX

TamioX brings terminals, files, monitoring, port forwarding and MCP audit into one desktop workspace. It is an independent cross-platform port based on [Tamio 0.3.3](https://github.com/missuo/tamio/tree/v0.3.3), preserving Tamio's information density and pixel scale while keeping one maintainable codebase.

## Capabilities

- **Connections** Per-host capabilities for SSH + SFTP, Telnet, VNC, RDP, FTP, SMB, WebDAV and NFS. SSH remains the Linux server default
- **Workspace** terminals, host metrics, process and container views, two-pane transfers, snippets and port forwarding
- **Automation** MCP tools, explicit approvals, once / timed / permanent grants and revocation
- **Audit** encrypted local records, conversation identity, redacted output, authorization traceability and chain verification
- **Migration** import from Tamio, OpenSSH configuration or encrypted sync files
- **Platforms** Windows MSI, macOS DMG, Linux AppImage and DEB

The server editor lets you change enabled connection methods at any time. The default method controls which route opens from terminal or Files actions, while the capability list stays with the host for future workspace adapters. Current release builds report adapter status for SMB, VNC and RDP instead of pretending to connect.

## Install

Choose a package from [GitHub Releases](https://github.com/Albert-Li-Sz/TamioX/releases). Official release manifests include SHA-256 checksums and an independent Ed25519 signature.

| Platform | Package | Install |
| --- | --- | --- |
| Windows | `.msi` | Run the installer |
| macOS | `.dmg` | Drag TamioX to Applications |
| Linux | `.AppImage` | `chmod +x TamioX_*.AppImage && ./TamioX_*.AppImage` |
| Debian / Ubuntu | `.deb` | `sudo apt install ./TamioX_*.deb` |

## Develop

Requirements are Node.js 24, npm and stable Rust.

```sh
npm ci
npm run build
npm run desktop
```

Run the complete verification suite before submitting a change.

```sh
npm test
node scripts/check-i18n.mjs
node scripts/third-party-notices.mjs --check
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo test --manifest-path src-tauri/Cargo.toml --locked
cargo clippy --manifest-path src-tauri/Cargo.toml --locked --all-targets -- -D warnings
```

## Documentation

- [User guide](docs/guide.en.md)
- [使用指南](docs/guide.zh-CN.md)
- [Desktop development and packaging](docs/desktop.md)
- [Feature parity](docs/parity.md)
- [Product design](docs/product-design.md)
- [Changelog](CHANGELOG.md)

## Security boundary

Credentials and audit records live in a local encrypted vault. TamioX verifies host fingerprints before sending credentials, requires explicit approval for MCP tools by default, and redacts audit output. Export an encrypted backup before upgrading and verify release manifests in production.

## License

New TamioX code is released under [MITNC-1.1](LICENSE). Tamio material keeps its original license in [LICENSE-Tamio](LICENSE-Tamio). Third-party notices and resources are listed in [src/licenses](src/licenses).
