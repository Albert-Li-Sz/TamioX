import { useEffect, useRef, useState, type FormEvent } from "react"
import { CircleCheck, FileInput, LoaderCircle } from "lucide-react"
import { call, edit, t } from "./api"
import { Modal } from "./Editor"
import { parseConfig, type Catalog } from "./model"

const sources = { local: "Tamio on this Mac", sync: "Tamio sync file", ssh: "SSH Config" }
type Source = keyof typeof sources
type Counts = {
  hosts: number
  identities: number
  snippets: number
  forwards: number
  duplicates: number
  skipped: number
  skippedProxy: number
  skippedAuth: number
  pendingAuth: number
  disabledStartup: number
}
type ImportProps = { catalog: Catalog; done: (c: Catalog) => void; close: () => void }

function cancel(token: string) {
  if (token) void call("tamio_cancel", { token }).catch(() => {})
}

function Summary({ counts, complete, source }: { counts: Counts; complete: boolean; source: Source }) {
  const rows = [
    ["Servers", counts.hosts],
    ["Identities", counts.identities],
    ["Snippets", counts.snippets],
    ["Port forwards", counts.forwards],
  ] as const
  const notes = [
    ["Duplicates kept unchanged", counts.duplicates],
    ["Skipped records", counts.skipped],
    ["Servers that require a proxy", counts.skippedProxy],
    ["Unsupported authentication", counts.skippedAuth],
    ["Servers that need authentication setup", counts.pendingAuth],
    ["Servers with startup snippets disabled", counts.disabledStartup],
  ] as const
  return (
    <>
      <div className="inline" role="status">
        {complete ? <CircleCheck className="accent" /> : <FileInput className="accent" />}
        <strong>
          {t(complete ? "Import complete" : rows.some(([, n]) => n) ? "Ready to import" : "No new records")}
        </strong>
        <span className="grow" />
        <small>{t(sources[source])}</small>
      </div>
      <dl className="importCounts">
        {rows.map(([name, n]) => (
          <div key={name}>
            <dt>{t(name)}</dt>
            <dd>{n}</dd>
          </div>
        ))}
      </dl>
      {notes.some(([, n]) => n > 0) && (
        <dl className="importNotes">
          {notes.map(([name, n]) =>
            n > 0 ? (
              <div key={name}>
                <dt>{t(name)}</dt>
                <dd>{n}</dd>
              </div>
            ) : null,
          )}
        </dl>
      )}
      <p>{t("Existing entries stay unchanged. Host trust and automatic startup commands are not imported.")}</p>
    </>
  )
}

export function Import({ catalog, close, done }: ImportProps) {
  const [local, setLocal] = useState<boolean>()
  const [choice, setChoice] = useState<Source>()
  const source = choice ?? (local ? "local" : "sync")
  const [text, setText] = useState(""),
    [path, setPath] = useState("")
  const passphrase = useRef<HTMLInputElement>(null)
  const [counts, setCounts] = useState<Counts>()
  const [complete, setComplete] = useState(false)
  const [busy, setBusy] = useState<"preview" | "commit">()
  const [error, setError] = useState("")
  const pending = useRef("")
  const mounted = useRef(false)

  useEffect(() => {
    mounted.current = true
    void call<boolean>("tamio_local_available")
      .then(setLocal)
      .catch(() => setLocal(false))
    return () => {
      mounted.current = false
      cancel(pending.current)
    }
  }, [])

  const hosts = source === "ssh" ? parseConfig(text, catalog.hosts) : []
  const total = counts ? counts.hosts + counts.identities + counts.snippets + counts.forwards : hosts.length

  function reset() {
    cancel(pending.current)
    pending.current = ""
    setCounts(undefined)
    setError("")
  }

  async function preview() {
    setBusy("preview")
    const request = call<Counts & { token: string }>("tamio_preview", {
      source,
      path: source === "sync" ? path : "",
      password: passphrase.current?.value ?? "",
    })
    if (passphrase.current) passphrase.current.value = ""
    const { token, ...summary } = await request
    // A Keychain prompt can finish after the user dismissed the sheet.
    if (!mounted.current) return cancel(token)
    pending.current = token
    setCounts(summary)
  }

  async function submit(e: FormEvent) {
    e.preventDefault()
    if (busy || complete || local === undefined) return
    setError("")
    try {
      if (source === "ssh") {
        if (!hosts.length) return
        setBusy("commit")
        done(await edit("import", hosts))
        close()
      } else if (!counts) {
        await preview()
      } else if (total) {
        setBusy("commit")
        const updated = await call<Catalog>("tamio_commit", { token: pending.current })
        pending.current = ""
        done(updated)
        setComplete(true)
      }
    } catch (e) {
      if (counts) reset()
      setError(t(String(e)))
    } finally {
      setBusy(undefined)
    }
  }

  const previewing = source !== "ssh" && !counts
  const finished = complete || (counts && !total)
  return (
    <Modal wide title={t("Import")} close={busy === "commit" ? undefined : close}>
      <form onSubmit={submit} autoComplete="off">
        <div className="sheetBody importBody">
          {local === undefined ? (
            <p role="status">{t("Loading…")}</p>
          ) : counts ? (
            <Summary counts={counts} complete={complete} source={source} />
          ) : (
            <>
              <div className="segments" role="group" aria-label={t("Import source")}>
                {(Object.keys(sources) as Source[]).map((key) =>
                  key !== "local" || local ? (
                    <button
                      type="button"
                      key={key}
                      className={source === key ? "active" : ""}
                      aria-pressed={source === key}
                      disabled={!!busy}
                      onClick={() => {
                        setChoice(key)
                        setError("")
                      }}
                    >
                      {t(sources[key])}
                    </button>
                  ) : null,
                )}
              </div>
              {source === "local" ? (
                <p>
                  {t(
                    "Preview records from Tamio on this Mac. macOS may ask for Keychain access. The original data stays unchanged.",
                  )}
                </p>
              ) : source === "sync" ? (
                <>
                  {!local && (
                    <p>
                      {t(
                        "For most transfers, import on your Mac first. Then use Encrypted backups in TamioX Settings to move your records here.",
                      )}
                    </p>
                  )}
                  <p>
                    {t("Use this option only if you already have Tamio’s encrypted sync file and its passphrase.")}
                  </p>
                  <fieldset disabled={!!busy}>
                    <label>
                      {t("Sync file path")}
                      <input
                        required
                        value={path}
                        spellCheck={false}
                        autoCapitalize="none"
                        placeholder={t("Absolute file path")}
                        onChange={(e) => setPath(e.target.value)}
                      />
                    </label>
                    <label>
                      {t("Sync passphrase")}
                      <input required ref={passphrase} type="password" autoComplete="off" />
                    </label>
                  </fieldset>
                </>
              ) : (
                <>
                  <p>
                    {t(
                      "Paste simple Host blocks. Only explicit addresses, usernames and ports are imported. Review each server before connecting with your SSH agent.",
                    )}
                  </p>
                  <textarea
                    rows={9}
                    aria-label={t("SSH Config")}
                    value={text}
                    disabled={!!busy}
                    onChange={(e) => setText(e.target.value)}
                    placeholder={"Host example\n  HostName example.org\n  User root\n  Port 22"}
                  />
                  {hosts.map((h) => (
                    <div key={h.id}>
                      {h.name} · {h.username}@{h.address} · {h.port}
                    </div>
                  ))}
                </>
              )}
            </>
          )}
          {error && (
            <p role="alert" className="error">
              {error}
            </p>
          )}
        </div>
        <footer>
          {!finished && (
            <button type="button" disabled={busy === "commit"} onClick={close}>
              {t("Cancel")}
            </button>
          )}
          <span className="grow" />
          {counts && !complete && (
            <button type="button" disabled={!!busy} onClick={reset}>
              {t("Back")}
            </button>
          )}
          {finished ? (
            <button type="button" className="primary" onClick={close}>
              {t("Done")}
            </button>
          ) : (
            <button
              className="primary"
              disabled={!!busy || local === undefined || (source === "ssh" && !hosts.length)}
            >
              {busy && <LoaderCircle className="spin" />}
              {previewing ? t("Preview") : `${t("Import")} (${total})`}
            </button>
          )}
        </footer>
      </form>
    </Modal>
  )
}
