# TamioX desktop guide

TamioX 0.1.0 uses the same React interface and Rust backend on macOS,
Windows and Linux. Its layout follows Tamio 0.3.3. The system badges in
`public/os` are CC0 Simple Icons from the Tamio asset catalog.

## Build and test

Use Node.js 24, npm, stable Rust and the tools for your platform.

- **macOS 14+** requires the Xcode command line tools.
- **Windows x64** uses the MSVC Rust toolchain, Visual Studio C++ Build Tools
  with the Windows SDK, WebView2, Perl and NASM on PATH. Enable the Windows
  VBScript feature for WiX-based MSI builds.
- **Ubuntu 24.04** needs a desktop session, a working D-Bus Secret Service
  such as GNOME Keyring and the following build dependencies.

```sh
sudo apt-get install build-essential pkg-config perl libssl-dev libxdo-dev \
  libwebkit2gtk-4.1-dev libayatana-appindicator3-dev libdbus-1-dev librsvg2-dev patchelf libfuse2t64
```

Run these commands at the repository root.

```sh
npm ci
npm test
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml
npm run desktop
```

`npm run dev` starts the frontend alone. SSH, storage and other native
commands require `npm run desktop`. Use a separate OS account for development
with real credentials. The default dev and release builds share an app ID.

To exercise SSH locally, run a disposable SSH server on 127.0.0.1. Set
`TAMIO_TEST_PORT`, `TAMIO_TEST_USER` and `TAMIO_TEST_KEY` (the path of its
temporary private key). Enable TCP forwarding for both directions. Run
`cargo test --manifest-path src-tauri/Cargo.toml loopback -- --ignored`.

A separate read-only test uses a running SSH agent and environment variables
`TAMIO_REMOTE_ADDR`, `TAMIO_REMOTE_PORT`, `TAMIO_REMOTE_USER` and
`TAMIO_REMOTE_PIN` (the previously verified `SHA256:…` fingerprint). Run
`cargo test --manifest-path src-tauri/Cargo.toml verified_remote -- --ignored`
to check the PTY, monitoring and SFTP on that server.

## Package the desktop app

Run `npm run package` on the target OS to build unsigned local test packages.
Tauri reads the platform configuration in `src-tauri` and writes the files
under `src-tauri/target/release/bundle/`. For distribution, use the Desktop
workflow artifacts. On macOS, CI asks Tauri to ad hoc sign the assembled
app, then mounts the DMG read-only and runs strict code signature verification.
This covers the app's metadata and resources. It does not provide Developer ID
signing or Apple notarization.

| Build host | Tauri configuration | Output |
| --- | --- | --- |
| Windows | `tauri.windows.conf.json` | `msi/*.msi` |
| macOS | `tauri.macos.conf.json` | `dmg/*.dmg` |
| Linux | `tauri.linux.conf.json` | `appimage/*.AppImage` and `deb/*.deb` |

On Linux, choose one format. The AppImage runs in place after you grant
execute permission. On Ubuntu 24.04, install `libfuse2t64` if FUSE is
missing. The DEB installs TamioX through the system package manager.

## First connection

Use **New** on Home or paste `ssh user@host -p 2222` in the address field.
For a private key, paste it or enter its absolute path in the key field.
TamioX saves an encrypted copy. Password, saved identity, agent and no
authentication are also available.
Compare the fingerprint with a trusted source before accepting it. A changed
key blocks the connection. Review keys in **Settings → Known Hosts**.
The live monitor connects to verified hosts while enabled.

Click a card to inspect the machine. Double-click to open a terminal.
Use **Files** to select folders and drag items between the two panes.
Transfers create new files and skip following symbolic links. A cancelled
directory copy can leave completed files in its destination. Port forwards
listen on the loopback interface. Use Cmd on Mac or Ctrl on Windows and
Linux with T for a local terminal, N for a new server and W to close a session.
Inside the terminal use Ctrl+Shift on Windows and Linux to preserve shell keys.

## Data and backups

The app ID is `com.albertli.tamiox`. The Tauri app data directory contains
`vault.sqlite3`. A random AES-256-GCM key is held by macOS Keychain, Windows
Credential Manager or Linux Secret Service. Unlock the system keyring if
TamioX cannot open the vault. Keep the database and its key together.

To move data from the earlier Tauri preview or another computer, use **Settings → Encrypted backups** with an absolute
path to a new file and a passphrase of at least 12 characters. Backups use
PBKDF2-HMAC-SHA256 and AES-256-GCM. Restore adds missing servers, identities,
snippets and forwards by ID. Existing records, history and host trust are
unchanged. The original Swift client uses a different format. Only restore files you trust. Review startup snippets before use.

## MCP

**Settings → MCP** shows the executable and `--mcp` argument for an MCP
client using stdio. Each client launches a separate approval window. Requests
expire after two minutes. The available tools are `list_hosts`,
`list_snippets`, `get_metrics`, `get_activity`, `run_command` and
`run_snippet`. Execution requires explicit host IDs and verified keys. Include
`task` to group actions by goal. Review the full command and targets before
approving. Command output goes to the client and may include sensitive data
from the remote system. The encrypted activity log keeps up to 1,000 steps.

## Import limits

The OpenSSH importer reads simple literal Host blocks. It does not evaluate
includes, command directives or patterns. Review the imported addresses,
usernames and ports before connecting.
