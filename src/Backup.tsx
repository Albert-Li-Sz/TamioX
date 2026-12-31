import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react"
import { CircleCheck, LoaderCircle } from "lucide-react"
import { call, choosePath, language, t } from "./api"
import { Modal } from "./EditorFrame"
import { PassphraseFields, takePassphrase } from "./Passphrase"
import { backupChoices, backupScope, type BackupPreview } from "./backupModel"
import { bytes, type Catalog } from "./model"

type BackupResult = {
  catalog: Catalog | null
  review: {
    added: number
    replaced: number
    settings: number
    trusted: number
    activity: number
    skippedActivity: number
    audit: number
    skippedAudit: number
    pendingAuth: number
    disabledStartup: number
    skippedForwards: number
    pendingLocal?: number
    disabledAutomatic?: number
  }
}

function backupError(error: unknown, restore: boolean) {
  const message = error instanceof Error ? error.message : String(error)
  if (message === t("Open the desktop app to use this feature.")) return message
  if (message === "Could not unlock vault. Check the key and file." && restore)
    return t("Incorrect backup passphrase or damaged file.")
  if (/file exists|already exists|os error (17|80|183)\)/i.test(message) && !restore)
    return t("That file already exists. Choose a new filename.")
  if (/no such file|cannot find|os error (2|3)\)/i.test(message))
    return t("File or folder not found. Check the backup path.")
  if (/permission denied|access is denied|os error (5|13)\)/i.test(message))
    return t("Access denied. Check the file and folder permissions.")
  if (/no space left|os error (28|112)\)/i.test(message))
    return t("There is not enough disk space to save the backup.")
  if (/is a directory|os error 21\)/i.test(message)) return t("Select a backup file inside this folder.")
  // Native errors can contain data from the input file. Show only known messages.
  if (
    [
      "Enter an absolute backup file path",
      "Use at least 12 characters.",
      "The passphrases do not match.",
      "Invalid desktop backup",
      "Incorrect backup passphrase or damaged file.",
      "There is not enough room for this audit history. Restore without audit records or increase the audit limit.",
      "Truncated vault",
      "Backup too large",
      "Database unavailable",
      "Backup preview expired. Review the backup again.",
      "Your vault changed. Review the backup again.",
      "Your saved data changed. Preview the import again.",
      "Known hosts changed. Review them again.",
      "Choose data to restore to the new vault.",
      "There is not enough room for this activity. Restore without activity.",
      "Could not create a new vault. Check your system keyring and available disk space.",
      "Remove this server’s port forwards first",
      "Preferences are too large.",
      "Unlock your system keyring to open TamioX. The database was left untouched.",
    ].includes(message)
  )
    return t(message)
  return t(
    restore
      ? "Could not restore the backup. Check the file and its format."
      : "Could not export the backup. Check the destination and try again.",
  )
}

type BackupProps = { update: (c: Catalog) => void }

export function TemporaryVaultNotice({ catalog }: { catalog: Catalog & { temporary?: boolean } }) {
  if (!catalog.temporary) return null
  return (
    <div role="status" className="error">
      {t("Temporary vault. Sync is off. Export a backup before quitting or your changes will be lost.")}
    </div>
  )
}

export function VaultRecovery({ reload }: { reload: () => void }) {
  const [mode, setMode] = useState<"temporary" | "restore">()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState("")
  const close = () => {
    setError("")
    setMode(undefined)
  }
  async function temporary() {
    if (busy) return
    setBusy(true)
    try {
      await call("temporary_vault", { confirmed: true })
      reload()
    } catch {
      setError(t("Could not start temporary mode. Retry opening the vault."))
    } finally {
      setBusy(false)
    }
  }
  return (
    <>
      <button onClick={() => setMode("restore")}>{t("Restore to a new vault…")}</button>
      <button onClick={() => setMode("temporary")}>{t("Use a temporary vault…")}</button>
      {mode === "restore" && <BackupDialog restore recovery update={reload} close={close} />}
      {mode === "temporary" && (
        <Modal title={t("Use a temporary vault?")} close={busy ? undefined : close}>
          <div className="sheetBody">
            <p>{t("Start with an empty vault in memory. The saved database stays untouched. Sync is off and all changes disappear when you quit unless you export a backup.")}</p>
            {error && <p role="alert" className="syncError">{error}</p>}
          </div>
          <footer>
            <button type="button" className="border" disabled={busy} onClick={close}>
              {t("Cancel")}
            </button>
            <button disabled={busy} className="primary" onClick={temporary}>{t("Start temporary mode")}</button>
          </footer>
        </Modal>
      )}
    </>
  )
}

export function Backup({ update }: BackupProps) {
  const [mode, setMode] = useState<"restore" | "export">()
  return (
    <>
      <div className="settingsRow">
        <div className="settingsCopy">
          {t("TamioX backup")}
          <small>
            {t("Back up your connections and credentials. Optionally include settings, trusted host keys, activity and MCP audit records.")}
          </small>
        </div>
        <div className="settingsActions">
          <button className="settingsButton" onClick={() => setMode("restore")}>
            {t("Restore…")}
          </button>
          <button className="settingsButton" onClick={() => setMode("export")}>
            {t("Export…")}
          </button>
        </div>
      </div>
      {mode && <BackupDialog restore={mode === "restore"} update={update} close={() => setMode(undefined)} />}
    </>
  )
}

function Option({ name, value, required, children }: {
  name: string
  value?: string
  required?: boolean
  children: ReactNode
}) {
  return (
    <label className="inline">
      <input type="checkbox" name={name} value={value} required={required} />
      <span className="syncPath">{children}</span>
    </label>
  )
}

function ReviewBackup({ preview }: { preview: BackupPreview }) {
  return (
    <>
      <strong>{t("Missing records to restore")} · {preview.added}</strong>
      <p>{t("Review the backup within five minutes. Local permissions, automatic login and sync credentials stay on this device.")}</p>
      {preview.temporary && <p className="syncWarning">{t("Temporary vault. Sync is off. Export a backup before quitting or your changes will be lost.")}</p>}
      {preview.newVault && <p className="syncWarning">{t("TamioX will open a new database with a new system key. The previous database and its key will stay in place.")}</p>}
      {preview.conflicts.length > 0 && (
        <>
          <strong>{t("Replace selected local records")}</strong>
          <p>{t("Leave a row unchecked to keep the local version. Replacing a record can change its saved credentials. Linked servers may need authentication or startup snippets set up again.")}</p>
          {preview.conflicts.map(({ kind, id, before, after }) => (
            <Option key={id} name="replace" value={id}>
              {t(kind)} · <bdi>{before}</bdi> → <bdi>{after}</bdi> · {id.slice(0, 8)}
            </Option>
          ))}
        </>
      )}
      {preview.settings > 0 && (
        <Option name="settings">{t("Apply saved preferences and replace matching settings")}</Option>
      )}
      {preview.activity > 0 && (
        <Option name="activity">{t("Add missing activity, including commands and output")} · {preview.activity}</Option>
      )}
      {preview.audit && preview.audit.count > 0 && (
        <>
          <Option name="audit">
            {t("Import MCP audit records")} · {preview.audit.count} · {bytes(preview.audit.bytes)}
            <br />
            {new Date(preview.audit.from).toLocaleString(language)} – {new Date(preview.audit.to).toLocaleString(language)}
            {preview.audit.devices.length > 0 && (
              <>
                <br />
                {t("Source devices")} · <bdi>{preview.audit.devices.join(", ")}{preview.audit.moreDevices && "…"}</bdi>
              </>
            )}
          </Option>
          <p>{t("Historical approvals grant no permissions. Duplicate or expired records are skipped. Expired output is removed according to the destination vault’s retention settings.")}</p>
        </>
      )}
      {preview.startup > 0 && (
        <Option name="startup">{t("Allow matching startup snippets to run on login for restored servers")} · {preview.startup}</Option>
      )}
      {Object.keys(preview.known).length > 0 && (
        <>
          <strong>{t("Verify each host key independently before trusting it")}</strong>
          <p>{t("Trusting a key allows connections to that address without another fingerprint prompt.")}</p>
          {Object.entries(preview.known).map(([host, pin]) => (
            <Option key={host} name="trust" value={host}>
              <bdi>{host}</bdi><br /><code>{pin}</code>
            </Option>
          ))}
        </>
      )}
      {preview.skippedKeys > 0 && <p>{t("Existing host keys kept")} · {preview.skippedKeys}</p>}
      <Option name="confirmed" required>
        {t(preview.newVault ? "I trust this backup and want to switch to the new vault." : "I trust this backup and confirm the selected changes.")}
      </Option>
    </>
  )
}

function BackupDialog({ restore, update, close, recovery = false }: BackupProps & { restore: boolean; recovery?: boolean; close: () => void }) {
  const [path, setPath] = useState("")
  const [error, setError] = useState("")
  const [busy, setBusy] = useState<"browse" | "submit">()
  const [review, setReview] = useState<BackupResult["review"]>()
  const [preview, setPreview] = useState<BackupPreview>()
  const pending = useRef<string | undefined>(undefined)
  const [recovered, setRecovered] = useState<Catalog>()
  const [exported, setExported] = useState(false)
  const done = !!review || exported
  const title = t(restore ? "Restore encrypted backup" : "Export encrypted backup")
  useEffect(() => () => {
    const token = pending.current
    if (token) void call("restore_backup", { token, choices: null }).catch(() => {})
  }, [])
  const finish = () => {
    close()
    if (recovered) update(recovered)
  }

  async function browse() {
    setBusy("browse")
    setError("")
    try {
      const selected = await choosePath(restore ? "file" : "save", {
        title,
        defaultPath:
          path || (restore ? undefined : "TamioX-" + new Date().toISOString().slice(0, 10) + ".backup"),
      })
      if (selected) setPath(selected)
    } catch {
      setError(t("Could not open the file picker. Enter the full path instead."))
    } finally {
      setBusy(undefined)
    }
  }

  async function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault()
    if (busy || done || !path) return
    setError("")
    try {
      setBusy("submit")
      if (preview) {
        const choices = backupChoices(preview, new FormData(e.currentTarget))
        if (!choices.confirmed) return
        pending.current = undefined
        const result = await call<BackupResult>("restore_backup", { token: preview.token, choices })
        if (result.catalog) {
          if (recovery) setRecovered(result.catalog)
          else update(result.catalog)
        }
        setReview(result.review)
        setPreview(undefined)
      } else {
        const password = takePassphrase(e.currentTarget)
        const scope = backupScope(new FormData(e.currentTarget))
        const result = await call<BackupPreview | null>("backup", { path, password, import: restore, scope, newVault: recovery })
        if (result) {
          pending.current = result.token
          setPreview(result)
        } else if (!restore) setExported(true)
        else throw new Error("Invalid desktop backup")
      }
    } catch (e) {
      setPreview(undefined)
      setError(backupError(e, restore))
    } finally {
      setBusy(undefined)
    }
  }

  const changed = review && (review.added || review.replaced || review.settings || review.trusted || review.activity || review.audit)
  const notes = [
    ["Records added", review?.added],
    ["Records replaced", review?.replaced],
    ["Settings applied", review?.settings],
    ["Host keys trusted", review?.trusted],
    ["Activity steps added", review?.activity],
    ["Activity steps skipped", review?.skippedActivity],
    ["MCP audit records imported", review?.audit],
    ["Duplicate or expired audit records skipped", review?.skippedAudit],
    ["Servers that need authentication setup", review?.pendingAuth],
    ["Servers that need local approval", review?.pendingLocal],
    ["Identities with automatic login disabled", review?.disabledAutomatic],
    ["Servers with startup snippets disabled", review?.disabledStartup],
    ["Port forwards skipped because the server changed or is missing", review?.skippedForwards],
  ] as const

  return (
    <Modal wide title={title} close={busy ? undefined : finish}>
      <form onSubmit={submit} autoComplete="off" className="syncForm">
        <div className="sheetBody" inert={!!busy} key={done ? "done" : preview ? "review" : "input"}>
          {done ? (
            <>
              <div className="inline" role="status">
                <CircleCheck className="accent" />
                <strong>{t(exported ? "Backup exported" : changed ? "Backup restored" : "No changes were made.")}</strong>
              </div>
              <bdi className="syncPath">{path}</bdi>
              {restore && notes.some(([, n]) => n) && (
                <>
                  <dl className="importNotes">
                    {notes.map(([label, n]) =>
                      n ? (
                        <div key={label}>
                          <dt>{t(label)}</dt>
                          <dd>{n}</dd>
                        </div>
                      ) : null,
                    )}
                  </dl>
                  <p>
                    {t(
                      "Review the affected servers and identities before connecting. Edit each one to approve trusted settings on this device.",
                    )}
                  </p>
                </>
              )}
            </>
          ) : preview ? (
            <>
              <bdi className="syncPath">{path}</bdi>
              <ReviewBackup preview={preview} />
            </>
          ) : (
            <>
              <p>
                {t(
                  restore
                    ? "Open a trusted backup to review changes. Nothing is saved until you confirm."
                    : "The backup includes saved credentials. Choose a new file and keep the passphrase somewhere safe. You need it to restore this backup.",
                )}
              </p>
              <div className="field syncFields">
                <span>{t("Backup file path")}</span>
                <div className="inline">
                  <input
                    required
                    className="grow"
                    aria-label={t("Backup file path")}
                    disabled={!!busy}
                    value={path}
                    title={path}
                    autoComplete="off"
                    autoCapitalize="none"
                    spellCheck={false}
                    onChange={(e) => setPath(e.target.value)}
                    placeholder={t("Absolute file path")}
                  />
                  <button type="button" className="border" disabled={!!busy} onClick={browse}>
                    {t("Browse…")}
                  </button>
                </div>
              </div>
              <PassphraseFields create={!restore} disabled={!!busy} />
              {!restore && (
                <>
                  <Option name="settings">{t("Include app and terminal preferences, excluding shortcuts and device permissions")}</Option>
                  <Option name="known">{t("Include trusted host keys for individual review")}</Option>
                  <Option name="activity">{t("Include completed activity. Commands and output may contain sensitive data.")}</Option>
                  <Option name="audit">
                    {t("Include completed MCP audit records with approval history and full redacted output.")}
                    <br />
                    {t("This may create a large backup that older versions cannot read.")}
                  </Option>
                </>
              )}
              {error && (
                <p className="syncError" role="alert">
                  {error}
                </p>
              )}
            </>
          )}
        </div>
        <footer>
          {!done && (
            <button type="button" className="border" disabled={!!busy} onClick={finish}>
              {t("Cancel")}
            </button>
          )}
          <span className="grow" />
          {done ? (
            <button type="button" className="primary" onClick={finish}>
              {t("Done")}
            </button>
          ) : (
            <button className="primary" disabled={!!busy}>
              {busy === "submit" && <LoaderCircle className="spin" />}
              {t(!restore ? "Export" : !preview ? "Review backup" : recovery ? "Create and open vault" : "Restore")}
            </button>
          )}
        </footer>
      </form>
    </Modal>
  )
}
