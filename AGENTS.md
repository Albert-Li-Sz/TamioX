# Working on TamioX

TamioX is a desktop SSH client for macOS, Windows and Linux. Read
[the desktop guide](docs/desktop.md) for platform prerequisites, packaging
and the optional SSH tests. Run commands from the repository root.

## Layout

- `src/` contains the shared React and TypeScript interface. `src/api.ts`
  defines the Tauri IPC calls. `src/model.ts` holds parsing and display logic.
- `src-tauri/src/` contains the Rust backend. `store.rs` and `backup.rs` manage
  the encrypted vault. `ssh.rs`, `session.rs`, `files.rs` and `forward.rs`
  handle connections. `agent.rs` and `agent_tools/` handle MCP approval,
  requests and activity. `sync.rs` and `sync_merge.rs` manage shared data.
- `src-tauri/tauri.conf.json` configures all platforms. Keep native overrides
  in the matching platform config file.
- `tests/` holds frontend tests. Rust unit and integration tests live beside
  the modules they cover.

## Verification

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

For SSH and SFTP changes, run `python3 scripts/test-loopback.py` on a
Mac or Linux host with OpenSSH server installed. It uses temporary keys and
an isolated SSH server. See the [desktop guide](docs/desktop.md) for the
optional read-only test against a trusted server.

After changing the desktop application, build the native package for the
host platform. The Desktop workflow builds all three targets. Use
`--no-sign` locally. Reserve distribution signing and notarization for CI.
Never operate or quit the user's own Tamio or TamioX. Use a disposable
application ID and a separate vault for UI tests.

## Project conventions

- Never print or commit credentials, private keys, tokens or signing files.
  Keep SSH credentials out of the frontend catalog and MCP responses.
- Verify host fingerprints before sending credentials. Keep MCP approval
  explicit and record actions per server grouped by the agent's `task`.
- Wrap text or put optional information in a tooltip when space is tight.
  Keep English and Simplified Chinese strings in sync.
- Write plain English comments explaining why the code needs them.
- Add user-facing changes under **Unreleased** in `CHANGELOG.md`. Use Added,
  Changed, Fixed or Removed and begin each item with a bold summary.
- Use imperative Conventional Commits and explain why in the body. Omit
  co-author trailers. Keep contributor acknowledgements in Settings current.
- Preserve upstream notices in `LICENSE-Tamio`. TamioX contributions use
  the MITNC-1.1 terms in `LICENSE`.
