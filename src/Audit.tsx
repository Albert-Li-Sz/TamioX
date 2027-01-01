import { useEffect, useMemo, useRef, useState } from "react"
import {
  ArrowLeft,
  ChevronRight,
  Check,
  Clipboard,
  Clock3,
  FileDown,
  History,
  ListFilter,
  LockKeyhole,
  PanelLeft,
  RefreshCw,
  Search,
  Server,
  ShieldCheck,
  SquareTerminal,
  X,
} from "lucide-react"
import { call, choosePath, desktop, language, t } from "./api"
import { visible } from "./agentModel"
import type { AuditHost, AuditPage, AuditPolicy, AuditQuery, AuditRecord } from "./auditModel"
import { useNativeEvent } from "./desktopHooks"
import { Modal } from "./EditorFrame"
import { SlidingSegments } from "./SlidingSegments"
import { formatPlan } from "./mcpPlan"
import { bytes, protocolNames, type Protocol } from "./model"
import { usePreferences } from "./preferences"
import "./audit.css"

const defaults = { outputDays: 90, historyDays: 365, limitMib: 1024 }
const empty = { text: "", client: "", host: "", tool: "", project: "", conversation: "", status: "", from: "", to: "" }
type Filters = typeof empty

const states = new Map([
  ["pending", "Pending"],
  ["running", "Running"],
  ["success", "Succeeded"],
  ["partial", "Partial failure"],
  ["failed", "Failed"],
  ["denied", "Declined"],
  ["cancelled", "Cancelled"],
  ["timeout", "Timed out"],
  ["interrupted", "Interrupted"],
  ["revoked", "Authorization revoked"],
  ["invalid", "Invalid request"],
  ["granted", "Access granted"],
  ["extended", "Authorization extended"],
  ["expired", "Expired"],
  ["superseded", "Client changed"],
  ["disabled", "MCP disabled"],
])
const decisions = new Map([
  ["once", "Allow once"],
  ["issued", "New grant"],
  ["reused", "Existing grant"],
  ["denied", "Declined"],
])

function scope(record: AuditRecord) {
  if (record.scope === "hour") return t("Allow for 1 Hour")
  if (record.scope === "timed") return t("Timed access")
  if (record.scope === "always") return t("Always Allow")
  return ""
}

function status(value: string) {
  return t(states.get(value) || "Unknown")
}

function date(value: number) {
  return new Date(value).toLocaleString(language, { hour12: false })
}

function duration(ms: number) {
  return ms < 1000 ? ms + " ms" : (ms / 1000).toFixed(2) + " s"
}

function protocolName(value: string) {
  const name = protocolNames[value as Protocol]
  return name ? t(name) : value
}

function storageSize(size: number) {
  return bytes(size).replace(/([KMGT])B$/, "$1iB")
}

function localTime(day: string, end = false) {
  if (!day) return 0
  const d = new Date(day + "T00:00:00")
  // Local days can be 23 or 25 hours. Midnight tomorrow is the upper bound.
  if (end) d.setDate(d.getDate() + 1)
  return d.getTime() - (end ? 1 : 0)
}

function auditQuery(filters: Filters, grantId = ""): AuditQuery {
  // Reset search terms for the trace. The caller keeps the selected server fixed.
  const source = grantId ? empty : filters
  return {
    ...source,
    from: localTime(source.from),
    to: localTime(source.to, true),
    before: 0,
    grantId,
  }
}

function appliedFilters(query: AuditQuery) {
  const fields = {
    text: [t("Search audit"), query.text],
    client: [t("Client"), query.client],
    host: [t("Server"), query.host],
    tool: [t("Tool"), query.tool === "authorization" ? t("Grant changes") : query.tool],
    project: [t("Project"), query.project],
    conversation: [t("Conversation"), query.conversation],
    status: [t("Status"), query.status && status(query.status)],
    from: [t("Start date"), query.from && date(query.from)],
    to: [t("End date"), query.to && date(query.to)],
  }
  return Object.entries(fields)
    .filter(([, [, value]]) => value)
    .map(([key, [label, value]]) => ({ key, description: visible(label + " · " + value) }))
}

function useAuditPage(query: AuditQuery, invalid: boolean) {
  const [loaded, setLoaded] = useState<{ query: AuditQuery; page: AuditPage }>()
  const [error, setError] = useState("")
  const [busy, setBusy] = useState(false)
  const [dirty, setDirty] = useState(false)
  const [version, setVersion] = useState(0)
  const [before, setBefore] = useState(0)
  const refresh = () => {
    setBefore(0)
    setVersion((v) => v + 1)
  }
  const changed = () => setDirty(true)
  useNativeEvent("audit-changed", changed, changed)
  useEffect(() => {
    // Keep a long, paginated list in place while someone is reading older entries.
    if (!dirty || before || busy) return
    const timer = window.setTimeout(refresh, 250)
    return () => window.clearTimeout(timer)
  }, [dirty, before, busy])
  useEffect(() => {
    setDirty(false)
    setError("")
    if (invalid) {
      setBusy(false)
      return
    }
    if (!desktop) {
      setLoaded({
        query,
        page: {
          records: [],
          next: 0,
          policy: defaults,
          bytes: 0,
          facets: { client: [], host: [], tool: [], project: [], conversation: [] },
        },
      })
      return
    }
    let current = true
    setBusy(true)
    const timer = window.setTimeout(
      async () => {
        try {
          const result = await call<AuditPage>("audit_list", { query: { ...query, before } })
          if (!current) return
          setLoaded((prior) => {
            if (!before || prior?.query !== query) return { query, page: result }
            return { query, page: { ...result, records: [...prior.page.records, ...result.records] } }
          })
        } catch (e) {
          if (current) setError(t(String(e)))
        } finally {
          if (current) setBusy(false)
        }
      },
      before ? 0 : 150,
    )
    return () => {
      current = false
      window.clearTimeout(timer)
    }
  }, [query, invalid, before, version])
  const page = loaded?.query === query ? loaded.page : undefined
  return { page, error, busy, refresh, more: () => setBefore(page?.next || 0), dirty: dirty && !!before }
}

function FilterFields({
  filters,
  set,
  facets,
}: {
  filters: Filters
  set: (next: Filters) => void
  facets?: AuditPage["facets"]
}) {
  const fields = [
    ["client", t("Client")],
    ["tool", t("Tool")],
    ["project", t("Project")],
    ["conversation", t("Conversation")],
  ] as const
  return (
    <div className="auditFilters card" id="audit-filters">
      {fields.map(([key, label]) => (
        <label key={key}>
          <span className="auditFilterLabel">
            {label}
            {!!facets?.[key]?.length && (
              <small> · {facets[key].reduce((total, facet) => total + facet.count, 0)}</small>
            )}
          </span>
          <input
            autoComplete="off"
            spellCheck={false}
            list={`audit-${key}-options`}
            placeholder={key === "tool" ? "run_command" : t("All")}
            value={filters[key]}
            onChange={(e) => set({ ...filters, [key]: e.target.value })}
          />
          <datalist id={`audit-${key}-options`}>
            {(facets?.[key] || []).map((facet) => (
              <option key={facet.value} value={facet.value} label={`${facet.value} (${facet.count})`} />
            ))}
          </datalist>
        </label>
      ))}
      <label>
        {t("Status")}
        <select value={filters.status} onChange={(e) => set({ ...filters, status: e.target.value })}>
          <option value="">{t("All")}</option>
          {[...states.keys()].map((s) => (
            <option key={s} value={s}>
              {status(s)}
            </option>
          ))}
        </select>
      </label>
      {(["from", "to"] as const).map((key) => (
        <label key={key}>
          {key === "from" ? t("Start date") : t("End date")}
          <input
            className="dateField"
            type="date"
            min="1970-01-01"
            max="9999-12-31"
            value={filters[key]}
            onChange={(e) => set({ ...filters, [key]: e.target.value })}
          />
        </label>
      ))}
    </div>
  )
}

function approval(record: AuditRecord) {
  const choice = decisions.get(record.decision)
  return [choice && t(choice), scope(record)].filter(Boolean).join(" · ")
}

function HostList({ record, name }: { record: AuditRecord; name: (h: AuditHost) => string }) {
  const [outputs, setOutputs] = useState<string[]>()
  const [error, setError] = useState("")
  const [busy, setBusy] = useState(false)
  const [selected, setSelected] = useState(-1)
  async function show(index: number) {
    if (busy) return
    if (index === selected) {
      setSelected(-1)
      setOutputs(undefined)
      return
    }
    if (!outputs) {
      setBusy(true)
      setError("")
      try {
        setOutputs(await call<string[]>("audit_outputs", { id: record.id, serverId: record.hosts.length === 1 ? record.hosts[0].id : undefined }))
      } catch (e) {
        setError(t(String(e)))
        return
      } finally {
        setBusy(false)
      }
    }
    setSelected(index)
  }
  return (
    <div className="auditHosts">
      {record.hosts.map((host, i) => (
        <div key={i}>
          <div className="auditHostRow">
            <Server aria-hidden />
            <strong>
              <bdi>{name(host)}</bdi>
            </strong>
            {host.protocol && <small className="auditProtocol">{protocolName(host.protocol)}</small>}
            <span className="auditStatus" data-state={host.status}>
              {status(host.status)}
            </span>
            {host.exitCode != null && (
              <span>
                {t("Exit code")} {host.exitCode}
              </span>
            )}
            {host.elapsedMs > 0 && <span>{duration(host.elapsedMs)}</span>}
            {host.truncated && <span className="auditWarning">{t("Output truncated")}</span>}
            {host.cleared ? (
              <span>
                {host.clearedReason === "capacity"
                  ? t("Output cleared to free space")
                  : host.clearedReason === "expired"
                    ? t("Output retention period ended")
                    : t("Output cleared")}
              </span>
            ) : (
              host.outputBytes > 0 && (
                <button
                  className="accent"
                  disabled={busy}
                  aria-expanded={selected === i}
                  onClick={() => void show(i)}
                >
                  {selected === i ? t("Hide output") : t("Show output")} · {bytes(host.outputBytes)}
                </button>
              )
            )}
          </div>
          {host.error && <p className="danger">{visible(t(host.error))}</p>}
          {selected === i && !host.cleared && (
            <pre className="auditOutput" dir="ltr" tabIndex={0}>
              {visible(outputs?.[i] || t("Output unavailable"))}
            </pre>
          )}
        </div>
      ))}
      {error && (
        <p role="alert" className="danger">
          {error}
        </p>
      )}
    </div>
  )
}

function AuditStep({ record, trace }: { record: AuditRecord; trace?: (r: AuditRecord) => void }) {
  const [open, setOpen] = useState(false)
  const [copied, setCopied] = useState(false)
  const { redact } = usePreferences()
  const name = (host: AuditHost) =>
    visible(redact === "none" ? host.name || host.id : t("Server") + " · " + host.id.slice(0, 5))
  const event = record.tool === "authorization"
  const { summary, detail } = formatPlan(record.tool, record.summary, record.detail)
  const label = event ? summary : record.tool
  const source = record.source ? visible(record.source) : t("Unverified source")
  const targets = record.hosts.map(name).join(", ")
  const decision = approval(record)
  const hasTime =
    !event && record.decision !== "denied" && (record.elapsedMs > 0 || record.status === "success")
  const primary = ["run_command", "run_snippet"].includes(record.tool) && detail ? detail : summary
  async function copyCommand() {
    const text = detail || summary
    if (!text) return
    try {
      await navigator.clipboard.writeText(visible(text))
      setCopied(true)
      window.setTimeout(() => setCopied(false), 1400)
    } catch {
      setCopied(false)
    }
  }
  return (
    <div className="auditStep">
      <button className="auditRow" aria-expanded={open} onClick={() => setOpen(!open)}>
        <ChevronRight className="auditChevron" aria-hidden />
        <span className="auditOperation">
          <span>
            <bdi>{visible(label)}</bdi>
            {targets && <small title={targets}>{targets}</small>}
          </span>
          {!event && primary && (
            <small>
              {visible(primary.slice(0, 200))}
              {primary.length > 200 && "…"}
            </small>
          )}
        </span>
        <span className="auditResult">
          <span className="auditStatus" data-state={record.status}>
            {status(record.status)}
          </span>
          {decision && decision !== status(record.status) && <small>{decision}</small>}
        </span>
        <span className="auditTiming">
          <time>{date(record.time)}</time>
          {hasTime && <small>{duration(record.elapsedMs)}</small>}
        </span>
      </button>
      {open && (
        <div className="auditDetails">
          <dl>
            {!event && summary && (
              <>
                <dt>{t("Action")}</dt>
                <dd>{visible(summary)}</dd>
              </>
            )}
            <dt>{t("Client source")}</dt>
            <dd>{source}</dd>
            {decision && (
              <>
                <dt>{t("Approval")}</dt>
                <dd>{decision}</dd>
              </>
            )}
            {(record.decidedAt > 0 || record.grantId) && (
              <>
                <dt>{t("Decision time")}</dt>
                <dd>{record.decidedAt ? date(record.decidedAt) : t("Unknown")}</dd>
              </>
            )}
            {record.expiresAt > 0 && (
              <>
                <dt>{t("Scheduled expiry")}</dt>
                <dd>{date(record.expiresAt)}</dd>
              </>
            )}
            {record.grantId && trace && (
              <>
                <dt>{t("MCP permissions")}</dt>
                <dd>
                  <button className="accent" onClick={() => trace(record)}>
                    <History aria-hidden />
                    {t("View grant history")}
                  </button>
                </dd>
              </>
            )}
          </dl>
          {detail && (
            <div className="auditCommand">
              <div className="auditCommandBar">
                <span>{t("Command")}</span>
                <button className="icon" title={copied ? t("Copied") : t("Copy")} onClick={() => void copyCommand()}>
                  {copied ? <Check aria-hidden /> : <Clipboard aria-hidden />}
                </button>
              </div>
              <pre dir="ltr">{visible(detail)}</pre>
            </div>
          )}
          {record.error && <p className="danger">{visible(t(record.error))}</p>}
          {record.hosts.length > 0 && <HostList record={record} name={name} />}
        </div>
      )}
    </div>
  )
}

// A grant history follows events chronologically, even when calls reuse a task name.
function AuditLog({ records, trace }: { records: AuditRecord[]; trace?: (r: AuditRecord) => void }) {
  const [timeline, setTimeline] = useState<string>()
  const groups = new Map<string, AuditRecord[]>()
  for (const r of records) {
    const key = JSON.stringify([
      r.device,
      r.client,
      r.source,
      r.conversationId || r.conversationTitle,
      r.restored,
      (trace && r.taskId) || r.id,
    ])
    if (!groups.has(key)) groups.set(key, [])
    groups.get(key)!.push(r)
  }
  return (
    <div className="auditLog">
      {[...groups].map(([key, steps]) => {
        const first = steps[0]
        const event = first.tool === "authorization"
        const Icon = event ? ShieldCheck : SquareTerminal
        const title = [
          first.tool,
          first.source,
          first.conversationTitle || first.conversationId,
          first.task || formatPlan(first.tool, first.summary, "").summary,
        ]
          .filter(Boolean)
          .join(" / ")
        const client = first.client === "Unnamed MCP client" ? t("Unnamed MCP client") : visible(first.client)
        return (
          <section className="auditGroup card" key={key}>
            <div className="auditGroupTitle">
              <Icon aria-hidden />
              <strong>
                <bdi>{event ? t("Grant change") : visible(title)}</bdi>
              </strong>
              {first.restored && <small>{t("Restored")}</small>}
              <small>
                <bdi>{client}</bdi>
                {first.device && (
                  <>
                    {" "}
                    · <bdi>{visible(first.device)}</bdi>
                  </>
                )}
              </small>
            </div>
            {trace && first.taskId && <button className="accent" onClick={() => setTimeline(key)}>
              <History /> {t("Task timeline")} · {steps.length}
            </button>}
            {timeline === key && <Modal wide title={t("Task timeline")} close={() => setTimeline(undefined)}>
              <div className="sheetBody auditLog">
                <p>{t("Read-only. Only loaded records for this server and filter are shown. Unrecorded changes cannot be verified.")}</p>
                {[...steps].sort((a,b) => a.time - b.time).map((r, i) => <section key={r.id}>
                  <strong>{i + 1} · {date(r.time)} · {r.tool}</strong>
                  <AuditStep record={r} />
                </section>)}
              </div>
            </Modal>}
            {steps.map((r) => (
              <AuditStep key={r.id} record={r} trace={trace} />
            ))}
          </section>
        )
      })}
    </div>
  )
}

type Action = "settings" | "export" | "clear"

function AuditDialog({
  action,
  page,
  query,
  close,
  done,
}: {
  action: Action
  page: AuditPage
  query: AuditQuery
  close: () => void
  done: (message: string, action: Action) => void
}) {
  const [mode, setMode] = useState(action)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState("")
  const [includeOutput, setIncludeOutput] = useState(false)
  const [policy, setPolicy] = useState<AuditPolicy>(page.policy)
  const invalid = policy.outputDays > policy.historyDays
  const scope = query.grantId
    ? t("This grant history")
    : appliedFilters(query)
        .map((f) => f.description)
        .join("\n")
  async function submit() {
    if (busy) return
    setBusy(true)
    setError("")
    try {
      if (mode === "export") {
        const path = await choosePath("save", { title: t("Export audit"), defaultPath: "TamioX-Audit.jsonl" })
        if (!path) return
        const count = await call<number>("audit_export", { query, path, includeOutput })
        done(t("Exported {count} records.").replace("{count}", String(count)), mode)
      } else if (mode === "clear") {
        await call("audit_clear")
        done(t("Completed audit records cleared."), mode)
      } else {
        await call("audit_set_policy", { policy })
        done(t("Retention settings saved."), mode)
      }
    } catch (e) {
      setError(t(String(e)))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Modal
      className="auditDialog"
      title={
        mode === "export"
          ? t("Export audit")
          : mode === "clear"
            ? t("Clear audit records?")
            : t("Retention settings")
      }
      close={busy ? undefined : close}
      focusFirst={false}
    >
      <form
        tabIndex={-1}
        onSubmit={(e) => {
          e.preventDefault()
          void submit()
        }}
      >
        <div className="sheetBody">
          {mode === "settings" && (
            <>
              <div>
                <strong>
                  {storageSize(page.bytes)} / {page.policy.limitMib} MiB
                </strong>
                <progress
                  value={page.bytes}
                  max={page.policy.limitMib * 1024 ** 2}
                  aria-label={t("Audit storage")}
                />
              </div>
              {(["outputDays", "historyDays", "limitMib"] as const).map((key) => (
                <label key={key} className="auditLimit">
                  {key === "outputDays"
                    ? t("Full output")
                    : key === "historyDays"
                      ? t("Operations and grants")
                      : t("Storage limit")}
                  <input
                    required
                    type="number"
                    min={key === "limitMib" ? 64 : 1}
                    max={key === "limitMib" ? 65536 : 3650}
                    value={policy[key] || ""}
                    onChange={(event) => setPolicy({ ...policy, [key]: Number(event.target.value) })}
                    disabled={busy}
                  />
                  {key === "limitMib" ? "MiB" : t("days")}
                </label>
              ))}
              {invalid && (
                <span className="danger">{t("Keep operations at least as long as their output.")}</span>
              )}
              <small>
                {t(
                  "Reducing limits may immediately delete older data. The oldest completed outputs are removed first.",
                )}
              </small>
              <div className="auditControls">
                <button type="button" onClick={() => setPolicy(defaults)} disabled={busy}>
                  {t("Restore defaults")}
                </button>
                <button
                  type="button"
                  disabled={busy}
                  className="danger"
                  onClick={() => {
                    setMode("clear")
                    setError("")
                  }}
                >
                  {t("Clear audit records…")}
                </button>
              </div>
            </>
          )}
          {mode === "export" && (
            <>
              <p>{t("All matching records across all pages will be exported.")}</p>
              <small className="auditScope">{scope || (query.serverId ? t("Selected server") : t("System records"))}</small>
              {query.host && (
                <small>{t("Matching operations include results for all targeted servers.")}</small>
              )}
              <label className="auditCheck">
                <input
                  type="checkbox"
                  disabled={busy}
                  checked={includeOutput}
                  onChange={(e) => setIncludeOutput(e.target.checked)}
                />
                {t("Include redacted command output")}
              </label>
              <p className="auditWarning">
                {t("The JSONL file is unencrypted. Commands and output may contain sensitive information.")}
              </p>
            </>
          )}
          {mode === "clear" && (
            <p>
              {t(
                "This permanently removes all completed audit records and outputs from this vault, including hidden results. Active tasks, permissions, activity history and backups are unaffected.",
              )}
            </p>
          )}
          {error && (
            <p className="danger" role="alert">
              {error}
            </p>
          )}
        </div>
        <footer>
          <button className="border" type="button" disabled={busy} onClick={close}>
            {t("Cancel")}
          </button>
          <button
            className={mode === "clear" ? "primary destructive" : "primary"}
            type="submit"
            disabled={busy || (mode === "settings" && invalid)}
          >
            {busy
              ? t("Working…")
              : mode === "clear"
                ? t("Clear")
                : mode === "export"
                  ? t("Export…")
                  : t("Save")}
          </button>
        </footer>
      </form>
    </Modal>
  )
}

export function Audit({
  serverId, title, back,
  sidebarCollapsed,
  onToggleSidebar,
  temporary,
}: {
  serverId: string
  title: string
  back: () => void
  sidebarCollapsed?: boolean
  onToggleSidebar?: () => void
  temporary?: boolean
}) {
  const [filters, setFilters] = useState(empty)
  const [expanded, setExpanded] = useState(false)
  const [grant, setGrant] = useState<Pick<AuditRecord, "grantId" | "client" | "device">>()
  const [dialog, setDialog] = useState<Action>()
  const [message, setMessage] = useState("")
  const [verifying, setVerifying] = useState(false)
  const area = useRef<HTMLDivElement>(null)
  const query = useMemo(() => ({ ...auditQuery(filters, grant?.grantId), serverId }), [filters, grant, serverId])
  const invalid =
    !Number.isFinite(query.from + query.to) ||
    query.from < 0 ||
    query.to < 0 ||
    (query.to > 0 && query.from > query.to)
  const { page, error, busy, refresh, more, dirty } = useAuditPage(query, invalid)
  const records = page?.records
  const authorizations = filters.tool === "authorization"
  const active = appliedFilters(query).filter(
    ({ key }) => key !== "text" && !(key === "tool" && authorizations),
  )
  const filtered = !!grant || Object.values(filters).some(Boolean)
  function apply(next: Filters, trace?: AuditRecord) {
    setGrant(trace && { grantId: trace.grantId, client: trace.client, device: trace.device })
    setFilters(next)
    setMessage("")
    refresh()
    area.current?.scrollTo(0, 0)
  }
  function reset() {
    apply(grant ? filters : empty)
  }
  async function verifyIntegrity() {
    if (verifying || !desktop) return
    setVerifying(true)
    setMessage("")
    try {
      const result = await call<{ records: number; head: string }>("audit_verify")
      const count = t("Audit integrity verified ({count} records).").replace("{count}", String(result.records))
      setMessage(result.head ? `${count} · ${result.head.slice(0, 16)}…` : count)
    } catch (e) {
      setMessage(t(String(e)))
    } finally {
      setVerifying(false)
    }
  }
  return (
    <>
      <header className="workspaceToolbar auditToolbar" data-tauri-drag-region="">
        {sidebarCollapsed && (
          <button className="icon reveal" title={t("Toggle Sidebar")} onClick={onToggleSidebar}>
            <PanelLeft />
          </button>
        )}
        <button className="accent" onClick={back}><ArrowLeft />{t("Back")}</button>
        {grant ? (
          <button onClick={reset} className="accent">
            <ArrowLeft />
            {t("Back to results")}
          </button>
        ) : !serverId ? (
          <SlidingSegments>
            <button
              className={!authorizations ? "active" : ""}
              aria-pressed={!authorizations}
              onClick={() => apply({ ...filters, tool: "" })}
            >
              {t("All records")}
            </button>
            <button
              className={authorizations ? "active" : ""}
              aria-pressed={authorizations}
              onClick={() => apply({ ...filters, tool: "authorization", host: "" })}
            >
              {t("Grant changes")}
            </button>
          </SlidingSegments>
        ) : null}
        <span data-tauri-drag-region="" className="grow" />
        <button className="icon" title={t("Refresh")} onClick={refresh} disabled={busy}>
          <RefreshCw />
        </button>
        {!grant && (
          <>
            <button
              className={expanded || active.length ? "accent" : ""}
              aria-expanded={expanded}
              title={t("Filters")}
              onClick={() => {
                setExpanded(!expanded)
                area.current?.scrollTo(0, 0)
              }}
            >
              <ListFilter />
              <span>{t("Filters")}</span>
              {active.length || null}
            </button>
            <div className="search">
              <Search aria-hidden />
              <input
                id="search"
                autoComplete="off"
                aria-label={t("Search audit")}
                placeholder={t("Search audit")}
                value={filters.text}
                onChange={(e) => apply({ ...filters, text: e.target.value })}
                onKeyDown={(e) => {
                  if (e.key === "Escape" && !e.nativeEvent.isComposing) {
                    e.preventDefault()
                    apply({ ...filters, text: "" })
                  }
                }}
              />
              {filters.text && (
                <button className="icon" title={t("Clear")} onClick={() => apply({ ...filters, text: "" })}>
                  <X />
                </button>
              )}
            </div>
          </>
        )}
      </header>
      <div className="page auditPage" ref={area}>
        <div className="auditHeading">
          <div>
            <h1>{grant ? t("Grant history") : t("MCP Audit")} · <bdi>{title}</bdi></h1>
            <small>
              <LockKeyhole aria-hidden />
              {grant
                ? visible(grant.client + (grant.device ? " · " + grant.device : ""))
                : temporary
                  ? t("Temporary vault")
                  : t("Encrypted on this device")}
              {!grant && page && (
                <>
                  {" "}
                  · {storageSize(page.bytes)} / {storageSize(page.policy.limitMib * 1024 ** 2)}
                </>
              )}
            </small>
          </div>
          <button className="border" onClick={() => setDialog("settings")} disabled={!desktop || !page}>
            <Clock3 />
            {t("Retention settings")}
          </button>
          <button className="border" onClick={() => void verifyIntegrity()} disabled={!desktop || verifying}>
            <ShieldCheck />
            {verifying ? t("Verifying…") : t("Verify integrity")}
          </button>
          <button
            className="primary"
            onClick={() => setDialog("export")}
            disabled={!desktop || busy || invalid || !!error || !records?.length}
          >
            <FileDown />
            {t("Export…")}
          </button>
        </div>
        {expanded && !grant && <FilterFields filters={filters} set={apply} facets={page?.facets} />}
        {!grant && (active.length > 0 || authorizations) && (
          <div className="auditApplied">
            {!expanded &&
              active.map(({ key, description }) => (
                <button key={key} onClick={() => apply({ ...filters, [key]: "" })} title={t("Clear")}>
                  <bdi>{description}</bdi>
                  <X />
                </button>
              ))}
            <button className="accent" onClick={reset}>
              {t("Reset filters")}
            </button>
          </div>
        )}
        {message && (
          <p className="auditMessage" role="status">
            {message}
          </p>
        )}
        {dirty && (
          <button className="auditMessage accent" onClick={refresh}>
            {t("Audit updated. Refresh to see changes.")}
          </button>
        )}
        {invalid || error ? (
          <p className="auditMessage danger" role="alert">
            {invalid ? t("Check the date range.") : error}
            {!invalid && (
              <button className="border" onClick={refresh}>
                {t("Retry")}
              </button>
            )}
          </p>
        ) : records?.length ? (
          <>
            <AuditLog records={records} trace={grant ? undefined : (r) => apply(filters, r)} />
            {!!page?.next && (
              <button className="border auditMore" disabled={busy} onClick={more}>
                {busy ? t("Loading…") : t("Show more")}
              </button>
            )}
          </>
        ) : (
          <div className="empty card" role="status">
            {filtered ? <Search aria-hidden /> : <ShieldCheck aria-hidden />}
            <strong>
              {busy || !page ? t("Loading…") : filtered ? t("No matches") : t("No audit records yet")}
            </strong>
            {!!page &&
              !busy &&
              (filtered ? (
                <button className="border" onClick={reset}>
                  {grant ? t("Back to results") : t("Reset filters")}
                </button>
              ) : (
                <span>{t("MCP requests, approvals and results will appear here, grouped by task.")}</span>
              ))}
          </div>
        )}
      </div>
      {dialog && page && (
        <AuditDialog
          action={dialog}
          page={page}
          query={query}
          close={() => setDialog(undefined)}
          done={(result, action) => {
            setDialog(undefined)
            if (action === "clear") apply({ ...empty })
            else if (action === "settings") refresh()
            setMessage(result)
          }}
        />
      )}
    </>
  )
}
