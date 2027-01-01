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
import { ChevronRight, ShieldCheck, Sparkles } from "lucide-react"
import { call, desktop, language, load, t, writeClipboard } from "./api"
import { GroupSelect } from "./ServerPicker"
import { Modal } from "./EditorFrame"
import { displayName, usePreferences } from "./preferences"
import { formatPlan } from "./mcpPlan"
import {
  activityHosts,
  activityPreview,
  approvalSeconds,
  completedQuery,
  groupActivity,
  mcpConfig,
  relativeActivityTime,
  taskId,
  taskTime,
  visible,
  type Step,
  type SkillClient,
} from "./agentModel"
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
type Decision = "deny" | "once" | "timed" | "always"
type Grant = { id: string; client: string; source: string; expiresAt: number | null; superseded: boolean }
type Status = {
  enabled: boolean
  running: boolean
  executable: string
  request?: Request | null
  queued: number
  deadline: number
  grants: Grant[]
  error?: string | null
}

async function readStatus(): Promise<Status> {
  // Native expiry uses a monotonic clock. Avoid moving a deadline when
  // the user changes the system date while the approval sheet is open.
  const start = performance.now()
  const data = await call<Omit<Status, "deadline"> & { remainingMs: number | null }>("agent_status")
  return { ...data, deadline: start + (data.remainingMs ?? 0) }
}
export const AgentContext = createContext<ReturnType<typeof useDesktopData<Status>> | null>(null)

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
      {request && state.data && (
        <Approval
          key={request.id}
          request={request}
          deadline={state.data.deadline}
          queued={state.data.queued}
          refresh={state.refresh}
        />
      )}
    </AgentContext.Provider>
  )
}

function Approval({
  request,
  deadline,
  queued,
  refresh,
}: Pick<Status, "deadline" | "queued"> & { request: Request; refresh: () => void }) {
  usePreferences()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState("")
  const [resolved, setResolved] = useState(false)
  const [durationHours, setDurationHours] = useState("1")
  const [choice, choose] = useState("once")
  const [confirmed, confirmAlways] = useState(false)
  const [left, setLeft] = useState(() => approvalSeconds(deadline, performance.now()))
  useEffect(() => {
    let timer: number | undefined
    function tick() {
      const remaining = approvalSeconds(deadline, performance.now())
      setLeft(remaining)
      if (remaining > 0) timer = window.setTimeout(tick, 250)
      else timer = window.setTimeout(refresh, 250)
    }
    tick()
    return () => window.clearTimeout(timer)
  }, [deadline, refresh])
  const { summary, detail } = useMemo(
    () => formatPlan(request.tool, request.summary, request.detail),
    [request, language],
  )
  if (resolved) return null
  const remember = request.remember && !!request.source
  const decide = async (decision: Decision, durationMs?: number) => {
    if (busy) return
    if (performance.now() >= deadline) return refresh()
    setBusy(true)
    try {
      await call("decide", { id: request.id, decision, durationMs })
      setResolved(true)
    } catch (e) {
      setError(t(String(e)))
      setBusy(false)
    } finally {
      refresh()
    }
  }
  const hours = Number(choice === "custom" ? durationHours : choice)
  const validDuration = Number.isInteger(hours) && hours >= 1 && hours <= 720
  return (
    <Modal
      title={t("Review MCP request")}
      subtitle={t("{seconds} s left · {count} more waiting")
        .replace("{seconds}", String(left))
        .replace("{count}", String(queued))}
      wide
      close={busy ? undefined : () => void decide("deny")}
    >
      <div className="sheetBody mcpApproval">
        <div className="mcpHeading">
          <ShieldCheck aria-hidden />
          <strong>{visible(summary || request.tool)}</strong>
        </div>
        <dl>
          <dt>{t("Client name")}</dt>
          <dd>
            <bdi>
              {request.client === "Unnamed MCP client" ? t("Unnamed MCP client") : visible(request.client)}
            </bdi>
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
                "A timed approval and Always Allow cover future requests for this client version. Revoke access in Settings → MCP.",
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
        {remember && (
          <div className="grantChoices" role="group" aria-label={t("Access duration")}>
            {[["once", "Once"], ["1", "1 hour"], ["4", "4 hours"], ["custom", "Custom"], ["always", "Always Allow"]].map(([id, label]) => (
              <button type="button" key={id} className="grantOption" aria-pressed={choice === id} disabled={busy || !left}
                onClick={() => { choose(id); confirmAlways(false) }}>{t(label)}</button>
            ))}
          </div>
        )}
        {choice === "custom" && (
          <label className="inline">
            {t("Hours")}
            <input type="number" min="1" max="720" step="1" value={durationHours}
              aria-label={t("Authorization duration in hours")}
              onChange={(event) => setDurationHours(event.target.value)} />
            <small>1–720</small>
          </label>
        )}
        {choice === "always" && (
          <label className="inline">
            <input type="checkbox" checked={confirmed} onChange={(e) => confirmAlways(e.target.checked)} />
            {t("Allow this client version on all servers until revoked.")}
          </label>
        )}
        <div className="inline">
          <button className="border" disabled={busy || !left} onClick={() => void decide("deny")}>{t("Deny")}</button>
          <span className="grow" />
          <button className="primary"
            disabled={busy || !left || (choice === "always" ? !confirmed : choice !== "once" && !validDuration)}
            onClick={() => void (choice === "always" || choice === "once" ? decide(choice) : decide("timed", hours * 3_600_000))}>
            {choice === "once" ? t("Allow once") : choice === "always" ? t("Always Allow") :
              validDuration ? t("Allow for {hours} h").replace("{hours}", String(hours)) : t("Set duration")}
          </button>
        </div>
      </footer>
    </Modal>
  )
}

const serverDescription =
  "With your approval, agents can read server details, live status and activity, run commands and manage servers, SSH identities, snippets and port forwards. TamioX logs access and never shares saved passwords or private keys."
const approvalDescription =
  "Reads and activity reports also require approval. Each request expires after two minutes in the queue. Remembered access applies to one client version on all servers. Some actions always require separate approval. Turning off MCP clears timed grants."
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
    "Set duration",
    "Hours",
    "Authorization duration in hours",
    "Always Allow",
    "Model Context Protocol",
    "AI",
    "Codex",
    "Google Antigravity",
    serverDescription,
    approvalDescription,
  ],
  [
    "Set Up an Agent",
    "Codex",
    "Google Antigravity",
    "TamioX skill",
    "Install Skill",
    "Update Skill…",
    "Moving from Tamio",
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
function matches(words: string[], query: string, grants?: Grant[]) {
  const terms = ["MCP", "AI agent", ...words]
    .flatMap((word) => [word, t(word)])
    .concat(words === sections[0] ? (grants ?? []).map((grant) => grant.client) : [])
    .join(" ")
    .toLowerCase()
  return query
    .trim()
    .toLowerCase()
    .split(/\s+/)
    .every((word) => terms.includes(word))
}
export function useMatchesMcpSettings() {
  const grants = useContext(AgentContext)?.data?.grants
  return useCallback((query: string) => sections.some((words) => matches(words, query, grants)), [grants])
}

export function AgentSettings({ catalog, query = "" }: { catalog?: Catalog; query?: string }) {
  const shared = useContext(AgentContext)
  const standalone = useDesktopData("agent-changed", readStatus, !shared)
  const state = shared ?? standalone
  return (
    <>
      {sections.map(
        (words, index) =>
          matches(words, query, state.data?.grants) && (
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
  const status = error || data?.error || !desktop
    ? "Unavailable"
    : !data || (data.enabled && !data.running)
      ? "Checking…"
      : data.running ? "Running" : "Off"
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
            {t(status)}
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
              {grant.superseded
                ? t("Inactive. The application changed. Review the new version before granting access again.")
                : grant.expiresAt === null
                  ? t("Always allowed for this version of the application.")
                  : t("Allowed for this version until {time}.").replace(
                      "{time}",
                      new Date(grant.expiresAt).toLocaleTimeString(language, {
                        hour: "2-digit",
                        minute: "2-digit",
                      }),
                    )}
              {(grant.superseded || (count.get(grant.client) ?? 0) > 1) && (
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

function CopyButton({ text, label = "Copy", copied }: { text: string; label?: string; copied?: () => void }) {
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
      copied?.()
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

function CopyRow({ title, help, text, copied }: { title: string; help: string; text: string; copied?: () => void }) {
  return (
    <Row title={t(title)} help={t(help)} className="mcpCopyRow">
      <div className="mcpCopy">
        <pre dir="ltr">{text}</pre>
        <CopyButton key={text} text={text} copied={copied} />
      </div>
    </Row>
  )
}

type SkillStatus = { state: "installed" | "missing" } | { state: "different"; revision: string }

function Setup({ data, error: unavailable, refresh }: ReturnType<typeof useDesktopData<Status>>) {
  const executable = data?.executable ?? ""
  const [client, setClient] = useState<SkillClient>("codex")
  const [busy, setBusy] = useState(false)
  const [status, setStatus] = useState<SkillStatus>()
  const [checkFailure, setCheckFailure] = useState("")
  const [confirm, setConfirm] = useState<string>()
  const [backup, setBackup] = useState("")
  const [error, setError] = useState("")
  const { codex, antigravity, command, guide, skill, config } = mcpConfig(executable, client)
  useEffect(() => {
    if (!desktop || busy) return
    let current = true
    const check = () => {
      void call<SkillStatus>("agent_skill_status", { client })
        .then((value) => {
          if (current) {
            setStatus(value)
            setCheckFailure("")
          }
        })
        .catch((e) => {
          if (current) {
            setStatus(undefined)
            setCheckFailure(String(e))
          }
        })
    }
    check()
    window.addEventListener("focus", check)
    return () => {
      current = false
      window.removeEventListener("focus", check)
    }
  }, [client, busy])
  function choose(next: SkillClient) {
    if (busy || client === next) return
    setClient(next)
    setCheckFailure("")
    setError("")
    setStatus(undefined)
    setConfirm(undefined)
    setBackup("")
  }
  const fields: Record<string, string> = {
    skill,
    guide,
    config: JSON.stringify({ command: executable, args: ["--mcp"] }),
    url: "https://github.com/Albert-Li-Sz/TamioX/blob/main/skills/tamiox/SKILL.md",
  }
  const prompt = t(
    "Connect to the TamioX stdio MCP server using {config}. Read the skill at {skill}. If it is missing, run {guide} to read the bundled guide or see {url}. Check get_activity before working on each server. Use run_command or run_snippet and give related steps the same task. Report changes made outside TamioX with log_activity. Wait for my approval and keep credentials out of commands and logs.",
  ).replace(/\{(skill|guide|config|url)\}/g, (_, key: string) => fields[key])
  async function install(revision?: string) {
    if (busy) return
    setBusy(true)
    setError("")
    setConfirm(undefined)
    setBackup("")
    try {
      const saved = await call<string | null>("agent_install_skill", { client, revision })
      if (saved) setBackup(skill.replace(/SKILL\.md$/, "") + saved)
      setStatus({ state: "installed" })
    } catch (e) {
      setError(String(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <>
      {executable ? (
        <>
          <Row
            title={t("Moving from Tamio")}
            help={t("Replace your client's old tamio entry with tamiox and the --mcp argument. Copying a client configuration selects its skill below.")}
          />
          <CopyRow title="Codex" help="Add to ~/.codex/config.toml." text={codex} copied={() => choose("codex")} />
          <CopyRow
            title="Google Antigravity"
            help="Add this JSON to ~/.gemini/config/mcp_config.json."
            text={antigravity}
            copied={() => choose("antigravity")}
          />
        </>
      ) : (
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
      )}
      <Row
        title={t("TamioX skill")}
        help={
          <>
            {t(skillDescription)}
            <span className="mcpSkillPath" role="status">
              {status?.state === "installed" && t("Installed") + " · "}
              {status?.state === "different" && t("A different version is installed.") + " "}
              {skill}
            </span>
            {backup && (
              <span className="mcpSkillPath">{t("Saved a backup at {path}").replace("{path}", backup)}</span>
            )}
            {(error || checkFailure) && (
              <span className="mcpError" role="alert">
                {t(error || checkFailure)}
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
            onChange={(e) => choose(e.currentTarget.value === "antigravity" ? "antigravity" : "codex")}
          >
            <option value="codex">Codex</option>
            <option value="antigravity">Google Antigravity</option>
          </select>
          {executable && <CopyButton key={client} text={command} label="Copy Command" />}
          <button
            className="primary"
            disabled={!desktop || busy}
            onClick={() => status?.state === "different" ? setConfirm(status.revision) : void install()}
          >
            {t(busy ? "Installing…" : status?.state === "different" ? "Update Skill…" : "Install Skill")}
          </button>
        </div>
      </Row>
      {executable && (
        <>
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
      )}
      {confirm && (
        <Modal title={t("Update the TamioX skill?")} close={() => setConfirm(undefined)}>
          <div className="sheetBody">
            <p>{t("TamioX will keep your current file in a backup folder and install the bundled version. Your edits will only be in the backup.")}</p>
            <code>{skill}</code>
          </div>
          <footer>
            <button className="border" onClick={() => setConfirm(undefined)}>{t("Cancel")}</button>
            <button className="primary" onClick={() => void install(confirm)}>{t("Back Up and Update")}</button>
          </footer>
        </Modal>
      )}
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
  const label = relativeActivityTime(seconds, relativeTime[language])
  return <time title={date.toLocaleString(language)}>{label}</time>
}

function outcome(step: Step, host: string) {
  const result = host && step.results?.find((result) => result.host === host)
  if (result) return result.exitCode == null ? t("No exit code") : t("Exit code") + " " + result.exitCode
  if (
    step.tool === "report" &&
    ![
      "reported",
      "Pending",
      "Declined",
      "Interrupted",
      "Timed out",
      "Cancelled",
      "Authorization revoked",
    ].includes(step.outcome)
  )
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

function activityPlan(step: Step) {
  return formatPlan(step.tool, step.summary || "", step.detail)
}

function ActivityEntry({ steps, names, host }: { steps: Step[]; names: Map<string, string>; host: string }) {
  const first = steps[0]
  const last = steps[steps.length - 1]
  const targets = [...new Set(steps.flatMap(activityHosts))]
  const scope = targets.length > 1 ? "" : host
  const title = first.task || activityPlan(first).summary || first.tool
  const [open, setOpen] = useState(false)
  const preview = useMemo(() => (open ? "" : activityPreview(steps, activityPlan)), [steps, open, language])
  const meta = [
    first.client,
    first.device,
    !scope && targets.map((id) => names.get(id)).join(", "),
    steps.some((step) => step.tool === "report") && t("Client report"),
    outcome(last, scope),
  ]
    .filter(Boolean)
    .join(" · ")
  return (
    <div className="mcpEntry">
      <details onToggle={(e) => setOpen(e.currentTarget.open)}>
        <summary>
          <div className="mcpActivityLabel">
            <strong>
              <ChevronRight aria-hidden />
              {visible(title)}
              {steps.length > 1 && <small>{steps.length}</small>}
            </strong>
            <small
              className={
                /^(declin|deni|fail|error|timed out|cancelled|authorization revoked)/i.test(last.outcome)
                  ? "mcpDeclined"
                  : undefined
              }
            >
              {visible(meta)}
            </small>
          </div>
          <ActivityTime time={taskTime(steps)} />
        </summary>
        {open &&
          steps.map((step) => {
            const { summary, detail } = activityPlan(step)
            return (
              <div className="mcpStep" key={step.id}>
                <strong>{visible(summary || step.tool)}</strong>
                <small>
                  {visible(
                    [
                      step.tool === "report" ? t("Client report") : step.summary && step.tool,
                      new Date(step.time).toLocaleString(language),
                      !scope && step.hosts.map((id) => names.get(id)).join(", "),
                      outcome(step, scope),
                    ]
                      .filter(Boolean)
                      .join(" · "),
                  )}
                </small>
                {detail && <pre dir="ltr">{visible(detail)}</pre>}
                {step.results?.map((result, i) => (
                  <div key={i} className="mcpResult">
                    <span>{visible(names.get(result.host) || t("Server"))}</span>
                    <small>
                      {result.exitCode == null ? t("No exit code") : t("Exit code") + " " + result.exitCode}
                    </small>
                    {result.tail && (
                      <>
                        <small>{t("Output tail")}</small>
                        <pre dir="ltr">{visible(result.tail)}</pre>
                      </>
                    )}
                  </div>
                ))}
              </div>
            )
          })}
      </details>
      {preview && (
        <pre className="mcpPreview" dir="ltr">
          {visible(preview)}
        </pre>
      )}
    </div>
  )
}

export function Activity({ host, catalog }: { host?: string; catalog?: Catalog }) {
  const local = useDesktopData("catalog-changed", load, !catalog)
  const data = catalog ?? local.data ?? empty
  const { redact, language: preferenceLanguage } = usePreferences()
  const [selected, setSelected] = useState("")
  const [query, setQuery] = useState("")
  const [showReads, setShowReads] = useState(false)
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
    const steps: Step[] = data.activity ?? []
    for (const step of steps) {
      const remember = (id: string, name?: string) => {
        const fallback =
          redact === "none" ? name || names.get(id) || id : t("Server") + " · " + id.slice(0, 5)
        names.set(id, fallback)
      }
      step.priorHosts?.forEach(([id, name]) => remember(id, name))
      step.hosts.forEach((id, i) => remember(id, step.hostNames?.[i]))
    }
    for (const h of data.hosts) {
      if (names.has(h.id)) names.set(h.id, displayName(h, redact))
    }
    return names
  }, [data, redact, preferenceLanguage])
  const [group, setGroup] = useState<string>()
  const [removed, setRemoved] = useState(false)
  const saved = data.hosts.filter((h) => names.has(h.id))
  const byId = new Map(saved.map((h) => [h.id, h.group || ""]))
  const missing = names.size > byId.size
  const inGroup = (id: string) => removed ? !byId.has(id) : group !== undefined && byId.get(id) === group
  const server = host ?? (names.has(selected) && inGroup(selected) ? selected : "")
  const matching = useMemo(
    () => groupActivity(data.activity ?? [], server, query, names),
    [data, server, query, names],
  )
  const actions = useMemo(() => matching.filter((group) => !completedQuery(group)), [matching])
  const groups = showReads ? matching : actions
  useEffect(() => setLimit(50), [server, query, showReads])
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
  if (host && !names.has(host))
    return (
      <div className="empty mcpServerEmpty">
        <Sparkles aria-hidden />
        <strong>{t("No activity yet")}</strong>
        <span>{t("Commands, changes and reports involving this server appear here.")}</span>
      </div>
    )
  if (!hasActivity)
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
        <Row title={t("Group")}>
          <GroupSelect hosts={saved} value={removed ? undefined : group}
            change={(value) => { setGroup(value); setSelected(""); setRemoved(false) }} />
          {missing && <button className="border" aria-pressed={removed}
            onClick={() => { setRemoved(!removed); setSelected("") }}>{t("Removed servers")}</button>}
        </Row>
      )}
      {!host && (
        <Row
          title={t("Server")}
          help={t("Filter by server to see complete tasks, including steps on other servers.")}
        >
          <select
            aria-label={t("Server")}
            disabled={!removed && group === undefined}
            value={server}
            onChange={(e) => setSelected(e.currentTarget.value)}
            title={names.get(server) || t("All Servers")}
          >
            <option value="">{t("All Servers")}</option>
            {[...names].filter(([id]) => inGroup(id))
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
      {matching.length > actions.length && (
        <label className="mcpReads">
          <input
            type="checkbox"
            checked={showReads}
            onChange={(e) => setShowReads(e.currentTarget.checked)}
          />
          {t("Show successful read-only tasks ({count})").replace(
            "{count}",
            String(matching.length - actions.length),
          )}
        </label>
      )}
      {groups.length === 0 && (
        <p className="muted">
          {matching.length ? t("Only read-only tasks match.") : t("No matching activity")}
        </p>
      )}
      {groups.slice(0, limit).map((group) => (
        <ActivityEntry key={taskId(group)} steps={group} names={names} host={server} />
      ))}
      {!host && (
        <p className="muted mcpRetention">
          {t(
            "This device keeps up to 5,000 tasks and the last 100 steps per task. Older history is removed sooner if it reaches 16 MiB.",
          )}
        </p>
      )}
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
