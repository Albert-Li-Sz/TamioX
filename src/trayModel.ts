import type { Catalog, Host, Metric } from "./model"

const trayCollators = {
  zh: new Intl.Collator("zh-CN", { numeric: true, sensitivity: "base" }),
  en: new Intl.Collator("en", { numeric: true, sensitivity: "base" }),
}

type Translate = (key: string) => string
type Session = {
  id: string
  host?: string
  binding?: { host: string; endpoint: string; username: string; account?: string }
}
type Redaction = "none" | "sensitive" | "all"

function pinAvailability(catalog: Catalog) {
  const permitted = catalog.automaticIdentities && new Set(catalog.automaticIdentities)
  const identities = new Map<string, boolean>()
  let automatic = false
  let automaticWithUser = false
  for (const identity of catalog.identities) {
    if (!["agent", "key", "password"].includes(identity.auth)) continue
    const hasUser = !!identity.username?.trim()
    identities.set(identity.id, hasUser)
    if (identity.automatic && (!permitted || permitted.has(identity.id))) {
      automatic = true
      automaticWithUser ||= hasUser
    }
  }
  return (host: Host) => {
    if (host.auth === "pending") return false
    if (host.auth === "auto") return host.username.trim() ? automatic : automaticWithUser
    if (host.auth === "identity") {
      return host.username.trim() ? identities.has(host.identity) : !!identities.get(host.identity)
    }
    return true
  }
}

export function canPinHost(catalog: Catalog, host: Host) {
  return pinAvailability(catalog)(host)
}

// Cocoa owns Cmd+0 outside a terminal. Inside it, even the default reset
// binding must reach xterm, just like a custom binding or an explicit unbind.
export function trayShortcuts(active: boolean, overrides: { find: boolean }) {
  return { find: active && overrides.find, zoom: active }
}

function sessionLabel(shell: Session, host: Host) {
  const bound = shell.binding
  if (!bound || bound.host !== host.id) return host.name || host.address
  // A session can outlive a server edit. Use the address and authenticated
  // account bound at connection time, never a different saved destination.
  const endpoint = /^\[(.+)\]:(\d+)$/.exec(bound.endpoint)
  if (!endpoint) return host.name || host.address
  const [, address, port] = endpoint
  const user = bound.account || bound.username
  const target = (user ? user + "@" : "") + (address.includes(":") ? "[" + address + "]" : address)
  return [host.name, target, port === "22" ? "" : "-p " + port].filter(Boolean).join(" ")
}

// Only send display labels and opaque IDs to the native menus. A terminal title
// from OSC, the initial command and SSH errors can contain sensitive information.
export function trayEntries(
  catalog: Catalog,
  shells: Session[],
  redact: Redaction,
  language: string,
  t: Translate,
  flag: (region: string) => string,
  mac = false,
) {
  const eligible = pinAvailability(catalog)
  const servers = catalog.hosts.map((host, index) => {
    const hide =
      redact === "all" ||
      (redact !== "none" && (!host.name || host.name.toLowerCase().includes(host.address.toLowerCase())))
    const name = hide ? `${t("Server")} ${index + 1}` : host.name || host.address
    const prefix = redact === "none" ? flag(host.region ?? "") : ""
    const address = host.address.includes(":") ? `[${host.address}]` : host.address
    return {
      id: host.id,
      name: prefix && !name.startsWith(prefix) ? `${prefix} ${name}` : name,
      address: redact === "none" && host.pinned ? `${address}:${host.port}` : "",
      pinned: !!host.pinned,
      eligible: eligible(host),
    }
  })
  const collator = language === "zh" ? trayCollators.zh : trayCollators.en
  const names = new Map(servers.map((s) => [s.id, s.name]))
  const hosts = new Map(catalog.hosts.map((h) => [h.id, h]))
  const sortBy = new Map(catalog.hosts.map((h) => [h.id, h.name || h.address]))
  if (redact !== "all") servers.sort((a, b) => collator.compare(sortBy.get(a.id)!, sortBy.get(b.id)!))
  const seen = new Map<string, number>()
  const sessions = shells.map((s, i) => {
    const host = s.host && hosts.get(s.host)
    const name = !s.host
      ? mac
        ? t("This Mac")
        : t("Local Terminal")
      : redact === "none" && host
        ? sessionLabel(s, host)
        : names.get(s.host)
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
  if (!(seconds > 0)) return "—"
  const days = Math.floor(seconds / 86400)
  const hours = Math.floor(seconds / 3600) % 24
  const minutes = Math.floor(seconds / 60) % 60
  const parts = [days && days + t("d"), hours && hours + t("h"), minutes && minutes + t("min")].filter(
    Boolean,
  )
  return parts.length ? parts.slice(0, 2).join(" ") : "< 1" + t("min")
}

// Both SSH and OS messages can include endpoints and account names. Only
// publish diagnostic categories, never the underlying free-form error.
function offlineReason(error: string, t: Translate) {
  if (/host key changed|fingerprint mismatch/i.test(error))
    return t("Host key changed. Check the fingerprint in Settings.")
  if (/authentication failed|permission denied|authentication failure/i.test(error))
    return t("Authentication failed")
  if (/ssh agent|agent socket/i.test(error)) return t("Cannot connect to SSH agent")
  if (/timed out|timeout/i.test(error)) return t("SSH connection timed out.")
  if (/could not resolve|lookup address|no addresses found|name or service not known/i.test(error))
    return t("Could not resolve the SSH server address.")
  if (/connection refused|actively refused/i.test(error)) return t("Connection refused")
  if (/connection reset|connection aborted|broken pipe|session closed/i.test(error)) return t("Session closed")
  if (/unreachable|no route to host/i.test(error)) return t("Network unreachable")
  if (/handshake failed/i.test(error)) return t("SSH handshake failed")
  if (/identity not found|choose an authentication|enter a password or private key/i.test(error))
    return t("Set up login")
  if (/proxy command/i.test(error)) return t("Check the proxy command")
  return ""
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
  else if (sample?.error) status = [t("Offline"), offlineReason(sample.error, t)].filter(Boolean).join(" · ")
  else if (!sample?.time) status = t("Connecting…")

  const m = status ? undefined : sample
  const loads = (m?.load5 == null && m?.load15 == null ? [m?.load] : [m?.load, m?.load5, m?.load15])
    .map((n) => n?.toFixed(2) ?? "—")
    .join(" · ")
  const detail = [
    m?.load != null && t("Load") + " " + loads,
    m?.cores != null && t("Cores") + " " + m.cores,
    m?.uptime != null && t("Uptime") + " " + uptime(m.uptime, t),
  ]
    .filter(Boolean)
    .join("  ·  ")
  return {
    id: server.id,
    status,
    detail,
    loadSummary: [m?.load != null && "Load " + loads, m?.cores != null && m.cores + " cores"]
      .filter(Boolean)
      .join("   ·   "),
    uptime: m?.uptime,
    retainHistory: trusted && server.eligible && !!sample,
    time: m?.time,
    gauges: [m?.cpu, m?.memory, m?.disk],
    cache: m?.cache,
    traffic: [m?.down, m?.up],
    rates: [`↓ ${trayRate(m?.down)}`, `↑ ${trayRate(m?.up)}`],
  }
}
