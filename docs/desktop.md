# Developing TamioX

The `main` branch targets macOS, Windows and Linux. The desktop interface uses
React and TypeScript in Tauri 2. Rust owns SSH, local PTYs, file operations,
the encrypted vault and MCP. This guide tracks the development branch.
For released builds, see the [v0.9.2 guide](https://github.com/Albert-Li-Sz/TamioX/blob/v0.9.2/docs/desktop.md).
See the [user guide](guide.zh-CN.md) and [Tamio 0.3.3 comparison](parity.md)
for the feature inventory and differences from the original Mac client.

## Prerequisites

Use Node.js 24, npm and the current stable Rust toolchain.

- **macOS 14 or later** needs the Xcode Command Line Tools. The packaged
  Mac target is Apple Silicon. The small native menu bar view builds with
  Clang as part of the Rust build. Xcode 26 or later can compile the layered
  icon with actool. Older toolchains use the bundled ICNS icon.
- **Windows x64** uses the MSVC Rust toolchain, Visual Studio C++ Build Tools,
  Windows SDK, WebView2, Perl and NASM on PATH. Enable the Windows VBScript
  feature for WiX-based MSI builds. Install the system OpenSSH Client to
  resolve trusted local configurations or use generated SSH jump commands.
- **Ubuntu 24.04** needs a desktop session and a working D-Bus Secret Service
  such as GNOME Keyring. Tray menus require an AppIndicator-compatible desktop.

```sh
sudo apt-get install build-essential pkg-config perl libssl-dev libxdo-dev \
  libwebkit2gtk-4.1-dev libayatana-appindicator3-dev libdbus-1-dev librsvg2-dev \
  libudev-dev patchelf libfuse2t64
```

## Build and test

Run these commands from the repository root.

```sh
npm ci
npm test
node scripts/check-i18n.mjs
cargo fetch --locked --manifest-path src-tauri/Cargo.toml
node scripts/third-party-notices.mjs --check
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

The Desktop workflow runs the shared checks and SSH loopback fixtures on
Linux. Clippy also runs on Windows to cover platform-specific code. New
pushes supersede earlier builds on the same branch. Manual builds run
separately, and signed distribution jobs skip the Rust build cache.

For the scheduled dependency checks, run these commands from the repository root.

```sh
npm audit --audit-level=high
cargo install cargo-audit --version 0.23.0 --locked
node scripts/audit-cargo.mjs
```

The Rust check shows every advisory and compares the lockfile with Cargo's
dependency tree for all targets and features, including build and test
dependencies. Vulnerabilities in that tree fail the check. Optional packages
present only in the lockfile remain visible. To check every locked package
regardless of its use, run `cargo audit --file src-tauri/Cargo.lock`.

On macOS run `sh tests/nativeTray.sh` for offscreen AppKit checks. The
test does not exercise Dock activation, focus changes between apps or a real
menu bar session.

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

With lrzsz installed and both commands on PATH, run
`TAMIO_TEST_ZMODEM=1 python3 scripts/test-loopback.py` to send a binary file
through an interactive SSH terminal, receive it back, compare every byte and
verify that the shell accepts input immediately after the transfer.

Use `TAMIO_TEST_SLOW_STATS=1 python3 scripts/test-loopback.py` to also run
the real 30-second container statistics deadline over SSH. A silent fixture
stands in for Docker. The test checks that the container list survives, the
original SSH timeout returns and the next sample on that connection succeeds.

The read-only remote test needs an already trusted host and a running SSH
agent. Set `TAMIO_REMOTE_ADDR`, `TAMIO_REMOTE_PORT`, `TAMIO_REMOTE_USER` and
`TAMIO_REMOTE_PIN` to the address, port, username and independently verified
`SHA256:…` fingerprint. Do not put credentials in the repository or test logs.

```sh
cargo test --manifest-path src-tauri/Cargo.toml --locked verified_remote -- --ignored
```

It checks SSH authentication, a PTY, basic and detailed metrics, process
listing and SFTP reads. Both the loopback and remote tests also run read-only
`printf` commands to check MCP authorization and audit records. The remote
test avoids process termination, Docker state changes and remote file writes.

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
| macOS | `tauri.macos.conf.json` | `dmg/*.dmg` and, in CI, `macos/*.tar.gz` for in-app updates |
| Linux | `tauri.linux.conf.json` | `appimage/*.AppImage` and `deb/*.deb` |

The [Desktop workflow](../.github/workflows/desktop.yml) tests all three
targets. It opens the MSI database, inspects the DEB and extracts the AppImage.
Each packaged executable starts with a clean vault on an ephemeral runner.
Two stdio clients check initialization, the list of 24 tools, the hosts resource
and ping over the platform's transport. These checks use no saved servers.
Linux uses Xvfb, a private D-Bus session and a temporary keyring.
Ordinary Mac CI applies an ad hoc signature, mounts the DMG read-only and
checks the signature, app ID and version. CI archives the verified app on
that image, then extracts it using the updater and runs the same identity and
signature checks. Keep all distribution signing in CI.

For a local macOS Launch Services check, run
`cargo test --manifest-path src-tauri/Cargo.toml --locked launch_services_passes -- --ignored`.
It launches only a disposable background probe with its own app ID and checks
that the updater accepts a startup confirmation for the expected version only.
To check a signed archive without launching it, set `TAMIOX_TEST_ARCHIVE` to its
absolute path and run
`cargo test --manifest-path src-tauri/Cargo.toml --locked check_ci_update_archive -- --ignored`.
Use an archive matching the current project version.

On disposable GitHub-hosted runners, [the upgrade test](../scripts/test-upgrade.py)
compares the new packages with an older release whose checksum list is pinned
in the script. It installs successive MSI and DEB packages and checks atomic
replacement and reversal for AppImage and macOS. For a Mac build without a
pinned Apple team, it also runs the updater against disposable copies and
simulates successful and failed first launches after installation on quit.
The historical Mac baseline uses an ad hoc signature.

### Sign a distribution

The project signs two manifests covering all four installers and the macOS
app archive. Apple Developer ID signing and notarization are optional and
independent of these signatures. A Mac build that pins an Apple team requires
the same team and a successful system assessment for the replacement app.

1. Configure `TAMIOX_UPDATE_PUBLIC_KEY` as a GitHub Actions variable containing
   the Base64 encoding of the Ed25519 public key in DER SPKI format. Store the
   corresponding PEM private key in the `TAMIOX_UPDATE_PRIVATE_KEY` Actions
   secret. Keep this key pair stable across releases. Installed clients use
   their embedded public key to verify the next release.
2. Run **Desktop** manually on the `vX.Y.Z` tag matching the project version.
   Enable `distribution`. This pins the public key in each build. CI creates
   `latest.json` with the app ID, version, filenames, lengths and SHA-256 hashes.
   It signs the exact bytes of each manifest and verifies both signatures.
   The default Mac build uses an ad hoc signature. System security prompts
   can still appear on first launch and after an update.
3. For an Apple-notarized build, also enable `apple_notarization` on that run.
   Set the `TAMIOX_APPLE_TEAM_ID` variable and the `DEVELOPER_ID_P12`,
   `DEVELOPER_ID_P12_PASSWORD`, `NOTARY_APPLE_ID` and `NOTARY_PASSWORD` secrets
   beforehand. A failed signing or notarization step stops distribution.
4. Attach the four installers, `TamioX_X.Y.Z_aarch64.tar.gz`, `latest.json`,
   `latest.json.sig`, `SHA256SUMS` and `SHA256SUMS.sig` from the final verified
   artifact to the draft release. Keep the last two files for older clients.
   Publish after all nine assets finish uploading. The workflow itself only
   uploads artifacts. For a preview, mark the GitHub release as a prerelease
   and keep the numeric tag for Windows Installer compatibility. Promote the
   same artifacts to stable or assign a higher version to any rebuild.

CI artifacts may share a version with an earlier release. Identify test builds
by commit and download stable builds from GitHub Releases.

## Runtime boundaries

- **Storage.** The Tauri app data directory contains `vault.sqlite3`. A random
  key for AES-256-GCM is held by macOS Keychain, Windows Credential Manager or
  Linux Secret Service. Keep the database and system key together. The catalog
  sent to the UI excludes saved credentials. Export an encrypted backup before using
  another build or machine. Restore adds missing records by default. Review conflicting
  records and separately opt in to host trust, activity and startup commands.
  When the vault cannot open, temporary mode keeps data in memory until exit.
  Recovery into a separate vault preserves the old database and key.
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
  access need separate authorization. Reopen the import dialog to compare
  previously imported routes. A successful reconnect runs the host startup
  snippet again.
- **Monitoring.** Home and the tray share a connection per verified server.
  Turning off live status stops ordinary background polling. Unpin servers and
  close dedicated monitors to stop those streams too. With live status off,
  MCP can only reuse a dedicated monitor the user left open.
- **Files.** File views and queued jobs check login targets, authenticated
  accounts, session identifiers and host keys. Local deletion uses the system
  trash. Remote deletion is permanent. Downloading a remote item for an
  external drag creates a temporary local copy. Closing a Files tab leaves
  the shared queue running. An ordinary quit stops pending jobs and waits for
  cleanup. A scheduled update waits for work to finish unless the user
  explicitly confirms an interruption.
- **MCP.** Configure the executable and `--mcp` through Settings → MCP.
  Client processes communicate over stdio with a shared desktop host via
  a local Unix socket or Windows named pipe. Requests expire after two
  minutes. Each connection supports cancellation and up to eight pending
  requests. The [skill](../skills/tamiox/SKILL.md) describes all 24 tools.
  Use the same `task` for related actions. Review sources and target commands
  before approving. A remembered grant covers all servers for that client.
  Saved login secrets are excluded from responses. Terminal output and
  snippets can still contain sensitive user data.
- **Audit.** Keep the audit trail in the current vault, separate from the
  activity summaries returned in the catalog, synchronized with other devices
  or read through `get_activity`. Redacted output and grant history require
  a separate choice for encrypted backup and restore. The v2 backup stores
  the selected audit in encrypted frames. Exports without audit data still
  use v1. Restoring grant history never authorizes a client. Use a temporary
  vault and synthetic output when testing redaction, retention, capacity
  limits and export.
- **Updates.** Release builds can check GitHub every 12 hours. Automatic downloads and
  automatic installation require separate opt-ins. Builds with a pinned key
  require a valid Ed25519 signature on the manifest and a matching SHA-256
  digest for the selected package. Users on v0.4.0 must manually install
  the first build that pins the key. Test installation with disposable
  identities and synthetic data. See the [update and audit guide](guide.en.md)
  for platform behavior and migration details.
