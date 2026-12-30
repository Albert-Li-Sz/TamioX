<p align="center">
  <img src="src-tauri/icons/128x128.png" width="88" alt="TamioX">
</p>

<h1 align="center">TamioX</h1>

<p align="center">A secure server workspace for macOS, Windows and Linux</p>

<p align="center">
  <a href="README.md">简体中文</a> · English ·
  <a href="docs/guide.en.md">User guide</a> ·
  <a href="docs/desktop.md">Build and package</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="LICENSE">MITNC-1.1</a>
</p>

TamioX is an independent cross-platform port based on [Tamio 0.3.3](https://github.com/missuo/tamio/tree/v0.3.3). The desktop client shares one Tauri 2, Rust and React codebase.

## Features

- SSH terminals, host-key verification, identities, snippets and port forwarding
- SSH monitoring, process and container views, and SSH/SFTP two-pane transfers
- Telnet sessions, plus FTP, WebDAV and NFS browsing with basic directory operations
- MCP approval with once, timed and permanent grants that can be revoked
- Encrypted MCP audit with redacted output, conversation identity and chain verification
- Import from Tamio, OpenSSH configuration and encrypted sync files
- Windows MSI, macOS DMG, Linux AppImage and DEB packages

> SMB, VNC and RDP are present in the cross-platform catalog. Current release builds show an explicit unavailable message for sessions whose native adapter is not shipped yet.

## Download

Choose a package from [GitHub Releases](https://github.com/Albert-Li-Sz/TamioX/releases/latest). Release manifests include SHA-256 checksums and an independent Ed25519 signature in `SHA256SUMS.sig`.

| Platform | Package | Install |
| --- | --- | --- |
| Windows | `.msi` | Run the installer |
| macOS | `.dmg` | Drag TamioX to Applications |
| Linux | `.AppImage` | Make it executable and run it |
| Debian / Ubuntu | `.deb` | `sudo apt install ./TamioX_*.deb` |

## Build from source

You need Node.js 24, npm and stable Rust.

```sh
npm ci
npm run build
npm run desktop
```

Run the full verification suite before submitting a change.

```sh
npm test
node scripts/check-i18n.mjs
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo test --manifest-path src-tauri/Cargo.toml --locked
cargo clippy --manifest-path src-tauri/Cargo.toml --locked --all-targets -- -D warnings
```

## Design and performance

The interface keeps Tamio's pixel scale and information density. Design notes follow the approach in [awesome-design-md](https://github.com/VoltAgent/awesome-design-md). Motion uses [GSAP](https://github.com/greensock/GSAP) with scoped cleanup and respects reduced-motion preferences.

## Security

Credentials and audit records live in a local encrypted vault. MCP tools require approval by default, host fingerprints are checked before credentials are sent, and audit output is redacted. Export an encrypted backup before upgrading and verify release signatures in production.

## License

New TamioX code is released under [MITNC-1.1](LICENSE). Tamio material keeps its original license in [LICENSE-Tamio](LICENSE-Tamio). Third-party notices are in [src/licenses](src/licenses).
