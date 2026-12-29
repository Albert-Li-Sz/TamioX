import { useEffect, useState } from "react"
import { call, desktop, t, load } from "./api"
import { ShieldCheck } from "lucide-react"

type Request = { id: string; task: string; client: string; tool: string; targets: string[]; detail: string }
type Step = Omit<Request, "targets"> & { hosts: string[]; time: number; outcome: string }
type Status = { enabled: boolean; executable: string; request?: Request }
export function AgentMode({ standard }: { standard: React.ReactNode }) {
  const [status, setStatus] = useState<Status>(),
    [error, setError] = useState("")
  useEffect(() => {
    if (!desktop) return
    let live = true,
      timer: number
    const check = () =>
      call<Status>("agent_status")
        .then((data) => {
          if (!live) return
          setStatus(data)
          if (data.enabled) timer = window.setTimeout(check, 500)
        })
        .catch((e) => setError(String(e)))
    void check()
    return () => {
      live = false
      clearTimeout(timer)
    }
  }, [])
  if (!desktop || (status && !status.enabled)) return standard
  const request = status?.request
  const decide = (allow: boolean) =>
    void call("decide", { id: request?.id, allow })
      .then(() => {
        setStatus((s) => s && { ...s, request: undefined })
        setError("")
      })
      .catch((e) => setError(String(e)))
  return (
    <main className="agentPage">
      <header data-tauri-drag-region="" />
      <section className="card">
        <div className="inline">
          <ShieldCheck />
          <strong>TamioX · MCP</strong>
        </div>
        {!request ? (
          <p>{t("Waiting for a request…")}</p>
        ) : (
          <>
            <h2>{t("Review this request")}</h2>
            <p>
              {request.client} · {request.tool}
            </p>
            <p>{request.task}</p>
            {request.targets.map((s, i) => (
              <code key={i}>{s}</code>
            ))}
            <pre dir="ltr">{request.detail}</pre>
            <footer>
              <button className="border" onClick={() => decide(false)}>
                {t("Decline")}
              </button>
              <button className="primary" onClick={() => decide(true)}>
                {t("Allow once")}
              </button>
            </footer>
          </>
        )}
        {error && <p className="error">{error}</p>}
      </section>
    </main>
  )
}
export function Activity({ host }: { host?: string }) {
  const [steps, setSteps] = useState<Step[]>([])
  useEffect(() => {
    const refresh = () =>
      void load()
        .then((c) => setSteps(c.activity ?? []))
        .catch(() => {})
    refresh()
    const timer = setInterval(refresh, 5000)
    return () => clearInterval(timer)
  }, [])
  const groups = new Map<string, Step[]>()
  for (const step of [...steps].reverse()) {
    if (host && !step.hosts.includes(host)) continue
    const k = JSON.stringify([step.client, step.task])
    if (!groups.has(k)) groups.set(k, [])
    groups.get(k)!.push(step)
  }
  return (
    <div className="activity">
      {!groups.size && <p>{t("No activity yet")}</p>}
      {[...groups].map(([key, items]) => (
        <details key={key}>
          <summary>
            {items[0].task} · {items[0].client} ({items.length})
          </summary>
          {items.map((item) => (
            <div className="step" key={item.id}>
              <strong>{item.tool}</strong> · {new Date(item.time).toLocaleString()}
              <pre>{item.detail}</pre>
              <small>{item.outcome}</small>
            </div>
          ))}
        </details>
      ))}
    </div>
  )
}
export function AgentSettings() {
  const [command, setCommand] = useState("")
  useEffect(() => {
    if (desktop) void call<Status>("agent_status").then((s) => setCommand(s.executable))
  }, [])
  return (
    <>
      <h2>MCP</h2>
      <div className="card preferences">
        <p>{t("Launch with --mcp over stdio. Each request opens an approval in a separate window.")}</p>
        {command && <pre>{JSON.stringify({ command, args: ["--mcp"] }, null, 2)}</pre>}
        <h2>{t("Activity")}</h2>
        <Activity />
      </div>
    </>
  )
}
