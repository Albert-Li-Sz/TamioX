import { Channel } from "@tauri-apps/api/core"
import { ChevronRight, CircleArrowDown, ExternalLink, FolderOpen } from "lucide-react"
import { useEffect, useState, useSyncExternalStore } from "react"
import { call, desktop, language, openUrl, t } from "./api"
import { bytes } from "./model"
import { createUpdateCenter, selectedPackage } from "./updateState"
import "./updates.css"

const center = createUpdateCenter(
  {
    status: () => call("update_status"),
    check: () => call("check_for_updates"),
    download: (name, progress) => call("download_update", { name, progress: new Channel(progress) }),
    cancel: () => call("cancel_update"),
    open: (name, reveal) => call("open_update", { name, reveal }),
  },
  localStorage,
)

export function useUpdateChecks(enabled = true) {
  useEffect(() => {
    if (!enabled || !desktop) return
    const scheduled = () => void center.check(true)
    scheduled()
    const timer = window.setInterval(scheduled, 15 * 60_000)
    window.addEventListener("focus", scheduled)
    return () => {
      window.clearInterval(timer)
      window.removeEventListener("focus", scheduled)
    }
  }, [enabled])
}

function scrollToUpdates() {
  requestAnimationFrame(() => {
    document.getElementById("update-settings")?.closest(".settingsGroup")?.scrollIntoView({ block: "start" })
  })
}

export function checkForUpdates() {
  scrollToUpdates()
  return center.check()
}

export function UpdateNotice({ onOpen }: { onOpen: () => void }) {
  const { release, current, prefs } = useSyncExternalStore(center.subscribe, center.snapshot)
  const version = release?.version || (current && prefs.offered)
  if (!version) return null
  return (
    <button
      className="updateNotice"
      title={t("Show what’s new and update")}
      onClick={() => {
        onOpen()
        if (release) scrollToUpdates()
        else void checkForUpdates()
      }}
    >
      <CircleArrowDown aria-hidden="true" />
      <span>
        {t("New version available")}
        <small>TamioX {version}</small>
      </span>
    </button>
  )
}

const formats = { deb: "DEB", appimage: "AppImage", msi: "MSI", dmg: "DMG" }

export function Updates() {
  const view = useSyncExternalStore(center.subscribe, center.snapshot)
  const { automatic, prefs, busy, received, release } = view
  const [linkError, setLinkError] = useState(false)
  const item = selectedPackage(view)
  const canOpen = item?.format === "msi" || item?.format === "dmg"
  const downloading = busy === "downloading" || busy === "cancelling"
  const last =
    prefs.last && prefs.current === view.current
      ? t("Last checked") +
        " " +
        new Date(prefs.last).toLocaleString(language === "zh" ? "zh-CN" : "en", {
          dateStyle: "medium",
          timeStyle: "short",
        })
      : t("Not checked yet.")
  const checkLabel = t("Check for updates automatically")
  const downloadLabel = t("Download updates automatically")
  return (
    <>
      <div className="settingsRow" id="update-settings">
        <div className="settingsCopy">
          {checkLabel}
          <small>
            {automatic
              ? t("Once a day. New versions appear at the bottom of the sidebar.")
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
          {downloadLabel}
          <small>{t("Download the package in the background. You choose when to install it.")}</small>
        </div>
        <input
          className="settingsSwitch"
          type="checkbox"
          role="switch"
          aria-label={downloadLabel}
          disabled={!automatic || !prefs.checks}
          checked={automatic && prefs.checks && prefs.downloads}
          onChange={(e) => center.setDownloads(e.target.checked)}
        />
      </div>
      <div className="settingsRow">
        <div className="settingsCopy">
          {t("Check now")}
          <small role="status">
            {!desktop ? t("Open the desktop app to use this feature.") : last}
            {view.upToDate && " · " + t("TamioX is up to date.")}
          </small>
          {!release && view.current && prefs.offered && (
            <small>
              {t("New version available")} · TamioX {prefs.offered}
            </small>
          )}
        </div>
        <button className="settingsButton" disabled={!desktop || !!busy} onClick={() => void center.check()}>
          {busy === "checking" ? t("Checking…") : t("Check for Updates…")}
        </button>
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
          {release.notes && (
            <div className="updateNotes" tabIndex={0} dir="auto">
              {release.notes}
            </div>
          )}
          {item ? (
            <>
              <div className="updatePackage">
                {release.packages.length > 1 && (
                  <select
                    aria-label={t("Package format")}
                    disabled={!!busy}
                    value={item.format}
                    onChange={(e) => center.choose(e.target.value)}
                  >
                    {release.packages.map((p) => (
                      <option key={p.format} value={p.format}>
                        {formats[p.format]}
                      </option>
                    ))}
                  </select>
                )}
                <span>
                  {item.name} · {bytes(item.size)}
                </span>
              </div>
              <details className="updateChecksum">
                <summary>
                  <ChevronRight aria-hidden="true" />
                  {item.ready ? t("SHA-256 verified") : t("Expected SHA-256")}
                </summary>
                <code>{item.sha256}</code>
              </details>
              {item.ready && (
                <small className="updateGuidance">
                  {t("The checksum confirms file integrity. It does not verify the publisher’s signature.")}
                  {item.format === "appimage" &&
                    " " +
                      t(
                        "Move the AppImage to a permanent folder and grant execute permission before opening it.",
                      )}
                  {item.format === "deb" &&
                    " " + t("Open the DEB in your system package manager to install it.")}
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
              <div className="settingsActions">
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
