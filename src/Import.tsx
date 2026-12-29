import { useEffect, useRef, useState, type FormEvent } from "react"
import { ChevronRight, CircleCheck, FileInput, LoaderCircle } from "lucide-react"
import { call, t } from "./api"
import { Modal } from "./Editor"
import {
  defaultSSHPath,
  initialChoice,
  PickFile,
  ready,
  selections,
  SSHInput,
  SSHReview,
  type Choice,
  type Scan,
  type SSHSource,
} from "./OpenSSHImport"
import type { Catalog } from "./model"
import "./Import.css"

const sources = { local: "Tamio on this Mac", sync: "Tamio sync file", ssh: "SSH Config" }
type Source = keyof typeof sources
type Counts = {
  hosts: number
  updated: number
  identities: number
  snippets: number
  forwards: number
  duplicates: number
  skipped: number
  skippedProxy: number
  skippedAuth: number
  skippedLegacyTrust: number
  pendingAuth: number
  disabledStartup: number
  disabledAutomatic: number
  pinned: number
  autoAuth: number
  proxies: number
  customAgents: number
  legacy: boolean
  needsReview: boolean
  knownHosts: Record<string, string>
  activity: number
  preferences: Record<string, unknown>
}
type Preview = Counts & { token: string }
type ImportProps = { catalog: Catalog; done: (c: Catalog) => void; close: () => void }
const optional = {
  preferences: "Appearance, terminal display and connection settings still at defaults",
  activity: "Activity summaries and outcomes without command details or output",
  knownHosts: "Verified host fingerprints for matching servers",
}
const initialOptions = { allowLegacy: false, knownHosts: false, preferences: false, activity: false }

function cancel(token: string) {
  if (token) void call("tamio_cancel", { token }).catch(() => {})
}

function records(counts: Counts) {
  return (
    counts.hosts +
    counts.identities +
    counts.snippets +
    counts.forwards +
    (counts.updated || 0) +
    Object.keys(counts.knownHosts ?? {}).length +
    Object.keys(counts.preferences ?? {}).length +
    (counts.activity || 0)
  )
}

function Summary({ counts, complete, source }: { counts: Counts; complete: boolean; source: Source }) {
  const pins = Object.entries(counts.knownHosts ?? {})
  const preferences = Object.entries(counts.preferences ?? {})
  const rows = [
    ["Servers", counts.hosts],
    ["Identities", counts.identities],
    ["Snippets", counts.snippets],
    ["Port forwards", counts.forwards],
    [complete ? "Servers replaced" : "Servers to replace", counts.updated],
    ["Known Hosts", pins.length],
    ["Settings", preferences.length],
    ["Activity", counts.activity],
  ] as const
  const notes = [
    ["Duplicates kept unchanged", counts.duplicates],
    ["Skipped records", counts.skipped],
    ["Unsupported proxy routes", counts.skippedProxy],
    ["Unsupported authentication", counts.skippedAuth],
    ["Legacy servers skipped because the address is already trusted", counts.skippedLegacyTrust],
    ["Servers that need authentication setup", counts.pendingAuth],
    ["Servers with startup snippets disabled", counts.disabledStartup],
    ["Servers with proxy commands", counts.proxies],
    ["Custom agent sockets", counts.customAgents],
    ["Servers with automatic login", counts.autoAuth],
    ["Identities excluded from automatic login", counts.disabledAutomatic],
    ["Pinned servers", counts.pinned],
  ] as const
  return (
    <>
      <div className="inline" role="status">
        {complete ? <CircleCheck className="accent" /> : <FileInput className="accent" />}
        <strong>
          {t(complete ? "Import complete" : records(counts) ? "Ready to import" : "No new records")}
        </strong>
        <span className="grow" />
        <small>{t(sources[source])}</small>
      </div>
      <dl className="importCounts">
        {rows.map(([name, n], i) =>
          i < 4 || n > 0 ? (
            <div key={name}>
              <dt>{t(name)}</dt>
              <dd>{n}</dd>
            </div>
          ) : null,
        )}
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
      {counts.legacy && (
        <p className="error">
          {t("These legacy records lack an integrity check. Import only data you trust.")}
        </p>
      )}
      {!!(counts.proxies || counts.customAgents || counts.autoAuth || counts.disabledAutomatic) && (
        <p>
          {t(
            "Edit imported servers and identities to approve proxy commands, custom agent sockets and automatic login on this device.",
          )}
        </p>
      )}
      {!!pins.length && !complete && (
        <section className="importList">
          <strong>{t("Verify each fingerprint with a trusted source before accepting.")}</strong>
          {pins.map(([endpoint, pin]) => (
            <code key={endpoint}>
              {endpoint}
              <br />
              {pin}
            </code>
          ))}
        </section>
      )}
      {!!preferences.length && !complete && (
        <section className="importList">
          <strong>{t("Settings to apply")}</strong>
          {preferences.map(([name, value]) => (
            <code key={name}>
              {name} = {String(value)}
            </code>
          ))}
        </section>
      )}
      <p>
        {t(
          source === "ssh"
            ? "Only selected servers and credentials are saved. Host keys and startup commands are excluded."
            : "Existing records, local permissions and startup commands stay unchanged.",
        )}
      </p>
    </>
  )
}

export function Import({ catalog, close, done }: ImportProps) {
  const [local, setLocal] = useState<boolean>()
  const [choice, setChoice] = useState<Source>()
  const source = choice ?? (local ? "local" : "sync")
  const [path, setPath] = useState("")
  const [options, setOptions] = useState(initialOptions)
  const [input, setInput] = useState<SSHSource>({ path: defaultSSHPath, text: "", system: false })
  const [scan, setScan] = useState<Scan>()
  const [approved, setApproved] = useState<string[]>([])
  const [choices, setChoices] = useState<Choice[]>([])
  const [reviewed, setReviewed] = useState(false)
  const [confirmed, setConfirmed] = useState(false)
  const passphrase = useRef<HTMLInputElement>(null)
  const [counts, setCounts] = useState<Counts>()
  const [complete, setComplete] = useState(false)
  const [busy, setBusy] = useState<"preview" | "commit">()
  const [error, setError] = useState("")
  const body = useRef<HTMLDivElement>(null)
  const pending = useRef("")
  const review = useRef("")
  const mounted = useRef(false)

  useEffect(() => {
    mounted.current = true
    void call<boolean>("tamio_local_available")
      .then(setLocal)
      .catch(() => setLocal(false))
    return () => {
      mounted.current = false
      cancel(pending.current)
      cancel(review.current)
    }
  }, [])
  useEffect(() => {
    if (body.current) body.current.scrollTop = 0
  }, [counts, scan, source, complete])
  useEffect(() => {
    if (error) body.current?.querySelector('[role="alert"]')?.scrollIntoView({ block: "nearest" })
  }, [error])

  const total = counts ? records(counts) : choices.filter((v) => v.selected).length
  const includes = !!scan?.includes.length
  const finished = complete || (counts && !total)
  const disabled =
    !!busy ||
    local === undefined ||
    (counts
      ? counts.needsReview && !confirmed
      : source !== "ssh"
        ? false
        : !scan
          ? !(input.path ?? input.text).trim()
          : !reviewed || (!includes && (!total || !scan.hosts.every((item, i) => ready(item, choices[i])))))

  function resetScan() {
    cancel(review.current)
    review.current = ""
    setScan(undefined)
    setChoices([])
    setApproved([])
    setReviewed(false)
  }

  function back() {
    if (counts) {
      cancel(pending.current)
      pending.current = ""
      setCounts(undefined)
      setConfirmed(false)
      setReviewed(false)
    } else {
      resetScan()
    }
    setError("")
  }

  async function scanConfig(config: SSHSource) {
    const paths = [...approved, ...(scan?.includes ?? [])]
    const result = await call<Scan>("openssh_scan", {
      ...config,
      text: config.path ? "" : config.text,
      approved: paths,
    })
    if (!mounted.current) return cancel(result.token)
    review.current = result.token
    setApproved(paths)
    setScan(result)
    setChoices(result.hosts.map(initialChoice))
    setReviewed(false)
  }

  async function resolveNative() {
    if (!scan?.nativeFiles?.length || scan.native || busy) return
    setError("")
    setReviewed(false)
    setBusy("preview")
    try {
      const result = await call<Scan>("openssh_resolve", { token: scan.token, trusted: true })
      if (!mounted.current) return cancel(result.token)
      review.current = result.token
      setScan(result)
      setChoices(result.hosts.map(initialChoice))
    } catch (reason) {
      resetScan()
      setError(t(String(reason)))
    } finally {
      setBusy(undefined)
    }
  }

  async function readPublic(index: number, hintIndex: number | null, path: string | null) {
    if (!scan || busy) return
    setError("")
    setReviewed(false)
    setBusy("preview")
    try {
      const result = await call<{ fingerprint: string; identities: string[] }>("openssh_public_key", {
        token: scan.token,
        alias: scan.hosts[index].alias,
        hintIndex,
        path,
        approved: true,
      })
      if (!mounted.current) return
      setChoices((old) =>
        old.map((choice, i) =>
          i === index
            ? {
                ...choice,
                agentKey: result.fingerprint,
                matchedIdentities: result.identities,
                useAllAgentKeys: false,
              }
            : choice,
        ),
      )
    } catch (reason) {
      setError(t(String(reason)))
    } finally {
      setBusy(undefined)
    }
  }

  async function useDefault() {
    const config = { ...input, path: defaultSSHPath }
    setInput(config)
    setBusy("preview")
    setError("")
    try {
      await scanConfig(config)
    } catch (reason) {
      setError(t(String(reason)))
    } finally {
      setBusy(undefined)
    }
  }

  async function preview(form: HTMLFormElement) {
    setBusy("preview")
    let request: Promise<Preview>
    if (source === "ssh") {
      if (!scan || includes) return scanConfig(input)
      request = call("openssh_preview", {
        token: scan.token,
        selections: selections(scan, choices, form, reviewed),
      })
    } else {
      request = call("tamio_preview", {
        source,
        path: source === "sync" ? path : "",
        password: passphrase.current?.value ?? "",
        options,
      })
      if (passphrase.current) passphrase.current.value = ""
    }
    const { token, ...summary } = await request
    // The system keychain dialog may finish after the import sheet closes.
    if (!mounted.current) return cancel(token)
    pending.current = token
    setConfirmed(false)
    setCounts(summary)
  }

  async function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault()
    if (disabled || finished) return
    setError("")
    try {
      if (!counts) {
        await preview(e.currentTarget)
      } else {
        setBusy("commit")
        const updated = await call<Catalog>("tamio_commit", { token: pending.current, reviewed: confirmed })
        pending.current = ""
        resetScan()
        done(updated)
        setComplete(true)
      }
    } catch (e) {
      if (counts) back()
      if (String(e).includes("expired") || String(e).includes("changed.")) resetScan()
      setError(t(String(e)))
    } finally {
      setBusy(undefined)
    }
  }

  return (
    <Modal wide title={t("Import")} close={busy === "commit" ? undefined : close}>
      <form className="importForm" onSubmit={submit} autoComplete="off">
        <div ref={body} className="sheetBody importBody">
          {local === undefined ? (
            <p role="status">{t("Loading…")}</p>
          ) : counts ? (
            <>
              <Summary counts={counts} complete={complete} source={source} />
              {!finished && counts.needsReview && (
                <label className="importCheck">
                  <input
                    type="checkbox"
                    checked={confirmed}
                    disabled={!!busy}
                    onChange={(e) => setConfirmed(e.target.checked)}
                  />
                  {t(
                    Object.keys(counts.knownHosts ?? {}).length
                      ? "I verified the fingerprints and reviewed these changes."
                      : "I reviewed the import warnings and changes.",
                  )}
                </label>
              )}
            </>
          ) : scan ? (
            includes ? (
              <>
                <strong>{t("Review included configuration files")}</strong>
                <p>
                  {t(
                    "Only approve SSH configuration files. Additional nested files will be listed separately.",
                  )}
                </p>
                <div className="importList">
                  {scan.includes.map((file) => (
                    <code key={file}>{file}</code>
                  ))}
                </div>
                <label className="importCheck">
                  <input
                    type="checkbox"
                    checked={reviewed}
                    disabled={!!busy}
                    onChange={(e) => setReviewed(e.target.checked)}
                  />
                  {t("Allow TamioX to read these configuration files")}
                </label>
              </>
            ) : (
              <SSHReview
                key={scan.token}
                scan={scan}
                resolveNative={resolveNative}
                readPublic={readPublic}
                busy={!!busy}
                catalog={catalog}
                choices={choices}
                change={(next) => {
                  setChoices(next)
                  setReviewed(false)
                }}
                reviewed={reviewed}
                setReviewed={setReviewed}
                error={setError}
              />
            )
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
                        if (source !== key) {
                          setChoice(key)
                          setOptions(initialOptions)
                          setError("")
                        }
                      }}
                    >
                      {t(sources[key])}
                    </button>
                  ) : null,
                )}
              </div>
              {source === "local" ? (
                <>
                  <p>
                    {t(
                      "Preview records from Tamio on this Mac. macOS may ask for Keychain access. The original data stays unchanged.",
                    )}
                  </p>
                  <details className="importOptions">
                    <summary>
                      <ChevronRight />
                      {t("Older Tamio versions")}
                    </summary>
                    <label className="importCheck">
                      <input
                        type="checkbox"
                        disabled={!!busy}
                        checked={options.allowLegacy}
                        onChange={(e) => setOptions({ ...options, allowLegacy: e.target.checked })}
                      />
                      {t("Allow reading legacy CBC data from this Mac")}
                    </label>
                    <small>
                      {t("These legacy records lack an integrity check. Import only data you trust.")}
                    </small>
                  </details>
                </>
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
                    {t(
                      "Use this option only if you already have Tamio’s encrypted sync file and its passphrase.",
                    )}
                  </p>
                  <fieldset disabled={!!busy}>
                    <div className="field">
                      <span>{t("Sync file path")}</span>
                      <div className="inline">
                        <input
                          required
                          className="grow"
                          aria-label={t("Sync file path")}
                          value={path}
                          spellCheck={false}
                          autoCapitalize="none"
                          placeholder={t("Absolute file path")}
                          onChange={(e) => setPath(e.target.value)}
                        />
                        <PickFile title={t("Choose file")} choose={setPath} error={setError} />
                      </div>
                    </div>
                    <label>
                      {t("Sync passphrase")}
                      <input required ref={passphrase} type="password" autoComplete="off" />
                    </label>
                  </fieldset>
                  <details className="importOptions">
                    <summary>
                      <ChevronRight />
                      {t("Optional records in this sync file")}
                    </summary>
                    {(Object.keys(optional) as (keyof typeof optional)[]).map((key) => (
                      <label key={key} className="importCheck">
                        <input
                          type="checkbox"
                          disabled={!!busy}
                          checked={options[key]}
                          onChange={(e) => setOptions({ ...options, [key]: e.target.checked })}
                        />
                        {t(optional[key])}
                      </label>
                    ))}
                  </details>
                </>
              ) : (
                <SSHInput
                  input={input}
                  setInput={setInput}
                  useDefault={useDefault}
                  busy={!!busy}
                  error={setError}
                />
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
          {(counts || scan) && !complete && (
            <button type="button" disabled={!!busy} onClick={back}>
              {t("Back")}
            </button>
          )}
          {finished ? (
            <button type="button" className="primary" onClick={close}>
              {t("Done")}
            </button>
          ) : (
            <button className="primary" disabled={disabled}>
              {busy && <LoaderCircle className="spin" />}
              {counts
                ? `${t("Import")} (${total})`
                : includes
                  ? t("Read included files")
                  : source === "ssh" && !scan
                    ? t("Scan configuration")
                    : scan
                      ? `${t("Preview")} (${total})`
                      : t("Preview")}
            </button>
          )}
        </footer>
      </form>
    </Modal>
  )
}
