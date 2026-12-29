# TamioX changelog

TamioX is a desktop port based on [Tamio 0.3.3](https://github.com/missuo/tamio/tree/v0.3.3).
TamioX follows its own version sequence, starting at 0.1.0.

## [Unreleased]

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
