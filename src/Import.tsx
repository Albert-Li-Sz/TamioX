import { useEffect, useRef, useState, type FormEvent } from "react"
import { ChevronRight, CircleCheck, FileInput, LoaderCircle } from "lucide-react"
import { call, t } from "./api"
import { Modal } from "./EditorFrame"
import { SlidingSegments } from "./SlidingSegments"
import {
  defaultSSHPath,
  scanChoices,
  PickFile,
  ready,
  resolvedChoices,
  scanError,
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
type ImportRecord = {
  id: string
  kind: string
  name: string
  status: string
  selected: boolean
  deletion: boolean
}
type StartupReview = {
  host: string
  label: string
  endpoint: string
  code: string
  revision: string
  enabled: boolean
}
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
  skippedPins?: number
  autoAuth: number
  proxies: number
  customAgents: number
  legacy: boolean
  needsReview: boolean
  knownHosts: Record<string, string>
  conflictingKeys?: Record<string, [string, string]>
  activity: number
  activityLimited?: boolean
  refreshed?: number
  removed?: number
  records?: ImportRecord[]
  startup?: StartupReview[]
  preferences: Record<string, unknown>
}
type Preview = Counts & { token: string }
type ImportProps = { catalog: Catalog; done: (c: Catalog) => void; close: () => void; initialSource?: "ssh" }
const categories = {
  hosts: "Servers",
  identities: "Identities",
  snippets: "Snippets",
  forwards: "Port forwards",
  preferences: "Appearance, terminal, connection and close confirmation settings",
  activity: "Activity summaries and outcomes",
  knownHosts: "Verified host fingerprints for matching servers",
}
const initialOptions = {
  listRecords: true,
  hosts: true,
  identities: true,
  snippets: true,
  forwards: true,
  allowLegacy: false,
  knownHosts: false,
  unpairedKeys: false,
  preferences: false,
  replacePreferences: false,
  activity: false,
  activityDetails: false,
  refreshExisting: false,
  reviewStartup: false,
}
const categoryKeys = Object.keys(categories) as (keyof typeof categories)[]

function RecordPicker({
  rows,
  selected,
  busy,
  change,
}: {
  rows: ImportRecord[]
  selected: Set<string>
  busy: boolean
  change: (next: Set<string>) => void
}) {
  const [query, setQuery] = useState("")
  const [start, setStart] = useState(0)
  useEffect(() => {
    setStart(0)
    setQuery("")
  }, [rows])
  const term = query.trim().toLowerCase()
  const matches = term
    ? rows.filter((row) =>
        [row.name, row.id, t(row.kind), t(row.status)].some((value) => value.toLowerCase().includes(term)),
      )
    : rows
  const page = matches.slice(start, start + 50)
  function toggle(items: ImportRecord[], checked: boolean) {
    const next = new Set(selected)
    for (const row of items) {
      if (checked) next.add(row.id)
      else next.delete(row.id)
    }
    change(next)
  }
  return (
    <section className="importList">
      <strong>
        {t("Choose records")} · {selected.size} / {rows.length}
      </strong>
      {rows.some((row) => row.deletion) && (
        <p className="error">
          {t(
            "Select a deletion individually to remove its local copy. Check each name and ID before importing.",
          )}
        </p>
      )}
      <input
        type="search"
        aria-label={t("Filter by group, type, name, ID or status")}
        placeholder={t("Filter by group, type, name, ID or status")}
        value={query}
        onKeyDown={(e) => {
          if (e.key === "Enter") e.preventDefault()
        }}
        onChange={(e) => {
          setQuery(e.target.value)
          setStart(0)
        }}
      />
      <div className="inline importSelect">
        <button
          type="button"
          disabled={busy}
          onClick={() =>
            toggle(
              matches.filter((row) => !row.deletion),
              true,
            )
          }
        >
          {t("Select matches except deletions")}
        </button>
        <button type="button" disabled={busy} onClick={() => toggle(matches, false)}>
          {t("Deselect matches")}
        </button>
      </div>
      {page.map((row) => (
        <label className="importCheck" key={row.id}>
          <input
            type="checkbox"
            checked={selected.has(row.id)}
            disabled={busy}
            onChange={(e) => toggle([row], e.target.checked)}
          />
          <span>
            {t(row.kind)} · <bdi>{row.name || row.id}</bdi>
            <small className={row.deletion ? "error" : ""}>
              {selected.has(row.id) === row.selected ? t(row.status) : t("Preview again")}
              {row.name && (
                <>
                  {" "}
                  · <code>{row.id}</code>
                </>
              )}
            </small>
          </span>
        </label>
      ))}
      {!matches.length && <small>{t("No matching records")}</small>}
      {matches.length > 50 && (
        <div className="inline importSelect">
          <button type="button" disabled={!start} onClick={() => setStart(start - 50)}>
            {t("Previous")}
          </button>
          {start + 1}–{start + page.length} / {matches.length}
          <button type="button" disabled={start + 50 >= matches.length} onClick={() => setStart(start + 50)}>
            {t("Next")}
          </button>
        </div>
      )}
    </section>
  )
}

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
    (counts.refreshed || 0) +
    (counts.removed || 0) +
    Object.keys(counts.knownHosts ?? {}).length +
    Object.keys(counts.preferences ?? {}).length +
    (counts.activity || 0)
  )
}

function Summary({ counts, complete, source }: { counts: Counts; complete: boolean; source: Source }) {
  const pins = Object.entries(counts.knownHosts ?? {})
  const conflicts = Object.entries(counts.conflictingKeys ?? {})
  const preferences = Object.entries(counts.preferences ?? {})
  const rows = [
    ["Servers", counts.hosts],
    ["Identities", counts.identities],
    ["Snippets", counts.snippets],
    ["Port forwards", counts.forwards],
    [complete ? "Servers replaced" : "Servers to replace", counts.updated],
    [complete ? "Records updated" : "Records to update", counts.refreshed ?? 0],
    [complete ? "Records deleted" : "Records to delete", counts.removed ?? 0],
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
    ["Servers with approved startup snippets", counts.startup?.filter((item) => item.enabled).length ?? 0],
    ["Servers with proxy commands", counts.proxies],
    ["Custom agent sockets", counts.customAgents],
    ["Servers with automatic login", counts.autoAuth],
    ["Identities excluded from automatic login", counts.disabledAutomatic],
    ["Pinned servers", counts.pinned],
    ["Pins skipped until login is configured", counts.skippedPins ?? 0],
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
          {t("These legacy records lack an integrity check. Import only data you trust.")}{" "}
          {t("Settings, activity, host keys and updates are excluded from legacy imports.")}
        </p>
      )}
      {counts.activityLimited && (
        <p className="error">{t("Activity reached the import limit. Some older steps were skipped.")}</p>
      )}
      {!!(counts.proxies || counts.customAgents || counts.autoAuth || counts.disabledAutomatic) && (
        <p>
          {t(
            "Edit imported servers and identities to approve proxy commands, custom agent sockets and automatic login on this device.",
          )}
        </p>
      )}
      {!!conflicts.length && (
        <section className="importList">
          <strong className="error">
            {t(
              "Conflicting fingerprints were skipped. Check each server before changing your local trust settings.",
            )}
          </strong>
          {conflicts.map(([endpoint, [saved, imported]]) => (
            <code key={endpoint}>
              {endpoint}
              <br />
              {t("On this device")} · {saved}
              <br />
              {t("In Tamio")} · {imported}
            </code>
          ))}
        </section>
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
          {counts.preferences.confirmClose === false && (
            <p className="error">{t("Importing these settings will turn off session close confirmation.")}</p>
          )}
          {counts.preferences.monitor === true && (
            <p className="error">{t("Live status will be enabled and can reconnect to trusted servers.")}</p>
          )}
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
            ? "Only selected servers and credentials are saved. SSH configuration files cannot add trusted host keys or startup commands."
            : "Login credentials of existing servers and local permissions stay unchanged. Imported commands are never enabled automatically.",
        )}
      </p>
      {!complete && source !== "ssh" && records(counts) > 0 && (
        <small>{t("This preview expires after five minutes or when your local data changes.")}</small>
      )}
    </>
  )
}

export function Import({ catalog, close, done, initialSource }: ImportProps) {
  const [local, setLocal] = useState<boolean>()
  const [choice, setChoice] = useState<Source | undefined>(initialSource)
  const source = choice ?? (local ? "local" : "sync")
  const [path, setPath] = useState("")
  const [options, setOptions] = useState(initialOptions)
  const [selected, setSelected] = useState(new Set<string>())
  const [startup, setStartup] = useState(new Set<string>())
  const [input, setInput] = useState<SSHSource>({ path: defaultSSHPath, text: "", system: true, options: {} })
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
  const changed =
    counts?.records?.some((row) => row.selected !== selected.has(row.id)) ||
    counts?.startup?.some((item) => item.enabled !== startup.has(item.host))
  const finished = complete || (counts && !total && !changed)
  const disabled =
    !!busy ||
    local === undefined ||
    (counts
      ? !changed && counts.needsReview && !confirmed
      : source !== "ssh"
        ? !categoryKeys.some((key) => options[key])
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

  async function scanConfig(config: SSHSource, restart = false) {
    const paths = restart ? [] : [...approved, ...(scan?.includes ?? [])]
    const result = await call<Scan>("openssh_scan", {
      path: config.path,
      system: !!config.path && config.system,
      options: config.path ? config.options : {},
      text: config.path ? "" : config.text,
      approved: paths,
    })
    if (!mounted.current) return cancel(result.token)
    review.current = result.token
    setApproved(paths)
    setScan(result)
    setChoices(scanChoices(result, config.checkSaved))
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
      setChoices(resolvedChoices(scan, result, choices, input.checkSaved))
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
                acknowledged: false,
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

  async function useDefault(path = defaultSSHPath, checkSaved = false) {
    if (busy || !mounted.current) return
    const config = { ...input, path, checkSaved }
    if (scan) resetScan()
    setInput(config)
    setBusy("preview")
    setError("")
    try {
      await scanConfig(config, true)
    } catch (reason) {
      setError(scanError(reason))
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
        options: {
          ...options,
          startup: Object.fromEntries(
            (counts?.startup ?? [])
              .filter((item) => selected.has(item.host) && startup.has(item.host))
              .map((item) => [item.host, item.revision]),
          ),
          selected: counts?.records
            ?.filter((row) => !row.deletion && selected.has(row.id))
            .map((row) => row.id),
          remove:
            counts?.records?.filter((row) => row.deletion && selected.has(row.id)).map((row) => row.id) ?? [],
        },
      })
      if (passphrase.current) passphrase.current.value = ""
    }
    const { token, ...summary } = await request
    // The system keychain dialog may finish after the import sheet closes.
    if (!mounted.current) return cancel(token)
    pending.current = token
    setConfirmed(false)
    setSelected(new Set(summary.records?.filter((row) => row.selected).map((row) => row.id)))
    setStartup(new Set(summary.startup?.filter((item) => item.enabled).map((item) => item.host)))
    setCounts(summary)
  }

  async function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault()
    if (disabled || finished) return
    setError("")
    try {
      if (!counts || changed) {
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
      if (counts && !changed) back()
      if (String(e).includes("expired") || String(e).includes("changed.")) resetScan()
      setError(source === "ssh" ? scanError(e) : t(String(e)))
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
              {changed ? (
                <strong role="status">{t("Selection changed. Preview again before importing.")}</strong>
              ) : (
                <Summary counts={counts} complete={complete} source={source} />
              )}
              {!complete && !!counts.records?.length && (
                <RecordPicker
                  rows={counts.records}
                  selected={selected}
                  busy={!!busy}
                  change={(next) => {
                    setSelected(next)
                    setStartup((previous) => new Set([...previous].filter((id) => next.has(id))))
                    setConfirmed(false)
                  }}
                />
              )}
              {!complete &&
                counts.startup?.map(
                  (item) =>
                    selected.has(item.host) && (
                      <section className="importList" key={item.host}>
                        <strong>
                          {t("Startup snippet")} · <bdi>{item.label || item.host}</bdi>
                        </strong>
                        <code>{item.endpoint} · {item.host}</code>
                        <code dir="ltr" className="importStartup">
                          {item.code}
                        </code>
                        <label className="importCheck">
                          <input
                            type="checkbox"
                            disabled={!!busy}
                            checked={startup.has(item.host)}
                            onChange={(e) => {
                              const next = new Set(startup)
                              if (e.target.checked) next.add(item.host)
                              else next.delete(item.host)
                              setStartup(next)
                              setConfirmed(false)
                            }}
                          />
                          {t("Run this command automatically when opening a terminal on this server")}
                        </label>
                      </section>
                    ),
                )}
              {changed && source === "sync" && (
                <label>
                  {t("Re-enter the sync passphrase to preview your selection")}
                  <input required ref={passphrase} type="password" autoComplete="off" />
                </label>
              )}
              {!finished && !changed && counts.needsReview && (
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
                scan={scan}
                rescan={input.path ? () => useDefault(input.path ?? defaultSSHPath, true) : undefined}
                resolveNative={resolveNative}
                preferNative={input.preferNative}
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
              <SlidingSegments role="group" aria-label={t("Import source")}>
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
              </SlidingSegments>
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
              {source !== "ssh" && (
                <section className="importList">
                  <strong>{t("Categories to import")}</strong>
                  <small>
                    {t(
                      "Deselect damaged categories to import the rest. Include servers to match port forwards and activity, and identities to keep login details.",
                    )}
                  </small>
                  {categoryKeys.map((key) => (
                    <label key={key} className="importCheck">
                      <input
                        type="checkbox"
                        disabled={!!busy}
                        checked={options[key]}
                        onChange={(e) => setOptions({ ...options, [key]: e.target.checked })}
                      />
                      {t(categories[key])}
                    </label>
                  ))}
                  {options.knownHosts && (
                    <label className="importCheck">
                      <input
                        type="checkbox"
                        disabled={!!busy}
                        checked={options.unpairedKeys}
                        onChange={(e) => setOptions({ ...options, unpairedKeys: e.target.checked })}
                      />
                      {t(
                        "Also review fingerprints without a matching server. Existing fingerprints are never replaced.",
                      )}
                    </label>
                  )}
                  {options.preferences && (
                    <>
                      <label className="importCheck">
                        <input
                          type="checkbox"
                          disabled={!!busy}
                          checked={options.replacePreferences}
                          onChange={(e) => setOptions({ ...options, replacePreferences: e.target.checked })}
                        />
                        {t("Replace customized settings after review")}
                      </label>
                      <small>
                        {t(
                          "Check live monitoring and close confirmation in the preview. Shortcuts, clipboard permissions and terminal replies stay local.",
                        )}
                      </small>
                    </>
                  )}
                  {options.activity && (
                    <label className="importCheck">
                      <input
                        type="checkbox"
                        disabled={!!busy}
                        checked={options.activityDetails}
                        onChange={(e) => setOptions({ ...options, activityDetails: e.target.checked })}
                      />
                      {t(
                        "Include commands and the last 600 characters of each result. Even after filtering, history may contain sensitive data visible to approved agents.",
                      )}
                    </label>
                  )}
                  {options.hosts && options.snippets && (
                    <label className="importCheck">
                      <input
                        type="checkbox"
                        disabled={!!busy}
                        checked={options.reviewStartup}
                        onChange={(e) => setOptions({ ...options, reviewStartup: e.target.checked })}
                      />
                      {t(
                        "Review startup commands for new servers. Each command needs separate approval. Long, sensitive or mismatched commands stay disabled.",
                      )}
                    </label>
                  )}
                  {(options.hosts || options.snippets || options.forwards) && (
                    <label className="importCheck">
                      <input
                        type="checkbox"
                        disabled={!!busy}
                        checked={options.refreshExisting}
                        onChange={(e) => setOptions({ ...options, refreshExisting: e.target.checked })}
                      />
                      {t(
                        "Update matching server descriptions, snippets and port forwards. Changed startup snippets will be disabled.",
                      )}
                    </label>
                  )}
                </section>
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
            <button type="button" className="border" disabled={busy === "commit"} onClick={close}>
              {t("Cancel")}
            </button>
          )}
          <span className="grow" />
          {(counts || scan) && !complete && (
            <button type="button" className="border" disabled={!!busy} onClick={back}>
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
              {changed
                ? t("Preview again")
                : counts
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
