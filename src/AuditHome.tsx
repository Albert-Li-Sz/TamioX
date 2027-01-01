import { useContext, useEffect, useState } from "react"
import { ArrowLeft, ChevronRight, Folder, History, PanelLeft, RefreshCw, Server, ShieldCheck } from "lucide-react"
import { AgentContext } from "./Agent"
import { Audit as ServerAudit } from "./Audit"
import { call, desktop, language, t } from "./api"
import { visible } from "./agentModel"
import { serverGroups } from "./managementModel"
import { displayName, usePreferences } from "./preferences"
import { SlidingSegments } from "./SlidingSegments"
import type { Host } from "./model"

function CurrentGrants() {
  const state = useContext(AgentContext)
  const [now, setNow] = useState(Date.now)
  const [busy, setBusy] = useState(false)
  const [message, setMessage] = useState("")
  const [editing, edit] = useState<{ id: string; hours: string }>()
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000)
    return () => window.clearInterval(timer)
  }, [])
  const grants = (state?.data?.grants ?? []).filter((g) => !g.superseded && (!g.expiresAt || g.expiresAt > now))
  async function change(id: string, previous?: number) {
    if (busy) return
    setBusy(true)
    setMessage("")
    try {
      if (previous) await call("agent_extend", { id, previous, hours: Number(editing?.hours) })
      else await call("agent_revoke", { id })
      edit(undefined)
      state?.refresh()
      setMessage(t(previous ? "Authorization extended" : "Authorization revoked"))
    } catch (e) {
      setMessage(t(String(e)))
      state?.refresh()
    } finally {
      setBusy(false)
    }
  }
  return (
    <>
      <p className="grantScope">{t("Access applies to this client version on all servers. Timed access ends when MCP stops or TamioX quits.")}</p>
      {(message || state?.error) && <p role="status">{message || state?.error}</p>}
      {!grants.length && <p className="card empty">{t("No current authorizations")}</p>}
      {grants.map((g) => {
        const left = g.expiresAt ? Math.ceil((g.expiresAt - now) / 1000) : 0
        const hours = Number(editing?.hours)
        return (
          <div className="grantCard card" key={g.id}>
            <ShieldCheck />
            <div className="grow">
              <strong><bdi>{visible(g.client)}</bdi></strong>
              <small><bdi>{visible(g.source)}</bdi></small>
              <small>{g.expiresAt ? new Date(g.expiresAt).toLocaleString(language) + " · " +
                [Math.floor(left / 3600), Math.floor(left / 60) % 60, left % 60].map((n) => String(n).padStart(2, "0")).join(":")
                : t("Always Allow")}</small>
            </div>
            {g.expiresAt && <button className="border" disabled={busy}
              onClick={() => edit(editing?.id === g.id ? undefined : { id: g.id, hours: "1" })}>
              {editing?.id === g.id ? t("Cancel") : t("Extend access")}
            </button>}
            <button className="danger border" disabled={busy} onClick={() => void change(g.id)}>{t("Revoke")}</button>
            {editing?.id === g.id && !!g.expiresAt && (
              <div className="grantTools inline">
                {[1, 4, 24].map((h) => (
                  <button key={h} className="border" aria-pressed={hours === h}
                    onClick={() => edit({ ...editing, hours: String(h) })}>
                    {t("+{hours} h").replace("{hours}", String(h))}
                  </button>
                ))}
                <input aria-label={t("Hours")} type="number" min="1" max="720" value={editing.hours}
                  onChange={(e) => edit({ ...editing, hours: e.target.value })} />
                <span>{t("Hours")}</span>
                <button className="primary" disabled={busy || !Number.isInteger(hours) || hours < 1 || hours * 3600 + left > 720 * 3600}
                  onClick={() => void change(g.id, g.expiresAt!)}>{t("Confirm")}</button>
                <small>{t("The remaining authorization cannot exceed 30 days.")}</small>
              </div>
            )}
          </div>
        )
      })}
    </>
  )
}

export function Audit({ hosts, ...props }: {
  hosts: Host[]
  sidebarCollapsed?: boolean
  onToggleSidebar?: () => void
  temporary?: boolean
}) {
  const [permissions, showPermissions] = useState(false)
  const [history, setHistory] = useState<Record<string, string>>({})
  const [error, setError] = useState("")
  const [revision, refresh] = useState(0)
  const [group, openGroup] = useState<string | null>()
  const [server, select] = useState<string>()
  const { redact } = usePreferences()
  const agent = useContext(AgentContext)
  useEffect(() => {
    if (!desktop || server !== undefined || permissions) return
    let active = true
    setError("")
    void call<Record<string, string>>("audit_servers").then(
      (value) => { if (active) setHistory(value) },
      (e) => { if (active) setError(t(String(e))) },
    )
    return () => { active = false }
  }, [revision, server, permissions])
  const groups = serverGroups(hosts)
  const label = (name: string) => !name ? t("Ungrouped") : redact === "none" ? name :
    t("Group") + " " + ([...groups.keys()].indexOf(name) + 1)
  const ids = new Set(hosts.map((h) => h.id))
  const removed = Object.entries(history).filter(([id]) => !ids.has(id))
  const historicalName = (id: string, name: string) => redact === "none" && name ? visible(name) : t("Server") + " · " + id.slice(0, 5)
  const items = group === null ? removed.map(([id, name]) => ({ id, name: historicalName(id, name) })) :
    (groups.get(group ?? "") ?? []).map((h) => ({ id: h.id, name: displayName(h, redact) }))
  const heading = group === null ? t("Removed servers") : group === undefined ? t("MCP Audit") : label(group)
  if (server !== undefined) {
    const host = hosts.find((h) => h.id === server)
    const title = !server ? t("System records") : host ? displayName(host, redact) : historicalName(server, history[server])
    return <ServerAudit {...props} serverId={server} title={title} back={() => select(undefined)} />
  }
  function row(key: string, name: string, count: number | undefined, action: () => void, Icon = Folder) {
    return <button key={key} className="auditChoice" onClick={action}>
      <Icon /><bdi className="grow">{name}</bdi><small>{count}</small><ChevronRight />
    </button>
  }
  return (
    <>
      <header className="workspaceToolbar auditToolbar" data-tauri-drag-region="">
        {props.sidebarCollapsed && <button className="icon reveal" title={t("Toggle Sidebar")} onClick={props.onToggleSidebar}><PanelLeft /></button>}
        <SlidingSegments>
          <button className={!permissions ? "active" : ""} onClick={() => { showPermissions(false); openGroup(undefined) }}>{t("Audit records")}</button>
          <button className={permissions ? "active" : ""} onClick={() => showPermissions(true)}>{t("Current authorizations")}</button>
        </SlidingSegments>
        <span className="grow" data-tauri-drag-region="" />
        <button className="icon" title={t("Refresh")} onClick={() => permissions ? agent?.refresh() : refresh((n) => n + 1)}><RefreshCw /></button>
      </header>
      <div className="page auditPage">
        <div className="auditHeading">
          {!permissions && group !== undefined && <button className="accent" onClick={() => openGroup(undefined)}><ArrowLeft />{t("Back")}</button>}
          <h1>{permissions ? t("Current authorizations") : heading}</h1>
        </div>
        {permissions ? <CurrentGrants /> : (
          <div className="auditDirectory card">
            {error && <p className="danger">{error}</p>}
            {group === undefined ? <>
              {[...groups].map(([name, list]) => row("group:" + name, label(name), list.length, () => openGroup(name)))}
              {!!removed.length && row("removed", t("Removed servers"), removed.length, () => openGroup(null))}
              {row("system", t("System records"), undefined, () => select(""), History)}
            </> : items.map((item) => row(item.id, item.name, undefined, () => select(item.id), Server))}
          </div>
        )}
      </div>
    </>
  )
}
