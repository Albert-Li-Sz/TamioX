# Developing TamioX

The `main` branch targets macOS, Windows and Linux. The desktop interface uses
React and TypeScript in Tauri 2. Rust owns SSH, local PTYs, file operations,
the encrypted vault and MCP. This guide covers the work since v0.2.0.
See the [user guide](guide.zh-CN.md) and [Tamio 0.3.3 comparison](parity.md)
for the feature inventory and differences from the original Mac client.

## Prerequisites

Use Node.js 24, npm and the current stable Rust toolchain.

- **macOS 14 or later** needs the Xcode Command Line Tools. The packaged
  Mac target is Apple Silicon. The small native menu bar view builds with
  Clang as part of the Rust build.
- **Windows x64** uses the MSVC Rust toolchain, Visual Studio C++ Build Tools,
  Windows SDK, WebView2, Perl and NASM on PATH. Enable the Windows VBScript
  feature for WiX-based MSI builds. Install the system OpenSSH Client to
  resolve trusted local configurations or use generated SSH jump commands.
- **Ubuntu 24.04** needs a desktop session and a working D-Bus Secret Service
  such as GNOME Keyring. Tray menus require an AppIndicator-compatible desktop.

```sh
sudo apt-get install build-essential pkg-config perl libssl-dev libxdo-dev \
  libwebkit2gtk-4.1-dev libayatana-appindicator3-dev libdbus-1-dev librsvg2-dev patchelf libfuse2t64
```

## Build and test

Run these commands from the repository root.

```sh
npm ci
npm test
npm run build
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo test --manifest-path src-tauri/Cargo.toml --locked
cargo clippy --manifest-path src-tauri/Cargo.toml --locked --all-targets -- -D warnings
```

`npm run dev` starts a browser preview without a native vault, SSH or MCP.
`npm run desktop` starts the full development app. The default dev and release
builds share `com.albertli.tamiox`. For manual tests use a separate test account
or build an isolated copy with a unique application ID, a separate credential
store and synthetic data. Never automate or quit a user's installed client.
Isolate the home directory and filesystem fixtures as well when testing imports.

The frontend tests include translated labels, theme data, keyboard bindings,
selection, queues and update state. For an explicit translation report run
`node scripts/check-i18n.mjs`. When changing direct dependencies, regenerate
the bundled notices with `node scripts/third-party-notices.mjs` and inspect
the diff. Run `node scripts/third-party-notices.mjs --check` to compare.
The notice generator needs the corresponding npm and Cargo package sources.

### SSH integration tests

On macOS or Linux, use a normal user account with Python 3, OpenSSH server,
`ssh-keygen` and the SFTP server installed.

```sh
python3 scripts/test-loopback.py
```

The script builds the Rust test binary and runs the named shell, batch and
file tests with disposable keys and SSH servers bound to `127.0.0.1`.
It also exercises PTY input, MCP execution, port forwarding in both directions,
cancellation and SFTP. No changes to an installed SSH service are required.
The file tests use a separate server and temporary directory. The script
omits the remote test even if remote environment variables are present.

The read-only remote test needs an already trusted host and a running SSH
agent. Set `TAMIO_REMOTE_ADDR`, `TAMIO_REMOTE_PORT`, `TAMIO_REMOTE_USER` and
`TAMIO_REMOTE_PIN` to the address, port, username and independently verified
`SHA256:…` fingerprint. Do not put credentials in the repository or test logs.

```sh
cargo test --manifest-path src-tauri/Cargo.toml --locked verified_remote -- --ignored
```

It checks SSH authentication, a PTY, basic and detailed metrics, process
listing and SFTP reads. It does not exercise process termination, Docker state
changes or file writes on that server.

## Native packages

Run `npm run package` on the target OS to build unsigned local packages.
For a local macOS app bundle without a disk image use the following command.

```sh
CI=true npm run tauri -- build --bundles app --no-sign
```

Tauri reads the platform configuration in `src-tauri` and writes packages to
`src-tauri/target/release/bundle/`.

| Build host | Configuration | Output |
| --- | --- | --- |
| Windows | `tauri.windows.conf.json` | `msi/*.msi` |
| macOS | `tauri.macos.conf.json` | `dmg/*.dmg` |
| Linux | `tauri.linux.conf.json` | `appimage/*.AppImage` and `deb/*.deb` |

The [Desktop workflow](../.github/workflows/desktop.yml) tests all three
targets. It opens the MSI database, inspects the DEB and extracts the AppImage.
Each packaged executable starts with a clean vault on an ephemeral runner.
Two stdio clients check initialization, the list of 23 tools, the hosts resource
and ping over the platform's transport. These checks use no saved servers.
Linux uses Xvfb, a private D-Bus session and a temporary keyring.
On macOS only CI applies an ad hoc signature to the assembled app, mounts the
DMG read-only and checks the signature, app ID and version. Distribution with
Developer ID signing and Apple notarization still requires separate credentials.
CI artifacts may share a version with an earlier release. Identify test builds
by commit and download stable builds from GitHub Releases.

## Runtime boundaries

- **Storage.** The Tauri app data directory contains `vault.sqlite3`. A random
  key for AES-256-GCM is held by macOS Keychain, Windows Credential Manager or
  Linux Secret Service. Keep the database and system key together. The catalog
  sent to the UI excludes saved credentials. Export an encrypted backup before using
  another build or machine. Restore adds missing records by ID and checks
  references to shared credentials, startup snippets and servers.
- **Migration.** On macOS, explicit preview can read the original Tamio release
  preferences and the matching Keychain item. Legacy CBC groups need separate
  consent. All platforms accept an existing encrypted Tamio `sync.v1` file with
  its passphrase. TamioX does not fetch the original app's private iCloud values.
  Review duplicates, skipped entries and disabled login options. A preview
  expires after five minutes and must match the current vault at commit.
- **Sync.** Optional encrypted sync uses `TamioX.sync` in iCloud Drive or a
  user-selected shared directory. Enter the passphrase on each device. Review
  all seven categories before enabling sync. Deletions propagate. Cloud transfer
  and offline file conflicts depend on the selected storage provider. Agent
  grants, tray pins and local command permissions stay on the device.
- **SSH.** Verify the host fingerprint before login. A changed key blocks
  the connection. The OpenSSH importer scans statically by default. Explicit
  native resolution on trusted local files runs the system SSH client on a
  reviewed snapshot. Its `Match exec` directives can run commands as the local
  user. Pasted text remains static. Local proxy commands and custom agent
  access need separate authorization.
- **Monitoring.** Home and the tray share a connection per verified server.
  Turning off live status stops ordinary background polling. Unpin servers and
  close dedicated monitors to stop those streams too. With live status off,
  MCP can only reuse a dedicated monitor the user left open.
- **Files.** File views and queued jobs check login targets, authenticated
  accounts, session identifiers and host keys. Local deletion uses the system
  trash. Remote deletion is permanent. Downloading a remote item for an
  external drag creates a temporary local copy.
- **MCP.** Configure the executable and `--mcp` through Settings → MCP.
  Client processes communicate over stdio with a shared desktop host via
  a local Unix socket or Windows named pipe. Requests expire after two
  minutes. The [skill](../skills/tamiox/SKILL.md) describes all 23 tools.
  Use the same `task` for related actions. Review sources and target commands
  before approving. A remembered grant covers all servers for that client.
  Saved login secrets are excluded from responses. Terminal output and
  snippets can still contain sensitive user data.
- **Updates.** Release builds can check GitHub daily and download an installer
  on request. Downloads are checked against the published SHA-256 digest.
  Installation requires user action. Linux users choose DEB or AppImage.
