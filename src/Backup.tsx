import { useState } from "react"
import { call, t } from "./api"
import type { Catalog } from "./model"
export function Backup({ update }: { update: (c: Catalog) => void }) {
  const [path, file] = useState(""),
    [password, passwordChanged] = useState("")
  const [message, status] = useState(""),
    [busy, loading] = useState(false)
  async function save(restore: boolean) {
    loading(true)
    status(t("Loading…"))
    try {
      const result = await call<Catalog>("backup", { path, password, import: restore })
      if (restore) update(result)
      passwordChanged("")
      status(t("Complete"))
    } catch (e) {
      status(String(e))
    } finally {
      loading(false)
    }
  }
  const disabled = !path || Array.from(password).length < 12 || busy
  return (
    <>
      <h2>{t("Encrypted backups")}</h2>
      <div className="card preferences">
        <p>
          {t(
            "Save to a new file or restore missing entries from a trusted backup. Existing entries and trusted keys are kept.",
          )}
        </p>
        <label>
          {t("Backup file path")}
          <input
            value={path}
            size={42}
            onChange={(e) => file(e.target.value)}
            placeholder="/path/to/tamiox.backup"
          />
        </label>
        <label>
          {t("Passphrase")}
          <input
            type="password"
            size={42}
            value={password}
            autoComplete="new-password"
            onChange={(e) => passwordChanged(e.target.value)}
            placeholder={t("Use at least 12 characters.")}
          />
        </label>
        <div className="inline">
          <small>{message}</small>
          <span className="grow" />
          <button className="border" disabled={disabled} onClick={() => save(true)}>
            {t("Restore")}
          </button>
          <button className="primary" disabled={disabled} onClick={() => save(false)}>
            {t("Export")}
          </button>
        </div>
      </div>
    </>
  )
}
