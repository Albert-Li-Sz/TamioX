import { createContext, useContext, useEffect, useState, useSyncExternalStore } from "react"
import { call, desktop, language, t } from "./api"
import { Modal } from "./EditorFrame"
import { displayName, usePreferences } from "./preferences"
import { alarm, collect, networkAlarm, type Alarm, type Peaks, type Rule } from "./historyModel"
import type { Host, Metric } from "./model"

const labels = ["CPU", "Memory", "Disk"]
const listeners = new Set<() => void>()
const cache = new Map<string, Map<number, Peaks>>()
const states = new Map<string, Alarm>()
let events: { host: string; time: number; what: string; event: string }[] = []
const subscribe = (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn) } }
const snapshot = () => events
const slot = () => Math.floor(Date.now() / 300000)
const initial: Rule = { threshold: 90, seconds: 60, cooldown: 15, muted: false }
const hostKey = (id: string) => "alarm-v1:" + id
const groupKey = (group: string) => "group-alarm-v1:" + group
type Rules = Record<string, Rule>
export const AlertSettings = createContext<{ alerts?: Rules; update: (patch: { alerts: Rules }) => void } | undefined>(undefined)
let rules: Rules = {}
function rule(key: string) { return rules[key] }
const groups = new Map<string, string>()
let interval = 3
export function useHistory(hosts: Host[], seconds: number, alerts?: Rules) {
  useEffect(() => {
    const next = alerts ?? {}
    const current = new Map(hosts.map(h => [h.id, h.group]))
    // Don't reset cooldowns for unrelated machines when a rule changes.
    for (const [host, group] of groups) {
      if (!current.has(host) || (rules[hostKey(host)] ?? rules[groupKey(group)]) !==
          (next[hostKey(host)] ?? next[groupKey(current.get(host)!)])) {
        labels.forEach((_, i) => states.delete(host + ":" + i))
        states.delete(host + ":offline")
      }
    }
    rules = next
    groups.clear()
    hosts.forEach(h => groups.set(h.id, h.group))
    interval = seconds
  }, [hosts, seconds, alerts])
  useEffect(() => {
    const timer = window.setInterval(() => { void flushHistory().catch(() => {}) }, 60000)
    function reset() { states.clear() }
    window.addEventListener("offline", reset)
    return () => {
      clearInterval(timer)
      window.removeEventListener("offline", reset)
    }
  }, [])
}

let lastNotice = 0
function record(host: string, config: Rule, what: string, event: string, time: number) {
  events = [{ host, time, event, what }, ...events].slice(0, 100)
  listeners.forEach(fn => fn())
  if (desktop && config.notify && time - lastNotice >= 5000) {
    lastNotice = time
    void call("notify_monitor", { chinese: language === "zh", recovered: event === "Recovered" }).catch(() => {})
  }
}

export function availability(host: string, failure: boolean | null) {
  const config = rule(hostKey(host)) ?? rule(groupKey(groups.get(host) ?? ""))
  if (!config?.network) return
  const id = host + ":offline"
  const now = Date.now()
  const { state, event } = networkAlarm(states.get(id) ?? {}, config, navigator.onLine, failure, now)
  states.set(id, state)
  if (event) record(host, config, "SSH connection", event === "Recovered" ? event : "Unreachable", now)
}

// Both views feed one five-minute peak; no additional connection or polling.
export function sample(host: string, metric: Metric) {
  if (metric.error) return
  availability(host, false)
  const peaks = collect(undefined, metric)
  if (!peaks.some(v => v !== null)) return
  const pending = cache.get(host) ?? new Map<number, Peaks>()
  const key = slot()
  pending.set(key, collect(pending.get(key), metric))
  if (pending.size > 2016) pending.delete(pending.keys().next().value!)
  cache.set(host, pending)
  const config = rule(hostKey(host)) ?? rule(groupKey(groups.get(host) ?? ""))
  if (!config) return
  const now = Date.now()
  peaks.forEach((value, i) => {
    const id = host + ":" + i
    const { state, event } = alarm(states.get(id) ?? {}, config, value, now, interval)
    states.set(id, state)
    if (!event) return
    record(host, config, labels[i], event, now)
  })
}

type Sample = [number, Peaks]
let writes = Promise.resolve()
function save(host: string, read = false, clear = false) {
  const samples: Sample[] = clear ? [] : [...cache.get(host) ?? []].filter(([s]) => s > slot() - 2016)
  cache.delete(host)
  const next = writes.then(() => call<Sample[]>("monitor_peaks", { host, samples, clear, read }))
  writes = next.then(() => {}, () => {
    const pending = cache.get(host) ?? new Map<number, Peaks>()
    for (const [s, values] of samples) {
      const [cpu, memory, disk] = values.map(v => v ?? undefined)
      pending.set(s, collect(pending.get(s), { cpu, memory, disk }))
    }
    if (pending.size) cache.set(host, pending)
  })
  return next
}
export async function flushHistory() {
  if (desktop) await Promise.all([...cache.keys()].map(host => save(host)))
  await writes
}

export function HistoryPanel({ host }: { host: Host }) {
  const settings = useContext(AlertSettings)
  const [open, show] = useState(false)
  const [data, setData] = useState<Sample[]>([])
  const [error, fail] = useState("")
  const [days, period] = useState(1)
  const [busy, wait] = useState(false)
  const [clear, confirm] = useState(false)
  const [group, choose] = useState(false)
  const target = group ? groupKey(host.group) : hostKey(host.id)
  const [config, configure] = useState<Rule>(initial)
  const [enabled, enable] = useState(false)
  const all = useSyncExternalStore(subscribe, snapshot)
  const logs = all.filter(v => v.host === host.id)
  const count = days * 288
  const first = slot() - count + 1
  const visible = data.filter(([s]) => s >= first)
  const { redact } = usePreferences()
  async function load(remove = false) {
    wait(true)
    fail("")
    try {
      const rows = await save(host.id, true, remove)
      setData(rows)
      if (remove) {
        events = events.filter(item => item.host !== host.id)
        listeners.forEach(fn => fn())
      }
    } catch (e) { fail(t(String(e))) }
    finally { wait(false); confirm(false) }
  }
  useEffect(() => {
    const current = settings?.alerts?.[target]
    configure(current ?? initial)
    enable(!!current)
  }, [target, open, settings?.alerts])
  function change(next?: Rule) {
    if (!settings) return fail(t("Could not save the alert rule."))
    const alerts = { ...settings.alerts }
    if (next) alerts[target] = next
    else delete alerts[target]
    settings.update({ alerts })
  }
  return <>
    <button className="border" onClick={() => { show(true); void load() }}>{t("History and alerts")}{logs.length ? " · " + logs.length : ""}</button>
    {open && <Modal wide title={t("History and alerts") + " · " + displayName(host, redact)} close={() => show(false)}>
      <div className="sheetBody">
        <div className="wbLine">
          {[1, 7].map(n => <button className={n === days ? "primary" : "border"} key={n} onClick={() => period(n)}>{t(n === 1 ? "24 hours" : "7 days")}</button>)}
          <button className="border" disabled={busy} onClick={() => void load()}>{t("Refresh")}</button>
          <button className="border" disabled={busy} onClick={() => confirm(true)}>{t("Clear history")}</button>
        </div>
        <small>{t("Five-minute peaks on this device. Gaps mean no samples.")}</small>
        {error && <span role="alert" className="danger">{error}</span>}
        {!visible.length && <p>{t(busy ? "Loading…" : "No samples yet.")}</p>}
        {!!visible.length && labels.map((label, i) => {
          const values = visible.flatMap(([s, v]) => v[i] == null ? [] : [{ s, y: v[i] }])
          const peak = values.reduce<(typeof values)[number] | undefined>((best, p) => !best || p.y > best.y ? p : best, undefined)
          return <div key={label}>
            <strong>{t(label)} · {peak ? peak.y + "%  " + new Date(peak.s * 300000).toLocaleString() : "—"}</strong>
            <svg style={{ display: "block", width: "100%", height: 76, background: "var(--sunken)" }} viewBox={"0 0 " + count + " 100"} preserveAspectRatio="none">
              {values.map(({ s, y }) => <rect key={s} x={s - first} y={100 - Math.max(y, 1)} width="1" height={Math.max(y, 1)} fill="var(--accent)">
                <title>{new Date(s * 300000).toLocaleString() + " · " + y + "%"}</title>
              </rect>)}
            </svg>
          </div>
        })}
        <div className="wbLine">
          <select aria-label={t("Alert scope")} value={group ? "group" : "host"} onChange={e => choose(e.target.value === "group")}>
            <option value="host">{t("This server")}</option><option value="group">{t("Entire group")}</option>
          </select>
          <label><input type="checkbox" checked={enabled} onChange={e => change(e.target.checked ? config : undefined)} /> {t("Threshold alert")}</label>
          {enabled && <label><input type="checkbox" checked={config.muted} onChange={e => change({ ...config, muted: e.target.checked })}/> {t("Mute")}</label>}
        </div>
        <small>{t("CPU, memory or disk. Server rules override group rules. Only active sampling counts.")}</small>
        {enabled && <div className="monStatus">
          {(["threshold", "seconds", "cooldown"] as const).map((k, i) =>
            <label key={k}>{t(["Threshold (%)", "Duration (s)", "Cooldown (min)"][i])}
              <select value={config[k]} onChange={e => change({ ...config, [k]: Number(e.target.value) })}>
                {[[50, 70, 80, 85, 90, 95, 99], [0, 15, 30, 60, 120, 300], [1, 5, 15, 30, 60]][i].map(n => <option key={n}>{n}</option>)}
              </select>
            </label>)}
        </div>}
        {enabled && <div className="wbLine">
          <label><input type="checkbox" checked={!!config.network} onChange={e => change({ ...config, network: e.target.checked })}/> {t("Alert when SSH is unreachable")}</label>
          <label><input type="checkbox" checked={!!config.notify} onChange={e => change({ ...config, notify: e.target.checked })}/> {t("Notify in background")}</label>
        </div>}
        {logs.map((e, i) => <small key={i}>{new Date(e.time).toLocaleString()} · {t(e.what)} · {t(e.event)}</small>)}
      </div>
      {clear && <Modal title={t("Clear history for this server?")} close={() => confirm(false)}>
        <footer><button className="border" onClick={() => confirm(false)}>{t("Cancel")}</button>
          <button disabled={busy} className="border danger" onClick={() => void load(true)}>{t("Clear history")}</button></footer>
      </Modal>}
    </Modal>}
  </>
}
