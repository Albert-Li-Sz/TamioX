# TamioX desktop guide

This guide covers TamioX v0.9.2. For the previous release, see the [v0.9.1 guide](https://github.com/Albert-Li-Sz/TamioX/blob/v0.9.1/docs/guide.en.md). See the [download page](https://albert-li-sz.github.io/TamioX/download.html)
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

Country flags are on by default. TamioX sends an unmatched public IP
from a saved server to ipapi.co. It stores the result in the local encrypted
cache. Profiles sharing an IP reuse that result, even after restarting,
renaming a server, changing its port or moving it between groups. Only a
new IP with no saved result requires a lookup. Hostnames, private addresses
and unsaved edits are skipped. If the first lookup fails, toggle flags off
and on or restart after the network recovers.

Turn off **Country flags** in **Settings → Screen sharing** to hide flags and
stop lookups. Hiding addresses also hides flags and pauses lookups.

**Overview**, **Processes** and **Containers** share the refresh interval in
the upper right. The default is 3 seconds. Changing the interval preserves the
overview history. Click the refresh icon to update the current tab immediately.

In **History and alerts**, review five-minute CPU, memory and disk peaks
for the last day or week. Gaps indicate missing samples. History stays on
this device. Set a group threshold or override it for one server. The panel
shows threshold and recovery events while sampling is active. Optional
SSH alerts exclude authentication failures and detected local outages.
Background notifications omit server details.

In **Containers**, select a Compose project and optionally a service.
Review up to 100 targets before starting stopped containers or stopping
or restarting running containers. A changed set requires a fresh review.
Right-click a container for **Resource history** (up to 60 samples while
visible). Choose **Logs** and use terminal search to find a message.

## Workspaces and sessions

1. Open **Command palette** in the sidebar, or press Command+Shift+P on
   macOS or Ctrl+Shift+P on Windows and Linux. Search sessions, servers,
   actions and snippets. Selecting a snippet opens a preview.
2. In **Environment labels**, select a group. Set a label and color for
   the group or override the label for a particular server.
3. Open your sessions. Drag a pane header to an edge to reposition the
   terminal. Drag the divider to resize, or double-click for equal panes.
   Open **Workspaces**, name the layout and save it.
4. At startup, review the previous layout or a named one. Select individual
   sessions to restore. Cancel to skip reconnection. Restored terminals skip
   startup snippets and do not replay earlier input.
5. To keep a program running on a server with tmux installed, choose
   **tmux sessions**, pick a group and a verified server, and attach to an
   existing session or start a new one. Press Ctrl+B then D to detach.
   Reconnecting only attempts to attach to the saved name.

Upgrade all devices before enabling **Named workspaces** in sync settings.
Older clients cannot read files containing layouts. A shared layout includes
server references. Paths, tmux commands, credentials and trust decisions stay
out of the layout. Credential sync is a separate option. Check the received
layout and select the sessions to open on this device.

## Work with SFTP files

- **Temporary sudo access.** If SFTP denies a directory listing, check
  the server and path before choosing **Use sudo**. Enter a separate password
  if prompted. TamioX never saves it or reuses the SSH password. Only this
  pane gets administrator read and write access. Click **sudo ×**, switch
  servers, disconnect or close the pane to end access. The server must allow
  OpenSSH's sftp-server through sudo without a terminal or additional
  authentication steps. Use regular transfers while elevated. Resumable
  transfers require leaving sudo first.
- **Resume a copy.** Pick a destination folder in the opposite pane.
  Right-click a single file and choose **Resumable copy**. The target must
  be new. After an interruption, repeat with the same file and folders.
  TamioX verifies the partial copy and reads back the result to compare
  SHA-256 hashes. This uses extra bandwidth. If the source has changed,
  discard the partial copy before starting over.
- **Edit text.** Double-click a regular UTF-8 file up to 1 MiB. Search, preview
  changes and save in place, or use **Save as** to create a separate file in
  the current folder. If another writer has changed the original, save a copy
  or discard your edits and reload. The editor preserves a UTF-8 BOM and LF
  or CRLF endings. It rejects binary files, mixed line endings and links.
- **Compare folders.** Check top-level entries by size and modification
  time. Reverse the direction to see the other side. For equal-sized files
  up to 64 MiB, select **SHA-256** to compare their contents. Select the items
  to copy. Review links, name conflicts and existing directories separately.

## Batch runs and task timelines

**Run first, then pause** runs the command on the first server. Check its
result before continuing with the remaining targets. The failure limit
stops new work from starting. Review confirmed failures before retrying.
Check the server directly if a command timed out or the connection dropped.

In **MCP Audit**, select a group and server. **Task timeline** shows loaded
steps matching your current filter. The view is read-only. Cleared or
filtered records may leave gaps.

## Install updates

**Moving from v0.3.0 or v0.4.0 requires one manual upgrade.** Those releases
only check the SHA-256 digest of the installer. Install a build with the
project's update public key to verify future releases. New clients verify
the Ed25519 signature on `latest.json` and check the platform, version,
size and SHA-256 digest. Older releases use a signed `SHA256SUMS` file.
An invalid or incomplete new manifest stops the update.

Open **Settings → About** to check for a new release. By default, TamioX
checks every 12 hours. Background downloads require a separate opt-in.
On retry, TamioX resumes interrupted downloads when the server supports
byte ranges and verifies the entire file.

The default **Update channel** includes stable releases only. Choose
**Stable and preview releases** to try prereleases. Switching channels turns
off automatic installation. Returning to stable never downgrades the app.
**Skip this version** silences its sidebar notice and stops automatic downloads
and installation for that version. Check manually and choose **Restore
reminders** to undo it.

### Choose when to install

On supported macOS, Windows and Linux installations, choose a **Default installation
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

TamioX waits for file transfers (including terminal `rz` and `sz`), batch
commands and MCP tasks to finish. To install sooner, review the affected
tasks, terminals, file sessions, monitors, remote desktops and port forwards.
Remote commands can keep running after the connection closes.

TamioX checks the package, available space and install location before
stopping work. If a check fails, your tasks keep running. At startup, the
updater clears cached installers for the current and older versions and
partial downloads untouched for seven days. Newer downloads and recovery
copies are kept.

### Finish installation

| Package | What to expect |
| --- | --- |
| Windows MSI | Use the copy installed by Windows Installer. A copied executable needs a manual update. Windows may ask for administrator approval. If the installer requires a Windows restart, TamioX leaves that restart to you. |
| Linux AppImage | Run an executable, writable AppImage you own in a private writable directory. Avoid links. TamioX keeps the previous version next to it as `TamioX-previous-*.AppImage`. To recover, quit the app and launch the previous copy. |
| Linux DEB | Updating a DEB installation requires APT, `pkexec` and approval at the desktop authorization prompt. If unavailable, or if new dependencies must be downloaded, locate the verified DEB and [install it manually](../README.en.md#download-and-install). |
| macOS in-app update | Keep a copy you own in the system or personal Applications folder. The folder must be writable. TamioX downloads the complete app archive, verifies its identifier, version and code signature, and replaces the app after a normal exit. With **Update and restart**, TamioX attempts to restore the old app if launch fails or the new interface does not confirm startup within 60 seconds. |
| macOS install on quit | The app stays closed. At the next launch, once the startup check begins, TamioX attempts to restore the old app if the process exits early or the interface does not report readiness within 60 seconds. If macOS blocks the process before it starts, automatic recovery cannot run. With TamioX closed, copy `TamioX.app` from the adjacent `TamioX Recovery-<number>` folder back to its original location. |
| macOS DMG | Use the disk image for first installation, upgrading an older updater or manual replacement. Quit TamioX and drag the new copy into Applications. The project signature is independent of Apple notarization. macOS may still prompt you before opening an unnotarized app. |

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
To paste, use Ctrl+V, Ctrl+Shift+V or Shift+Insert on Windows,
Ctrl+Shift+V on Linux, or Command+V on macOS.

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
