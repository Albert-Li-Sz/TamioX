import type { Catalog, Metric } from "./model"

type Translate = (key: string) => string
type Session = { id: string; name: string; host?: string }
type Redaction = "none" | "sensitive" | "all"

// Only send display labels and opaque IDs to the native menus. A terminal title
// from OSC, the initial command and SSH errors can contain sensitive information.
export function trayEntries(
  catalog: Catalog,
  shells: Session[],
  redact: Redaction,
  language: string,
  t: Translate,
  flag: (name: string) => string,
) {
  const identities = new Set(catalog.identities.map((i) => i.id))
  const hasAutomatic = catalog.identities.some((i) => i.automatic)
  const servers = catalog.hosts.map((host, index) => {
    const hide =
      redact === "all" ||
      (redact !== "none" && (!host.name || host.name.toLowerCase().includes(host.address.toLowerCase())))
    const name = hide ? `${t("Server")} ${index + 1}` : host.name || host.address
    const prefix = hide ? "" : flag(name)
    const address = host.address.includes(":") ? `[${host.address}]` : host.address
    return {
      id: host.id,
      name: prefix ? `${prefix} ${name}` : name,
      address: redact === "none" && host.pinned ? `${address}:${host.port}` : "",
      pinned: !!host.pinned,
      eligible:
        host.auth !== "pending" &&
        (host.auth !== "identity" || identities.has(host.identity)) &&
        (host.auth !== "auto" || hasAutomatic),
    }
  })
  const collator = new Intl.Collator(language === "zh" ? "zh-CN" : "en", {
    numeric: true,
    sensitivity: "base",
  })
  const names = new Map(servers.map((s) => [s.id, s.name]))
  const sortBy = new Map(catalog.hosts.map((h) => [h.id, h.name || h.address]))
  if (redact !== "all") servers.sort((a, b) => collator.compare(sortBy.get(a.id)!, sortBy.get(b.id)!))
  const seen = new Map<string, number>()
  const sessions = shells.map((s, i) => {
    const name = !s.host ? t("Local Terminal") : redact === "none" ? sortBy.get(s.host) : names.get(s.host)
    const label = name || `${t("Session")} ${i + 1}`
    const count = (seen.get(label) ?? 0) + 1
    seen.set(label, count)
    return { id: s.id, name: count === 1 ? label : `${label} (${count})` }
  })
  return { servers, sessions }
}

// Match the decimal network rates shown in the original menu bar.
export function trayRate(bytes?: number) {
  if (bytes == null || !Number.isFinite(bytes)) return "—"
  let n = Math.max(0, bytes),
    unit = 0
  const units = ["B", "KB", "MB", "GB", "TB", "PB"]
  while (n >= 1000 && unit < units.length - 1) {
    n /= 1000
    unit++
  }
  return `${n.toFixed(unit && n < 100 ? 1 : 0)} ${units[unit]}/s`
}

function uptime(seconds: number, t: Translate) {
  const days = Math.floor(seconds / 86400)
  const hours = Math.floor(seconds / 3600) % 24
  const minutes = Math.floor(seconds / 60) % 60
  const parts = [days && days + t("d"), hours && hours + t("h"), minutes && minutes + t("min")].filter(
    Boolean,
  )
  return parts.length ? parts.slice(0, 2).join(" ") : "< 1" + t("min")
}

export function trayReading(
  server: { id: string; eligible: boolean },
  sample: Metric | undefined,
  trusted: boolean,
  t: Translate,
) {
  let status = ""
  if (!server.eligible) status = t("Set up login")
  else if (!trusted) status = t("Verify host key")
  else if (sample?.error) status = t("Offline")
  else if (!sample?.time) status = t("Connecting…")

  const m = status ? undefined : sample
  const loads = m?.load5 == null && m?.load15 == null ? [m?.load] : [m?.load, m?.load5, m?.load15]
  const detail = [
    m?.load != null && t("Load") + " " + loads.map((n) => n?.toFixed(2) ?? "—").join(" · "),
    m?.cores != null && t("Cores") + " " + m.cores,
    m?.uptime != null && t("Uptime") + " " + uptime(m.uptime, t),
  ]
    .filter(Boolean)
    .join("  ·  ")
  return {
    id: server.id,
    status,
    detail,
    time: m?.time,
    gauges: [m?.cpu, m?.memory, m?.disk],
    cache: m?.cache,
    traffic: [m?.down, m?.up],
    rates: [`↓ ${trayRate(m?.down)}`, `↑ ${trayRate(m?.up)}`],
  }
}
