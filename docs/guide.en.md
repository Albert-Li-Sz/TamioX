# TamioX updates and MCP audit

This guide covers TamioX v0.9.0. See the [installation guide](../README.en.md#download-and-install)
for platform requirements or the [Chinese desktop guide](guide.zh-CN.md)
for the full set of desktop features.

## Choose connection capabilities

Click anywhere on a tile under **Enabled connections** to enable or disable
that protocol. Keep at least one connection enabled. Use the tabs below the
tiles to edit enabled protocols. SSH includes the terminal, monitoring and SFTP
workspaces, so Linux servers start with SSH + SFTP enabled. Switch, router, NAS
and custom presets provide different starting suggestions, and every item can
still be adjusted. The default connection controls the route opened by the
overview and sidebar tools. Enabling a capability never bypasses credentials
or host-key verification.

**Connect** opens the workspace for the selected protocol. For the primary SSH
profile, TamioX verifies the connection before saving and opening a terminal.
For attached profiles, TamioX saves the profile first. Save each login before
switching tabs. Unsaved password and private key inputs clear on a switch.

## Server flags and monitor refresh

TamioX displays a flag before the server name when it can identify the region
of a public IP address. If the region is missing, TamioX sends that public IP
to ipapi.co for a lookup. It skips hostnames and private addresses and omits
the flag when the region is unknown.

**Overview**, **Processes** and **Containers** share the refresh interval in
the upper right. The default is 3 seconds. Changing the interval preserves the
overview history. Click the refresh icon to update the current tab immediately.

## Install updates

**Moving from v0.3.0 or v0.4.0 requires one manual upgrade.** Those releases
only check the SHA-256 digest of the installer. Install a build with the
project's update public key to verify future releases. Such builds also
check the Ed25519 signature on `SHA256SUMS`. A missing or invalid signature
or a mismatched package digest stops the update.

Open **Settings → About** to check for a new release. Fresh release builds
check daily. Background downloads require a separate opt-in. You can also
download a single update from the update dialog.

### Choose when to install

On supported Windows and Linux installations, choose a **Default installation
option** in **Settings → About → Updates**. The initial selection is **Install
on quit**.

| Option | What happens after you approve the update |
| --- | --- |
| Update and restart | TamioX prepares to quit and reopens after successful installation. |
| Install on quit | TamioX waits until you exit and stays closed after installation. Cancelling quit prevents installation. |
| Remind me later | The sidebar hides this version's reminder for 24 hours. You can still check manually. |

**Apply the selected option automatically** is off by default, including
after an upgrade. With it off, you confirm each version. With it on, the selected
option applies to verified downloads, including those you start manually.
Enabling background downloads alone leaves installation under your control.
Cancelling a scheduled installation pauses automatic installation for that
version. You can still install it manually.

TamioX waits for file transfers, batch commands and MCP tasks to finish.
Review any SSH sessions and forwards before disconnecting. To interrupt work,
choose an immediate restart and confirm the affected tasks. Remote commands
can keep running after the connection closes.

### Finish installation

| Package | What to expect |
| --- | --- |
| Windows MSI | Use the copy installed by Windows Installer. A copied executable needs a manual update. Windows may ask for administrator approval. If the installer requires a Windows restart, TamioX leaves that restart to you. |
| Linux AppImage | Run an executable, writable AppImage you own in a private writable directory. Avoid links. TamioX keeps the previous version next to it as `TamioX-previous-*.AppImage`. To recover, quit the app and launch the previous copy. |
| Linux DEB | Updating a DEB installation requires APT, `pkexec` and approval at the desktop authorization prompt. If unavailable, or if new dependencies must be downloaded, locate the verified DEB and [install it manually](../README.en.md#download-and-install). |
| macOS DMG | Open the verified disk image, quit TamioX and drag the new copy into Applications. The default Mac distribution uses an ad hoc signature and requires manual installation. For eligible signed and notarized builds in Applications, select Install on quit if the update dialog offers it. The update manifest signature is independent of Apple notarization. |

If you cancelled a prompt or the installation result is unclear, check the
installed version under **Settings → About** before trying again.

## Terminal shortcuts

Use **Split terminal** to open a second shell on the same server, a different
server or this computer. The two terminals start side by side. Exiting split
view keeps both sessions open.

- Drag a pane header to any edge of the workspace. The blue preview shows where
  the pane will land. Drop it to switch between rows and columns or swap panes.
  Press Escape or drop in the center to cancel.
- Click the blue device selector to switch servers or pick an open session.
  The previous session stays in the sidebar.
- Drag the divider to see the proportions as you resize. Each pane keeps at
  least 20% of the space. Double-click to reset to equal sizes or focus the
  divider and use the arrow keys.

On Windows and Linux, Ctrl+C copies a selection and sends an interrupt when
nothing is selected. On macOS, use Command+C to copy.

In an SSH shell with lrzsz installed, type `rz` to upload local files or
`sz filename` to choose a download destination. The transfer bar includes
a cancel button. Use the Files view for files of 4 GiB or more.

## MCP audit

Open **MCP Audit** and choose a group and a server. Search, filters and
exports apply to that server, including its own results in multi-server tasks.
Removed servers and system records have separate entries. Retention and
clearing still apply to the entire vault.

Use **Current authorizations** to revoke access or extend an active timed
grant by whole hours, up to 30 days remaining. Each grant covers one client
version across all servers. Timed grants end when MCP stops or TamioX quits.
Review changes in **System records → Grant changes**.

- **Trace an approval.** Suppose you grant access for one hour at 10:00 and
  revoke it at 10:20. Expand the 10:15 command and choose **View grant history**
  to see which grant it reused. Older activity may lack this information.
- **Inspect a result.** Check the command, elapsed time, exit code, error and
  redacted output. Distinguish refusals and cancellations from timeouts,
  failures and interruptions. TamioX retains the redacted output captured by
  the runner, up to 1,000,000 bytes per server and 32,000,000 bytes per
  batch. Check for a truncation indicator before relying on the output.
- **Share a report.** Export all matching records across all pages as a
  plaintext JSONL file.
  Command output is excluded unless you opt to include redacted output.
  Even after redaction, commands and output can reveal internal addresses
  or sensitive business data. Review the file before sharing it.

**If the audit is incomplete, check the actual result before retrying.**
TamioX stops before execution if it cannot record the request or approval.
If writing the result fails after execution, the command or change may
already have taken effect.

### Control retention

| Setting | Default |
| --- | --- |
| Redacted output | 90 days |
| Actions and approvals | 365 days |
| Audit storage | 1 GiB |

Open **Retention settings** on the audit page to adjust all three limits.
Choose 1 to 3,650 days for each period. The output period must fit within the
action history period. Set the capacity between 64 and 65,536 MiB. Shortening
a period or lowering the limit may remove data immediately.

When space runs out, TamioX removes output from the oldest completed tasks
first, then the oldest completed records if needed. The capacity limit can
shorten the retention period. Expand a record to see whether the output
expired or was removed early to free space. Automatic cleanup leaves running tasks alone.

Clearing the audit removes **all completed audit records**, including those
outside the current filters. It leaves running tasks and the activity list
intact. Clearing the activity list also leaves the audit intact.

### Move records to another device

The current vault encrypts its audit locally. Folder sync and `get_activity`
use the existing activity summaries, which can include commands and output
excerpts. They do not include the expanded audit output or grant history.
In a temporary vault, the audit stays in memory until exit.

1. In **Settings → General → Encrypted backups**, choose to include completed
   audit records. Including agent activity alone only transfers the existing
   summaries. A backup with audit data uses format v2. Older clients require
   a v1 backup exported with audit data deselected.
2. When restoring, review the source, dates, record count and size. Select
   **Import MCP audit records**. Restored approvals never grant permission
   to a client.
3. The destination's retention settings apply. A new vault uses the defaults.
   Restore skips duplicate and expired records and drops expired output.
   If the incoming audit exceeds the capacity limit, the entire restore
   stops. Raise the limit or deselect the audit, then preview and try again.
