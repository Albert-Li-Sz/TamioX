import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react"
import { listen } from "@tauri-apps/api/event"
import { ChevronRight, ShieldCheck } from "lucide-react"
import { call, desktop, language, load, t, writeClipboard } from "./api"
import { Modal } from "./EditorFrame"
import { displayName, usePreferences } from "./preferences"
import { formatPlan } from "./mcpPlan"
import { groupActivity, mcpConfig, visible, type Step, type SkillClient } from "./agentModel"
import { empty, type Catalog } from "./model"
import "./agent.css"

type Request = {
  id: string
  client: string
  source: string
  remember: boolean
  task: string
  tool: string
  summary: string
  targets: string[]
  detail: string
}
type Decision = "deny" | "once" | "hour" | "always"
type Grant = { id: string; client: string; source: string; expiresAt: number | null }
type Status = {
  enabled: boolean
  running: boolean
  executable: string
  request?: Request | null
  grants: Grant[]
  error?: string | null
}

const readStatus = () => call<Status>("agent_status")
const AgentContext = createContext<ReturnType<typeof useDesktopData<Status>> | null>(null)

// The event carries no request details. Always reread native state, and ignore
// delayed replies when another event or a local decision superseded them.
function useDesktopData<T>(event: string, read: () => Promise<T>, active = true) {
  const [data, setData] = useState<T>()
  const [error, setError] = useState("")
  const generation = useRef(0)
  const refresh = useCallback(() => {
    if (!desktop || !active) return
    const id = ++generation.current
    void read()
      .then((value) => {
        if (id !== generation.current) return
        setData(value)
        setError("")
      })
      .catch((e) => {
        if (id === generation.current) setError(String(e))
      })
  }, [active, read])

  useEffect(() => {
    if (!desktop || !active) return
    let live = true
    let unlisten: (() => void) | undefined
    let fallback: number | undefined
    const update = () => {
      if (live) refresh()
    }
    void listen(event, update)
      .then((stop) => {
        if (!live) return stop()
        unlisten = stop
        refresh()
      })
      .catch(() => {
        if (live) fallback = window.setInterval(refresh, 3000)
      })
    refresh()
    window.addEventListener("focus", update)
    return () => {
      live = false
      generation.current++
      window.removeEventListener("focus", update)
      unlisten?.()
      window.clearInterval(fallback)
    }
  }, [event, active, refresh])
  return { data, error, refresh }
}

export function AgentMode({ standard }: { standard: ReactNode }) {
  const state = useDesktopData("agent-changed", readStatus)
  const request = state.data?.request
  return (
    <AgentContext.Provider value={state}>
      {standard}
      {request && <Approval key={request.id} request={request} refresh={state.refresh} />}
    </AgentContext.Provider>
  )
}

function Approval({ request, refresh }: { request: Request; refresh: () => void }) {
  usePreferences()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState("")
  const [resolved, setResolved] = useState(false)
  if (resolved) return null
  const { summary, detail } = formatPlan(request.tool, request.summary, request.detail)
  const remember = request.remember && !!request.source
  const decide = async (decision: Decision) => {
    if (busy) return
    setBusy(true)
    try {
      await call("decide", { id: request.id, decision })
      setResolved(true)
    } catch (e) {
      setError(t(String(e)))
      setBusy(false)
    } finally {
      refresh()
    }
  }
  return (
    <Modal title={t("Review MCP request")} wide close={busy ? undefined : () => void decide("deny")}>
      <div className="sheetBody mcpApproval">
        <div className="mcpHeading">
          <ShieldCheck aria-hidden />
          <strong>{visible(summary || request.tool)}</strong>
        </div>
        <dl>
          <dt>{t("Client name")}</dt>
          <dd>
            <bdi>{visible(request.client)}</bdi>
          </dd>
          <dt>{t("Application")}</dt>
          <dd>
            {request.source ? <code dir="ltr">{visible(request.source)}</code> : t("Unverified source")}
          </dd>
          <dt>{t("Tool")}</dt>
          <dd>
            <code>{request.tool}</code>
          </dd>
          {request.task && (
            <>
              <dt>{t("Task")}</dt>
              <dd>
                <bdi>{visible(request.task)}</bdi>
              </dd>
            </>
          )}
          {!!request.targets.length && (
            <>
              <dt>{t("Servers")}</dt>
              <dd>
                {request.targets.map((target, i) => (
                  <div key={i}>
                    <bdi>{visible(target)}</bdi>
                  </div>
                ))}
              </dd>
            </>
          )}
        </dl>
        {detail && <pre dir="ltr">{visible(detail)}</pre>}
        <p>
          {t(
            "The client supplies its own name. Check the application, targets and full action before approving.",
          )}
        </p>
        <p>
          {remember
            ? t(
                "Allow for 1 Hour and Always Allow cover future commands and changes on all servers for this client. Revoke access in Settings → MCP.",
              )
            : t("This request requires a separate approval. Only one-time access is available.")}
        </p>
        {error && (
          <p className="mcpError" role="alert">
            {error}
          </p>
        )}
      </div>
      <footer className="mcpDecisions">
        <button className="border" disabled={busy} onClick={() => void decide("deny")}>
          {t("Deny")}
        </button>
        {remember && (
          <>
            <button className="border" disabled={busy} onClick={() => void decide("hour")}>
              {t("Allow for 1 Hour")}
            </button>
            <button className="border" disabled={busy} onClick={() => void decide("always")}>
              {t("Always Allow")}
            </button>
          </>
        )}
        <button className="primary" disabled={busy} onClick={() => void decide("once")}>
          {t("Allow once")}
        </button>
      </footer>
    </Modal>
  )
}

const serverDescription =
  "Agents (Claude Code, Codex, any MCP client) can list your servers and their live status and, with your approval, run commands and manage servers, keys, snippets and port forwards. TamioX never shares saved passwords or private keys."
const approvalDescription =
  "Every command and change asks you first. “Allow for 1 Hour” lets that agent continue without asking for an hour. “Always Allow” lets it work while you are away until you revoke access here."
const skillDescription =
  "Teaches an agent to read server activity first, run commands through TamioX and report changes made by other means."
const sections = [
  [
    "MCP Server",
    "Status",
    "Approvals",
    "Approval requests",
    "MCP permissions",
    "Client name",
    "Running",
    "Revoke",
    "Allow for 1 Hour",
    "Always Allow",
    "Model Context Protocol",
    "AI",
    "Claude Code",
    "Codex",
    serverDescription,
    approvalDescription,
  ],
  [
    "Set Up an Agent",
    "Claude Code",
    "Codex",
    "TamioX skill",
    "Install Skill",
    "Copy Command",
    "Prompt",
    "Other MCP clients",
    "stdio",
    "JSON",
    "config.toml",
    skillDescription,
  ],
  ["Agent Activity", "Server", "Task", "Device", "Clear Activity…", "History", "Log", "Search activity"],
]
function matches(words: string[], query: string) {
  const terms = ["MCP", "AI agent", ...words]
    .flatMap((word) => [word, t(word)])
    .join(" ")
    .toLowerCase()
  return query
    .trim()
    .toLowerCase()
    .split(/\s+/)
    .every((word) => terms.includes(word))
}
export const matchesMcpSettings = (query: string) => sections.some((words) => matches(words, query))

export function AgentSettings({ catalog, query = "" }: { catalog?: Catalog; query?: string }) {
  const shared = useContext(AgentContext)
  const standalone = useDesktopData("agent-changed", readStatus, !shared)
  const state = shared ?? standalone
  return (
    <>
      {sections.map(
        (words, index) =>
          matches(words, query) && (
            <section className="settingsGroup mcpGroup" key={words[0]}>
              <h2>
                {query.trim() && "MCP · "}
                {t(words[0])}
              </h2>
              <div className="settingsCard">
                {index === 0 ? (
                  <ServerSettings {...state} />
                ) : index === 1 ? (
                  <Setup {...state} />
                ) : (
                  <Activity catalog={catalog} />
                )}
              </div>
            </section>
          ),
      )}
    </>
  )
}

function Row({
  title,
  help,
  children,
  className = "",
}: {
  title: ReactNode
  help?: ReactNode
  children?: ReactNode
  className?: string
}) {
  return (
    <div className={"settingsRow " + className}>
      <div className="settingsCopy">
        {title}
        {help && <small>{help}</small>}
      </div>
      {children}
    </div>
  )
}

function ServerSettings({ data, refresh, error }: ReturnType<typeof useDesktopData<Status>>) {
  const [busy, setBusy] = useState(false)
  const [failure, setFailure] = useState("")
  const grants = (data?.grants ?? [])
    .filter((grant) => grant.expiresAt == null || grant.expiresAt > Date.now())
    .sort((a, b) => a.client.localeCompare(b.client, language, { numeric: true }))
  const count = new Map<string, number>()
  for (const grant of grants) count.set(grant.client, (count.get(grant.client) ?? 0) + 1)
  const expiry = Math.min(...grants.flatMap((grant) => (grant.expiresAt === null ? [] : [grant.expiresAt])))
  useEffect(() => {
    if (!Number.isFinite(expiry)) return
    const timer = window.setTimeout(refresh, Math.max(1000, expiry - Date.now() + 50))
    return () => window.clearTimeout(timer)
  }, [expiry, refresh])
  async function update(action: string, params: Record<string, unknown>) {
    if (busy) return
    setBusy(true)
    setFailure("")
    try {
      await call(action, params)
    } catch (e) {
      setFailure(t(String(e)))
    } finally {
      refresh()
      setBusy(false)
    }
  }
  const problem = failure || error || data?.error
  return (
    <>
      <Row title={t("MCP server")} help={t(serverDescription)}>
        <input
          type="checkbox"
          role="switch"
          aria-label={t("MCP server")}
          className="settingsSwitch"
          checked={!!data?.enabled}
          disabled={!data || busy || !!error}
          onChange={(e) => void update("agent_set_enabled", { enabled: e.currentTarget.checked })}
        />
      </Row>
      <Row
        title={t("Status")}
        help={
          problem ? (
            <span role="alert" className="mcpError">
              {t(problem)}
            </span>
          ) : !desktop ? (
            t("Open the desktop app to use this feature.")
          ) : undefined
        }
      >
        <div className="settingsActions">
          <span role="status" className={"mcpStatus" + (data?.running && !error ? " running" : "")}>
            {t(error || !desktop ? "Unavailable" : !data ? "Checking…" : data.running ? "Running" : "Off")}
          </span>
          {error && (
            <button className="settingsButton" onClick={refresh}>
              {t("Retry")}
            </button>
          )}
        </div>
      </Row>
      <Row title={t("Approvals")} help={t(approvalDescription)} className="mcpPolicy" />
      {grants.map((grant) => (
        <Row
          key={grant.id}
          title={<bdi title={visible(grant.source)}>{visible(grant.client)}</bdi>}
          help={
            <>
              {grant.expiresAt === null
                ? t("Always allowed to run commands and make changes without asking.")
                : t("Allowed to run commands and make changes without asking until {time}.").replace(
                    "{time}",
                    new Date(grant.expiresAt).toLocaleTimeString(language, {
                      hour: "2-digit",
                      minute: "2-digit",
                    }),
                  )}
              {(count.get(grant.client) ?? 0) > 1 && (
                <code dir="ltr" className="mcpSource">
                  {visible(grant.source)}
                </code>
              )}
            </>
          }
        >
          <button
            className="settingsButton"
            disabled={busy}
            title={visible(grant.source)}
            onClick={() => void update("agent_revoke", { id: grant.id })}
          >
            {t("Revoke")}
          </button>
        </Row>
      ))}
    </>
  )
}

function CopyButton({ text, label = "Copy" }: { text: string; label?: string }) {
  const [result, setResult] = useState("")
  useEffect(() => {
    if (!result) return
    const timer = window.setTimeout(() => setResult(""), 2400)
    return () => window.clearTimeout(timer)
  }, [result])
  async function copy() {
    try {
      await writeClipboard(text)
      setResult("Copied")
    } catch {
      setResult("Copy failed")
    }
  }
  return (
    <button className="settingsButton" title={text} onClick={() => void copy()} aria-live="polite">
      {t(result || label)}
    </button>
  )
}

function CopyRow({ title, help, text }: { title: string; help: string; text: string }) {
  return (
    <Row title={t(title)} help={t(help)} className="mcpCopyRow">
      <div className="mcpCopy">
        <pre dir="ltr">{text}</pre>
        <CopyButton text={text} />
      </div>
    </Row>
  )
}

function Setup({ data, error: unavailable, refresh }: ReturnType<typeof useDesktopData<Status>>) {
  const executable = data?.executable
  const [client, setClient] = useState<SkillClient>("claude")
  const [busy, setBusy] = useState(false)
  const [installed, setInstalled] = useState(false)
  const [error, setError] = useState("")
  if (!executable)
    return (
      <Row
        title={t("Other MCP clients")}
        help={t(
          !desktop
            ? "Open the desktop app to use this feature."
            : unavailable || (data ? "MCP executable unavailable" : "Checking…"),
        )}
      >
        {desktop && (unavailable || data) && (
          <button className="settingsButton" onClick={refresh}>
            {t("Retry")}
          </button>
        )}
      </Row>
    )
  const { windows, claude, codex, command, skill, config } = mcpConfig(executable, client)
  const prompt = t(
    "My SSH servers are in TamioX. Connect to its stdio MCP server using {config}. Read the TamioX skill at {skill} if installed. Check get_activity before working on each server. Use run_command or run_snippet and give related steps the same task. Report changes made outside TamioX with log_activity. Ask me to approve changes and keep credentials out of commands and logs.",
  )
    .replace("{skill}", skill)
    .replace("{config}", () => JSON.stringify({ command: executable, args: ["--mcp"] }))
  async function install() {
    setBusy(true)
    setError("")
    setInstalled(false)
    try {
      await call("agent_install_skill", { client })
      setInstalled(true)
    } catch (e) {
      setError(t(String(e)))
    } finally {
      setBusy(false)
    }
  }
  return (
    <>
      <CopyRow
        title="Claude Code"
        help={windows ? "Run once in PowerShell." : "Run once in Terminal."}
        text={claude}
      />
      <CopyRow title="Codex" help="Add to ~/.codex/config.toml." text={codex} />
      <Row
        title={t("TamioX skill")}
        help={
          <>
            {t(skillDescription)}
            <span className="mcpSkillPath" role="status">
              {installed && t("Installed") + " · "}
              {skill}
            </span>
            {error && (
              <span className="mcpError" role="alert">
                {error}
              </span>
            )}
          </>
        }
      >
        <div className="settingsActions">
          <select
            aria-label={t("Install skill for")}
            disabled={busy}
            value={client}
            onChange={(e) => {
              setClient(e.currentTarget.value === "codex" ? "codex" : "claude")
              setError("")
              setInstalled(false)
            }}
          >
            <option value="claude">Claude Code</option>
            <option value="codex">Codex</option>
          </select>
          <CopyButton key={client} text={command} label="Copy Command" />
          <button className="primary" disabled={busy} onClick={() => void install()}>
            {t(busy ? "Installing…" : "Install Skill")}
          </button>
        </div>
      </Row>
      <CopyRow
        title="Prompt"
        help="Paste into any agent to explain where to find the TamioX MCP server and skill and how to use them."
        text={prompt}
      />
      <CopyRow
        title="Other MCP clients"
        help="Use these command and argument fields for a stdio server."
        text={config}
      />
    </>
  )
}

const relativeTime = {
  en: new Intl.RelativeTimeFormat("en", { numeric: "auto" }),
  zh: new Intl.RelativeTimeFormat("zh", { numeric: "auto" }),
}

function ActivityTime({ time }: { time: number }) {
  const date = new Date(time)
  const seconds = Math.round((time - Date.now()) / 1000)
  const relative = relativeTime[language]
  const label =
    Math.abs(seconds) < 60
      ? relative.format(0, "second")
      : Math.abs(seconds) < 3600
        ? relative.format(Math.round(seconds / 60), "minute")
        : Math.abs(seconds) < 86400
          ? relative.format(Math.round(seconds / 3600), "hour")
          : date.toLocaleDateString(language)
  return <time title={date.toLocaleString(language)}>{label}</time>
}

function outcome(step: Step, host: string) {
  const result = host && step.results?.find((result) => result.host === host)
  if (result) return result.exitCode == null ? t("No exit code") : t("Exit code") + " " + result.exitCode
  if (step.tool === "report" && !["reported", "Pending", "Declined", "Interrupted"].includes(step.outcome))
    return step.outcome
  if (language !== "zh" || !step.tool.startsWith("run_")) return t(step.outcome)
  if (!/^(?:exit -?\d+|failed) on \d+(?:, (?:exit -?\d+|failed) on \d+)*$/.test(step.outcome))
    return t(step.outcome)
  return step.outcome
    .split(", ")
    .map((item) => {
      const [state, count] = item.split(" on ")
      return (
        t("{count} servers").replace("{count}", count) +
        " · " +
        (state === "failed" ? t("Failed") : state.replace("exit", t("Exit code")))
      )
    })
    .join(" / ")
}

function ActivityEntry({ steps, names, host }: { steps: Step[]; names: Map<string, string>; host: string }) {
  const first = steps[0]
  const targets = [...new Set(steps.flatMap((s) => s.hosts))].map((id) => names.get(id)).join(", ")
  const title = first.task || formatPlan(first.tool, first.summary || "", first.detail).summary || first.tool
  const [open, setOpen] = useState(false)
  const meta = [
    first.client,
    first.device,
    !host && targets,
    steps.some((step) => step.tool === "report") && t("Client report"),
    outcome(first, host),
  ]
    .filter(Boolean)
    .join(" · ")
  return (
    <details className="mcpEntry" onToggle={(e) => setOpen(e.currentTarget.open)}>
      <summary>
        <div className="mcpActivityLabel">
          <strong>
            <ChevronRight aria-hidden />
            {visible(title)}
            {steps.length > 1 && <small>{steps.length}</small>}
          </strong>
          <small className={/^(declin|deni|fail|error)/i.test(first.outcome) ? "mcpDeclined" : undefined}>
            {visible(meta)}
          </small>
        </div>
        <ActivityTime time={first.time} />
      </summary>
      {open &&
        steps.map((step) => {
          const { summary, detail } = formatPlan(step.tool, step.summary || "", step.detail)
          return (
            <div className="mcpStep" key={step.id}>
              <strong>{visible(summary || step.tool)}</strong>
              <small>
                {visible(
                  [
                    step.tool === "report" ? t("Client report") : step.summary && step.tool,
                    new Date(step.time).toLocaleString(language),
                    !host && step.hosts.map((id) => names.get(id)).join(", "),
                    outcome(step, host),
                  ]
                    .filter(Boolean)
                    .join(" · "),
                )}
              </small>
              {detail && <pre dir="ltr">{visible(detail)}</pre>}
              {step.results
                ?.filter((result) => !host || result.host === host)
                .map((result, i) => (
                  <div key={i} className="mcpResult">
                    <span>{visible(names.get(result.host) || t("Server"))}</span>
                    <small>
                      {result.exitCode == null ? t("No exit code") : t("Exit code") + " " + result.exitCode}
                    </small>
                    {result.tail && <pre dir="ltr">{visible(result.tail)}</pre>}
                  </div>
                ))}
            </div>
          )
        })}
    </details>
  )
}

export function Activity({ host, catalog }: { host?: string; catalog?: Catalog }) {
  const local = useDesktopData("catalog-changed", load, !catalog)
  const data = catalog ?? local.data ?? empty
  const { redact, language: preferenceLanguage } = usePreferences()
  const [selected, setSelected] = useState("")
  const [query, setQuery] = useState("")
  const [limit, setLimit] = useState(50)
  const [, tick] = useState(0)
  const hasActivity = !!data.activity?.length
  useEffect(() => {
    if (!hasActivity) return
    const timer = window.setInterval(() => tick((value) => value + 1), 60_000)
    return () => window.clearInterval(timer)
  }, [hasActivity])
  const [confirm, setConfirm] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState("")
  const names = useMemo(() => {
    const names = new Map<string, string>()
    for (const step of data.activity ?? []) {
      step.hosts.forEach((id, i) => {
        const fallback =
          redact === "none"
            ? step.hostNames?.[i] || names.get(id) || id
            : t("Server") + " · " + id.slice(0, 5)
        names.set(id, fallback)
      })
    }
    for (const h of data.hosts) {
      if (names.has(h.id)) names.set(h.id, displayName(h, redact))
    }
    return names
  }, [data, redact, preferenceLanguage])
  const server = host ?? (names.has(selected) ? selected : "")
  const groups = useMemo(
    () => groupActivity(data.activity ?? [], server, query, names),
    [data, server, query, names],
  )
  useEffect(() => setLimit(50), [server, query])
  async function clear() {
    if (busy) return
    setBusy(true)
    setError("")
    try {
      await call("agent_clear_activity")
      setSelected("")
      setQuery("")
      setConfirm(false)
      local.refresh()
    } catch (e) {
      setError(t(String(e)))
    } finally {
      setBusy(false)
    }
  }
  if (local.error && !catalog)
    return (
      <div className="mcpError" role="alert">
        {t(local.error)}{" "}
        <button className="border" onClick={local.refresh}>
          {t("Retry")}
        </button>
      </div>
    )
  if (desktop && !catalog && !local.data)
    return (
      <p className="muted" role="status">
        {t("Checking…")}
      </p>
    )
  if (!hasActivity || (host && !names.has(host)))
    return (
      <div className="mcpActivity">
        <Row
          title={t("No activity yet")}
          help={t("What agents run, change and report appears here and on each server.")}
        />
      </div>
    )
  return (
    <div className="mcpActivity">
      {!host && (
        <Row title={t("Server")} help={t("Show what agents did on one server or all servers.")}>
          <select
            aria-label={t("Server")}
            value={server}
            onChange={(e) => setSelected(e.currentTarget.value)}
            title={names.get(server) || t("All Servers")}
          >
            <option value="">{t("All Servers")}</option>
            {[...names]
              .sort((a, b) => a[1].localeCompare(b[1], language, { numeric: true }))
              .map(([id, name]) => (
                <option key={id} value={id}>
                  {visible(name)}
                </option>
              ))}
          </select>
        </Row>
      )}
      <input
        type="search"
        className="mcpSearch"
        value={query}
        aria-label={t("Search activity")}
        title={t("Search tasks, clients, devices or commands")}
        placeholder={t("Search tasks, clients, devices or commands")}
        onChange={(e) => setQuery(e.currentTarget.value)}
      />
      {groups.length === 0 && <p className="muted">{t("No matching activity")}</p>}
      {groups.slice(0, limit).map((group) => (
        <ActivityEntry key={group[0].id} steps={group} names={names} host={server} />
      ))}
      <div className="mcpActivityActions">
        {groups.length > limit && (
          <button className="settingsButton" onClick={() => setLimit((v) => v + 50)}>
            {t("Show more")}
          </button>
        )}
        {!host && (
          <button
            className="settingsButton"
            onClick={() => {
              setError("")
              setConfirm(true)
            }}
          >
            {t("Clear Activity…")}
          </button>
        )}
      </div>
      {confirm && (
        <Modal title={t("Clear all agent activity?")} close={busy ? undefined : () => setConfirm(false)}>
          <div className="sheetBody">
            <p>
              {t(
                "This removes activity for all servers on this device, including records hidden by filters. Other devices keep their history.",
              )}
            </p>
            {error && (
              <p className="mcpError" role="alert">
                {error}
              </p>
            )}
          </div>
          <footer>
            <button className="border" disabled={busy} onClick={() => setConfirm(false)}>
              {t("Cancel")}
            </button>
            <button className="primary destructive" disabled={busy} onClick={() => void clear()}>
              {t("Clear")}
            </button>
          </footer>
        </Modal>
      )}
    </div>
  )
}
