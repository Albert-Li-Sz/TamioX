import { Channel } from "@tauri-apps/api/core"
import { ChevronRight, CircleArrowDown, ExternalLink, FolderOpen } from "lucide-react"
import { memo, useEffect, useState, useSyncExternalStore } from "react"
import { call, desktop, language, openUrl, t } from "./api"
import { Modal } from "./EditorFrame"
import { bytes } from "./model"
import {
  canApply, createUpdateCenter, relativeCheckTime, reminderPending, selectedPackage,
  type InstallOption, type InstallOutcome,
} from "./updateState"
// The sidebar can open this dialog before the lazy Settings page loads.
import "./settings.css"
import "./updates.css"

const center = createUpdateCenter(
  {
    status: () => call("update_status"),
    check: (preview) => call("check_for_updates", { preview }),
    download: (name, progress) => call("download_update", { name, progress: new Channel(progress) }),
    cancel: () => call("cancel_update"),
    open: (name, reveal) => call("open_update", { name, reveal }),
    preflight: (name, expected) => call("preflight_update", { name, expected }),
    installOnQuit: (name, expected, restart) => call("install_update_on_quit", { name, expected, restart }),
  },
  localStorage,
)

export function useUpdateChecks(enabled = true, requestRestart?: () => void) {
  useEffect(() => {
    if (enabled && desktop && requestRestart) return center.onRestart(requestRestart)
  }, [enabled, requestRestart])
  useEffect(() => {
    if (!enabled || !desktop) return
    const scheduled = () => void center.check(true)
    void center.start()
    const startup = window.setTimeout(() => {
      scheduled()
      window.addEventListener("focus", scheduled)
    }, 3_000)
    const timer = window.setInterval(scheduled, 15 * 60_000)
    return () => {
      window.clearTimeout(startup)
      window.clearInterval(timer)
      window.removeEventListener("focus", scheduled)
    }
  }, [enabled])
}

export const preflightUpdate = center.preflight
export const prepareUpdateOnQuit = center.prepareQuit
export const plannedUpdate = center.plannedUpdate
export const cancelPlannedUpdate = center.cancelPlan

export function checkForUpdates() {
  return center.showDialog(!plannedUpdate())
}

export function UpdateNotice({ onOpen }: { onOpen: () => void }) {
  const view = useSyncExternalStore(center.subscribe, center.snapshot)
  const { release, current, prefs, outcome, plan } = view
  const version = release?.version || (current && prefs.offered)
  if (!outcome && (!version || (!plan && reminderPending(view)))) return null
  const label = outcome ? t("Update result") : plan ? t("Update scheduled") : t("New version available")
  return (
    <button className="updateNotice" title={outcome ? outcomeMessage(outcome) : t("Show what’s new and update")}
      onClick={outcome ? () => center.showDialog() : onOpen}>
      <CircleArrowDown aria-hidden="true" />
      <span>
        {label}
        <small>TamioX {outcome?.version ?? version}</small>
      </span>
    </button>
  )
}

const formats = { deb: "DEB", appimage: "AppImage", msi: "MSI", dmg: "DMG", "tar.gz": "TAR.GZ" }
const methods: InstallOption[] = ["restart", "quit", "later"]

function optionLabel(method: InstallOption) {
  if (method === "restart") return t("Update and restart")
  if (method === "quit") return t("Install on quit")
  return t("Remind me later")
}

function outcomeMessage(outcome: InstallOutcome) {
  const messages = {
    installed: t("TamioX {version} was installed."),
    cancelled: t("Installation of TamioX {version} was cancelled."),
    failed: t("Could not install TamioX {version}. Check for updates to try again."),
    unknown: t("Could not confirm installation of TamioX {version}. Check the installed version."),
    rolledBack: t("TamioX {version} could not start. The previous version was restored."),
    restartFailed: t("TamioX {version} was installed but could not restart automatically."),
    rebootRequired: t("Restart Windows to finish installing TamioX {version}."),
  }
  return messages[outcome.state].replace("{version}", outcome.version)
}

function Outcome({ outcome }: { outcome: InstallOutcome }) {
  return (
    <div className="settingsRow updateOutcome">
      <div className="settingsCopy" role="status">
        {t("Update result")}
        <small>{outcomeMessage(outcome)}</small>
      </div>
      <button className="settingsButton" onClick={center.dismissOutcome}>{t("Dismiss")}</button>
    </div>
  )
}

function LastCheck({ last }: { last: number }) {
  const [, tick] = useState(0)
  useEffect(() => {
    if (!last) return
    const timer = window.setInterval(() => tick((value) => value + 1), 60_000)
    return () => window.clearInterval(timer)
  }, [last])
  if (!desktop) return t("Open the desktop app to use this feature.")
  if (!last) return t("Not checked yet.")
  const locale = language === "zh" ? "zh-CN" : "en"
  return (
    <time dateTime={new Date(last).toISOString()} title={new Date(last).toLocaleString(locale)}>
      {Date.now() - last < 60_000
        ? t("Checked just now.")
        : t("Last checked {time}.").replace("{time}", relativeCheckTime(last, locale))}
    </time>
  )
}

export function Updates() {
  const view = useSyncExternalStore(center.subscribe, center.snapshot)
  const { automatic, prefs, busy, release } = view
  const checkLabel = t("Check for updates automatically")
  const downloadLabel = t("Download updates automatically")
  const option = t("Default installation option")
  const applyLabel = t("Apply the selected option automatically")
  return (
    <>
      <div className="settingsRow" id="update-settings">
        <div className="settingsCopy">
          {checkLabel}
          <small>
            {automatic
              ? t("Every 12 hours. New versions appear at the bottom of the sidebar.")
              : t("Automatic checks are available in release builds of TamioX.")}
          </small>
        </div>
        <input
          className="settingsSwitch"
          type="checkbox"
          role="switch"
          aria-label={checkLabel}
          disabled={!automatic}
          checked={automatic && prefs.checks}
          onChange={(e) => center.setChecks(e.target.checked)}
        />
      </div>
      <div className="settingsRow">
        <div className="settingsCopy">
          {t("Update channel")}
          <small>{t("Preview includes prereleases. Changing channels turns off automatic installation.")}</small>
        </div>
        <select aria-label={t("Update channel")} value={prefs.preview ? "preview" : "stable"}
          disabled={!automatic || !!busy || !!view.plan}
          onChange={(event) => void center.setPreview(event.target.value === "preview")}>
          <option value="stable">{t("Stable releases")}</option>
          <option value="preview">{t("Stable and preview releases")}</option>
        </select>
      </div>
      <div className="settingsRow">
        <div className="settingsCopy">
          {downloadLabel}
          <small>{t("Download new versions in the background.")}</small>
        </div>
        <input
          className="settingsSwitch"
          type="checkbox"
          role="switch"
          aria-label={downloadLabel}
          disabled={!automatic || !prefs.checks}
          checked={automatic && prefs.downloads}
          onChange={(e) => center.setDownloads(e.target.checked)}
        />
      </div>
      {automatic && view.canInstall && (
        <>
          <div className="settingsRow">
            <div className="settingsCopy">
              {option}
              <small>
                {prefs.method === "later"
                  ? t("Hide the sidebar reminder for 24 hours. You can still check manually.")
                  : t("TamioX waits for tasks to finish and asks before closing connections.")}
              </small>
            </div>
            <select aria-label={option} value={prefs.method} onChange={(e) => center.setMethod(e.target.value)}>
              {methods.map((method) => <option key={method} value={method}>{optionLabel(method)}</option>)}
            </select>
          </div>
          <div className="settingsRow">
            <div className="settingsCopy">
              {applyLabel}
              <small>
                {prefs.autoApply
                  ? t("Applies to verified downloads, including manual downloads. System approval may be required.")
                  : t("Confirm your choice for each version.")}
              </small>
            </div>
            <input
              className="settingsSwitch"
              type="checkbox"
              role="switch"
              aria-label={applyLabel}
              checked={prefs.autoApply}
              onChange={(e) => center.setAutoApply(e.target.checked)}
            />
          </div>
        </>
      )}
      {view.outcome && <Outcome outcome={view.outcome} />}
      <div className="settingsRow">
        <div className="settingsCopy">
          {t("Check now")}
          <small role="status">
            <LastCheck last={prefs.current === view.current ? prefs.last : 0} />
            {view.upToDate && " · " + t("TamioX is up to date.")}
          </small>
          {view.current && prefs.offered && (
            <small>
              {view.plan ? t("Update scheduled") : t("New version available")} · TamioX {prefs.offered}
            </small>
          )}
        </div>
        {release && (
          <button className="settingsButton" onClick={() => center.showDialog()}>
            {t("View update")}
          </button>
        )}
        <button className="settingsButton" disabled={!desktop || !!busy} onClick={() => void checkForUpdates()}>
          {busy === "checking" ? t("Checking…") : t("Check for Updates…")}
        </button>
      </div>
      {!view.dialog && view.error && <p role="alert" className="updateError">{t(view.error)}</p>}
    </>
  )
}

// GitHub notes are untrusted. Render basic Markdown as text nodes, with no
// embedded HTML, images or links. The release page has the full formatting.
const Notes = memo(function Notes({ text }: { text: string }) {
  return (
    <div className="updateNotes" tabIndex={0} dir="auto">
      {text.split(/\r?\n/).map((line, index) => {
        const heading = /^#{1,6}\s+/.test(line)
        const body = line.replace(/^#{1,6}\s+/, "").replace(/^\s*[-*+]\s+/, "• ")
        const content = body.split(/(\*\*[^*]+\*\*|`[^`]+`)/).map((part, i) => {
          if (i % 2 === 0) return part
          if (part.startsWith("`")) return <code key={i}>{part.slice(1, -1)}</code>
          return <strong key={i}>{part.slice(2, -2)}</strong>
        })
        return heading ? <h3 key={index}>{content}</h3> : <div key={index}>{content}</div>
      })}
    </div>
  )
})

export function UpdateDialog() {
  const view = useSyncExternalStore(center.subscribe, center.snapshot)
  if (view.busy === "installing")
    return (
      <Modal title={t("Updates")}>
        <p className="message" role="status">{t("Verifying and installing the update…")}</p>
      </Modal>
    )
  if (!view.dialog) return null
  return (
    <Modal title={t("Updates")} wide focusFirst={false} className="updateDialog" close={center.closeDialog}>
      <div className="settingsPage">
        <UpdateDetails />
      </div>
    </Modal>
  )
}

function UpdateDetails() {
  const view = useSyncExternalStore(center.subscribe, center.snapshot)
  const { busy, received, release } = view
  const [linkError, setLinkError] = useState(false)
  const item = selectedPackage(view)
  const installable = canApply(view)
  const canOpen = (item?.format === "msi" && !installable) || item?.format === "dmg"
  const downloading = busy === "downloading" || busy === "cancelling"
  return (
    <>
      {view.outcome && <Outcome outcome={view.outcome} />}
      <div className="settingsRow">
        <div className="settingsCopy" role="status">
          <strong>TamioX {view.current}</strong>
          <small>
            {busy === "checking" ? t("Checking…") : view.upToDate
              ? t("TamioX is up to date.")
              : <LastCheck last={view.prefs.current === view.current ? view.prefs.last : 0} />}
          </small>
        </div>
        {!release && !busy && (
          <button className="settingsButton" onClick={() => void checkForUpdates()}>
            {t("Check for Updates…")}
          </button>
        )}
      </div>
      {release && (
        <div className="settingsRow updateRelease">
          <div className="settingsCopy">
            <strong>TamioX {release.version}</strong>
            <small>{t("New version available")}</small>
          </div>
          <button
            className="settingsButton"
            onClick={() => {
              setLinkError(false)
              void openUrl("https://github.com/Albert-Li-Sz/TamioX/releases/tag/v" + release.version).catch(
                () => setLinkError(true),
              )
            }}
          >
            <ExternalLink aria-hidden="true" />
            {t("Release Notes")}
          </button>
          {linkError && (
            <p className="updateError" role="alert">
              {t("Could not open the release notes.")}
            </p>
          )}
          {release.notes && <Notes text={release.notes} />}
          {release.notesTruncated && (
            <small className="updateGuidance">
              {t("Open Release Notes to read the full text.")}
            </small>
          )}
          {item ? (
            <>
              <div className="updatePackage">
                {release.packages.length > 1 && (
                  <select
                    aria-label={t("Package format")}
                    disabled={!!busy || !!view.plan}
                    value={item.format}
                    onChange={(e) => center.choose(e.target.value)}
                  >
                    {release.packages.map((p) => (
                      <option key={p.format} value={p.format}>
                        {p.format === "tar.gz" ? t("In-app update") : formats[p.format]}
                      </option>
                    ))}
                  </select>
                )}
                <span>
                  {item.name} · {bytes(item.size)}
                </span>
              </div>
              {item.format === "tar.gz" && (
                <small className="updateGuidance">
                  {t("TamioX will replace the app after it quits. For manual installation, choose DMG.")}
                </small>
              )}
              <details className="updateChecksum">
                <summary>
                  <ChevronRight aria-hidden="true" />
                  {item.ready ? t("SHA-256 verified") : t("Expected SHA-256")}
                </summary>
                <code>{item.sha256}</code>
              </details>
              {item.ready && (
                <small className="updateGuidance">
                  {release.signed
                    ? t("The publisher’s signature and the package checksum are verified.")
                    : t("The checksum confirms file integrity. It does not verify the publisher’s signature.")}
                  {item.format === "dmg" &&
                    " " + t("Open the disk image and drag TamioX to Applications to install manually.")}
                  {!installable && item.format === "appimage" &&
                    " " +
                      t(
                        "Move the AppImage to a permanent folder and grant execute permission before opening it.",
                      )}
                  {!installable && item.format === "deb" &&
                    " " + t("Open the DEB in your system package manager to install it.")}
                  {installable && !view.plan &&
                    " " + t("TamioX waits for tasks to finish and asks before closing connections.")}
                </small>
              )}
              {installable && view.plan && !view.plan.restart && (
                <div className="updateScheduled">
                  <span role="status">{t("This version will be installed when you quit TamioX.")}</span>
                  <button className="settingsButton" disabled={!!busy} onClick={center.cancelPlan}>
                    {t("Cancel scheduled update")}
                  </button>
                </div>
              )}
              {!item.ready && item.canInstall && release.signed && view.canInstall && view.prefs.autoApply &&
                view.prefs.pausedVersion !== release.version && view.prefs.skipped !== release.version && (
                  <small className="updateGuidance">
                    {t("After verification, TamioX will apply your selected option.")}
                    {" "}<strong>{optionLabel(view.prefs.method)}</strong>
                  </small>
                )}
              {downloading && (
                <div className="updateProgress">
                  <progress value={received} max={item.size} aria-label={t("Downloading update")} />
                  <small>
                    {bytes(received)} / {bytes(item.size)}
                  </small>
                </div>
              )}
              <div className="settingsActions updateActions">
                {!busy && !view.plan && (
                  <button className="settingsButton" onClick={center.skipVersion}>
                    {view.prefs.skipped === release.version ? t("Restore reminders") : t("Skip this version")}
                  </button>
                )}
                {downloading ? (
                  <button
                    key="cancel"
                    className="settingsButton"
                    disabled={busy === "cancelling"}
                    onClick={() => void center.cancel()}
                  >
                    {busy === "cancelling" ? t("Cancelling…") : t("Cancel")}
                  </button>
                ) : item.ready ? (
                  <>
                    <button
                      key="reveal"
                      className="settingsButton"
                      disabled={!!busy}
                      onClick={() => void center.open(true)}
                    >
                      <FolderOpen aria-hidden="true" />
                      {t("Show in folder")}
                    </button>
                    {installable && !view.plan && (
                      <div className="updateChoices">
                        {methods.map((method) => (
                          <button key={method}
                            className={method === view.prefs.method ? "primary" : "settingsButton"}
                            disabled={!!busy}
                            onClick={() => center.apply(method)}
                            title={method === "later"
                              ? t("Hide the sidebar reminder for 24 hours. You can still check manually.")
                              : undefined}
                          >
                            {optionLabel(method)}
                          </button>
                        ))}
                      </div>
                    )}
                    {!installable && !view.plan && (
                      <button className="settingsButton" disabled={!!busy}
                        title={t("Hide the sidebar reminder for 24 hours. You can still check manually.")}
                        onClick={() => center.apply("later")}>
                        {optionLabel("later")}
                      </button>
                    )}
                    {canOpen && (
                      <button
                        key="open"
                        className="primary"
                        disabled={!!busy}
                        onClick={() => void center.open(false)}
                      >
                        {item.format === "dmg" ? t("Open disk image…") : t("Open installer…")}
                      </button>
                    )}
                  </>
                ) : (
                  <button
                    key="download"
                    className="primary"
                    disabled={!!busy}
                    onClick={() => void center.download()}
                  >
                    {t("Download update")}
                  </button>
                )}
              </div>
            </>
          ) : (
            <small className="updateGuidance">
              {t("This release has no package for your system and processor.")}
            </small>
          )}
        </div>
      )}
      {view.error && (
        <p role="alert" className="updateError">
          {t(view.error)}
        </p>
      )}
    </>
  )
}
