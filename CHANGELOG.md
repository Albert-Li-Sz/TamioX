# TamioX changelog

TamioX is a desktop port based on [Tamio 0.3.3](https://github.com/missuo/tamio/tree/v0.3.3).
TamioX follows its own version sequence, starting at 0.1.0.

## [Unreleased]

### Added

- **Choose MCP authorization duration.** Approvals now support one request, one hour or permanent access when the client identity can be bound to its executable path. Hourly and permanent grants remain revocable and are recorded with their approval history.
- **Verify the local MCP audit chain.** The audit page can validate encrypted records and show the current chain head without exporting command output.
- **Configure cross-platform connection protocols.** Hosts can select SSH, Telnet, VNC or RDP, with Telnet providing a basic terminal transport and SSH-only options clearly scoped in the editor.

### Changed

- **Keep terminal output responsive.** High-frequency output is coalesced per animation frame before it reaches xterm, while connection diagnostics keep their original ordering.
- **Track catalog load timing in memory.** A bounded performance sample window is available for session diagnostics and never writes timing data to the vault or audit records.

## [0.5.0] - 2026-12-30

### Added

- **Choose when to install an update.** Eligible Windows and Linux installations can update and restart, install on quit or remind you later. Automatic execution requires a separate opt-in, even if background downloads are already enabled.
- **Wait for work to finish.** Updates wait for transfers, batch commands and MCP tasks. Review the affected tasks and connections before confirming an immediate restart.
- **Trace MCP actions to their approvals.** Inspect requests and per-server results by task, including rejected and interrupted calls. Follow one-time approvals, reused grants, expiry and revocation. Search, filter and export audit records.
- **Control how long audit data stays on the device.** The encrypted audit retains captured redacted output for 90 days and actions and approvals for 365 days by default, subject to a 1 GiB limit. See whether output expired or was removed to free space. Adjust these settings and opt into encrypted backup and restore separately.

### Changed

- **Verify project updates independently of Apple signing.** Distribution builds pin the Ed25519 key for the four-package checksum manifest. Upgrading from v0.4.0 requires one manual install. The default macOS distribution still uses a manually installed DMG.

## [0.4.0] - 2026-12-30

### Added

- **Review the license on first launch.** The welcome screen shows the TamioX MITNC-1.1 terms and records acceptance on this device.
- **Check previously imported SSH configurations.** Review changes to included files, aliases and jump routes before importing again. Local commands still need explicit permission.
- **Recover an inaccessible vault.** Start with a temporary in-memory vault or restore an encrypted backup into a separate vault. Review changes, host fingerprints and optional data before restoring.
- **Control migration from Tamio.** Select individual records, review updates and deletions, and approve matching startup commands separately. Recheck shared-folder changes and conflicts before syncing.
- **Display terminal graphics.** Use directly transmitted Kitty images, indexed colors, animation, Unicode placeholders and relative placement alongside SIXEL and iTerm images. Configure separate main and alternate screen budgets.
- **Review updates in a dedicated dialog.** These installers use SHA-256 verification and manual installation. The optional signed distribution workflow adds a signed manifest and supports installing a verified Mac update on quit.

### Changed

- **Check startup snippets before upgrading.** Each successful SSH reconnect runs the enabled startup snippet again. Opening a container shell or logs can also run the host snippet. Unlink commands that must only run once.
- **Keep terminal context across reconnects.** Retain scrollback, show the retry countdown and buffer limited input during connection. Inserting a multiline snippet without running it requires bracketed paste.
- **Navigate large workspaces more easily.** Keep page searches, identity drafts and selection across navigation, render visible server cards on demand and adapt the sidebar to Mac list size preferences.
- **Inspect live systems in more detail.** Share monitor samples, review process and container status, and distinguish an empty list from a failed or timed-out sample.
- **Review MCP access and activity.** Inspect client permissions, revoke grants and review per-server actions grouped by task. Cancellation and sensitive output filtering stay enabled.
- **Inspect the impact of login changes.** Saved passwords remain hidden. Review affected servers before changing an identity or deleting it. Servers that lose an identity require new login details.

### Fixed

- **Close the intended session.** The row close button only closes that row or group, even during multi-selection. Batch close is explicit. Return to the previous management page when the visible session closes.
- **Keep port forwarding rules when deleting a server.** Stop affected tunnels and clear the old host binding. Choose a new server before restarting a rule.
- **Keep transfers running when a file tab closes.** Reopen Files to inspect the queue. Quitting the application still stops transfers and waits for cleanup.
- **Review file conflicts before writing.** Recheck queued sources and replacement targets, merge remote directories without removing unrelated entries and preserve executable permissions when saving remote edits.
- **Respect terminal and system shortcuts.** Leave Mac Control combinations to the terminal, keep search and snippet controls per session and avoid cutting off long labels.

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
