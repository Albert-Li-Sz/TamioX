import { useState, type FormEvent } from "react"
import { CircleCheck, LoaderCircle } from "lucide-react"
import { call, choosePath, t } from "./api"
import { Modal } from "./EditorFrame"
import { PassphraseFields, takePassphrase } from "./Passphrase"
import type { Catalog } from "./model"

type BackupResult = {
  catalog: Catalog | null
  review: {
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
      "Truncated vault",
      "Backup too large",
      "Database unavailable",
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

export function Backup({ update }: BackupProps) {
  const [mode, setMode] = useState<"restore" | "export">()
  return (
    <>
      <div className="settingsRow">
        <div className="settingsCopy">
          {t("TamioX backup")}
          <small>
            {t("Save servers, identities, snippets and port forwards, or restore missing records.")}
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

function BackupDialog({ restore, update, close }: BackupProps & { restore: boolean; close: () => void }) {
  const [path, setPath] = useState("")
  const [error, setError] = useState("")
  const [busy, setBusy] = useState<"browse" | "submit">()
  const [review, setReview] = useState<BackupResult["review"]>()
  const title = t(restore ? "Restore encrypted backup" : "Export encrypted backup")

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
    if (busy || review || !path) return
    setError("")
    try {
      const password = takePassphrase(e.currentTarget)
      setBusy("submit")
      const result = await call<BackupResult>("backup", { path, password, import: restore })
      if (result.catalog) update(result.catalog)
      setReview(result.review)
    } catch (e) {
      setError(backupError(e, restore))
    } finally {
      setBusy(undefined)
    }
  }

  const notes = [
    ["Servers that need authentication setup", review?.pendingAuth],
    ["Servers that need local approval", review?.pendingLocal],
    ["Identities with automatic login disabled", review?.disabledAutomatic],
    ["Servers with startup snippets disabled", review?.disabledStartup],
    ["Port forwards skipped because the server changed or is missing", review?.skippedForwards],
  ] as const

  return (
    <Modal wide title={title} close={busy ? undefined : close}>
      <form onSubmit={submit} autoComplete="off" className="syncForm">
        <div className="sheetBody">
          {review ? (
            <>
              <div className="inline" role="status">
                <CircleCheck className="accent" />
                <strong>{t(restore ? "Backup restored" : "Backup exported")}</strong>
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
          ) : (
            <>
              <p>
                {t(
                  restore
                    ? "Restore only from a trusted file. Existing records and trusted host keys stay unchanged. Review startup snippets before connecting."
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
              {error && (
                <p className="syncError" role="alert">
                  {error}
                </p>
              )}
            </>
          )}
        </div>
        <footer>
          {!review && (
            <button type="button" disabled={!!busy} onClick={close}>
              {t("Cancel")}
            </button>
          )}
          <span className="grow" />
          {review ? (
            <button type="button" className="primary" onClick={close}>
              {t("Done")}
            </button>
          ) : (
            <button className="primary" disabled={!!busy}>
              {busy === "submit" && <LoaderCircle className="spin" />}
              {t(restore ? "Restore" : "Export")}
            </button>
          )}
        </footer>
      </form>
    </Modal>
  )
}
