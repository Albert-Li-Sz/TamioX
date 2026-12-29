# TamioX changelog

TamioX is a desktop port based on [Tamio 0.3.3](https://github.com/missuo/tamio/tree/v0.3.3).
TamioX follows its own version sequence, starting at 0.1.0.

## [Unreleased]

## [0.3.0] - 2026-12-29

### Added

- **Search all 11 settings categories.** Preview 633 terminal themes and adjust text, colors, cursor, window, mouse, clipboard, keyboard and advanced options. Record shortcuts or edit bindings as text.
- **Use all 23 MCP tools from the desktop app.** Set up Claude Code, Codex or a standard MCP client, review targets and commands, grant access once or for a limited time, and revoke remembered clients. Inspect activity by server and task.
- **Organize related sessions together.** Switch between terminals, files and monitoring, duplicate a terminal, close a selection or reconnect after a network interruption. Insert a snippet or run it on several verified servers with individual results.
- **Choose how to log in.** Generate Ed25519 keys, copy public keys, use 1Password or a custom SSH agent, restrict the agent to one key or select identities for automatic login.
- **Import OpenSSH routes.** Review local configuration files and includes, associate an identity or public key, and check jump host commands. Native resolution is available for explicitly trusted local files.
- **Inspect live systems in detail.** Follow resource trends and interface traffic, review processes and Docker containers, open container logs and shells, and pin servers to the menu bar or tray.
- **Sync seven types of data across desktops.** Use a passphrase-protected file in a shared folder or iCloud Drive. Choose which records to sync and keep device permissions and tray pins local.
- **Check for new releases in About.** Optionally enable scheduled checks and downloads. TamioX verifies the installer checksum before handing it to the user for installation.

### Changed

- **Work with two file panes and one transfer queue.** Filter and sort entries, select multiple items, follow a terminal directory, drag or paste files, choose how to handle conflicts and retry failed jobs. Local deletions go to the system trash.
- **Review changes before saving.** Verify a server by connecting, inspect the forwarding command, request a free listening port or start a rule immediately. A server deletion lists affected sessions and dependent rules before confirmation.
- **Migrate additional Tamio records.** Review optional settings, host keys and activity from a sync document. Explicitly authorize legacy local data and review proxy or login settings before use.
- **Keep the desktop layout between launches.** Restore window size and position, toggle the sidebar, switch languages and hide sensitive server details when sharing a screen.

### Fixed

- **Keep operations on the reviewed account.** A changed host, login, session or fingerprint invalidates stale reconnects and file operations. Delayed responses can no longer overwrite newer catalog changes.
- **Reopen Files after retiring an automatic login.** TamioX clears the old account's directory, listing and pending transfers. Other accounts on the same server keep their own folders.
- **Cancel a folder merge on Windows.** Rollback recognizes a transferred file even when Windows changes its creation time. A different file written by another app stays in place and the original is kept for recovery.
- **Preserve the scope of an approval.** The topmost dialog handles close actions. A language change keeps cancellation and each approval scope in separate button columns. Disconnected MCP clients cannot leave unanswered requests behind.

## [0.2.0] - 2026-12-29

### Added

- **Import from Tamio 0.3.3.** On macOS, preview local servers, identities, snippets and port forwards before adding them to TamioX. All three platforms also accept an existing encrypted Tamio sync document with its passphrase. Existing entries stay unchanged.
- **Review imported login settings.** Servers that need a different authentication method are marked **Set up login** and stay disconnected until configured. Startup snippets stay disabled.

### Fixed

- **Keep restored servers from using unrelated local credentials.** When records with the same ID differ across devices, review the login method, disabled startup snippets and skipped port forwards after restoring.
- **Fix the incomplete macOS signature that caused a damaged-app warning.** The macOS build now signs the complete app bundle and verifies its signature inside the DMG. macOS may still ask for approval because the app is not notarized.

## [0.1.0] - 2026-12-29

### Added

- **Use the same desktop client on macOS, Windows and Linux.** Open local and SSH terminals, organize servers, save identities and reuse command snippets.
- **Monitor servers over SSH.** View CPU, memory, disk and network readings, then inspect processes and Docker containers.
- **Transfer files between two panes.** Queue file and folder copies across local and remote directories with progress and cancellation.
- **Set up local and remote port forwards.** Start and stop loopback listeners from the desktop client.
- **Move settings with encrypted backups.** Restore missing hosts, credentials, snippets and forwarding rules without replacing existing records.
- **Review MCP requests before they run.** Approve or decline individual requests and review activity by server and task.

### Changed

- **Read the project overview in Simplified Chinese by default.** Choose English at the top of the README to switch languages.
- **Download a native package for your desktop.** Windows uses MSI, macOS uses DMG, and Linux offers AppImage and DEB as separate downloads.
- **TamioX now uses its own application identity.** Its vault is separate from Tamio and the earlier Tauri preview. Use an encrypted desktop backup to transfer records from the Tauri preview.
- **TamioX contributions use MITNC-1.1.** Upstream Tamio material retains its MIT license.
