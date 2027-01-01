import type { Forward, Host } from "./model"

export function selectedRange(order: string[], anchor: string, target: string) {
  const a = order.indexOf(anchor)
  const b = order.indexOf(target)
  if (b < 0) return []
  if (a < 0) return [target]
  return order.slice(Math.min(a, b), Math.max(a, b) + 1)
}

export function rowTarget(order: string[], current: string, key: string) {
  const index = order.indexOf(current)
  if (index < 0) return
  if (key === "Home") return order[0]
  if (key === "End") return order.at(-1)
  if (key === "ArrowUp") return order[Math.max(index - 1, 0)]
  if (key === "ArrowDown") return order[Math.min(index + 1, order.length - 1)]
}

// Select All in a filtered picker should leave choices from previous searches intact.
export function toggleVisible(selected: Set<string>, visible: { id: string }[]) {
  const next = new Set(selected)
  const remove = visible.every(({ id }) => next.has(id))
  for (const { id } of visible) {
    if (remove) next.delete(id)
    else next.add(id)
  }
  return next
}

export function matchesHost(host: Host, query: string) {
  const phrase = query.trim().toLowerCase()
  if (!phrase) return true
  const fields = [
    host.name, host.address, String(host.port), host.group, host.comment, host.banner, host.proxy,
    ...host.tags.split(","),
  ]
  return fields.some((field) => field?.toLowerCase().includes(phrase))
}

// Reserve space for the name, endpoint and actions first. A skipped wide
// column can leave enough room for a narrower one later in the table.
export function serverColumns(width: number) {
  let room = width - (180 + 150 + 220 + 24)
  function fits(column: number) {
    if (room < column) return false
    room -= column
    return true
  }
  return {
    cpu: fits(70),
    memory: fits(70),
    disk: fits(70),
    network: fits(150),
    identity: fits(130),
    last: fits(110),
  }
}

export function serverRate(bytes?: number) {
  if (bytes == null || !Number.isFinite(bytes)) return "—"
  const units = ["B", "KB", "MB", "GB", "TB", "PB"]
  let value = Math.max(0, bytes)
  let unit = 0
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000
    unit++
  }
  return (unit === 0 || value >= 100 ? Math.round(value) : value.toFixed(1)) + " " + units[unit] + "/s"
}

export function hostPort(name: string, port: number) {
  const address = name.includes(":") && !name.startsWith("[") ? "[" + name + "]" : name
  return address + ":" + port
}

export function ruleForCommand(rule: Forward, assignedPort?: number) {
  // A remote listener may ask OpenSSH to allocate a port. Local listeners need the actual bound port.
  if (rule.remote || rule.listen !== 0) return rule
  return assignedPort ? { ...rule, listen: assignedPort } : undefined
}

const timeUnits = [
  [365 * 86400, "year"],
  [30 * 86400, "month"],
  [7 * 86400, "week"],
  [86400, "day"],
  [3600, "hour"],
  [60, "minute"],
] as const

export function relativeTime(lastUsed: number | undefined, now: number, formatter: Intl.RelativeTimeFormat) {
  if (
    lastUsed == null ||
    !Number.isFinite(lastUsed) ||
    lastUsed < 31536000000 ||
    lastUsed > 8640000000000000
  ) {
    return "Never"
  }
  const seconds = (lastUsed - now) / 1000
  for (const [span, unit] of timeUnits) {
    if (Math.abs(seconds) >= span) return formatter.format(Math.trunc(seconds / span), unit)
  }
  return "Now"
}

const durationFormats = new Map<string, Intl.NumberFormat>()
export function uptime(seconds: number, locale: "en" | "zh") {
  const minutes = Math.max(1, Math.floor(seconds / 60))
  const values = [
    [Math.floor(minutes / 1440), "day"],
    [Math.floor((minutes % 1440) / 60), "hour"],
    [minutes % 60, "minute"],
  ] as const
  return values
    .filter(([n]) => n > 0)
    .slice(0, 2)
    .map(([n, unit]) => {
      const key = locale + unit
      let format = durationFormats.get(key)
      if (!format) {
        format = new Intl.NumberFormat(locale, { style: "unit", unit, unitDisplay: "narrow" })
        durationFormats.set(key, format)
      }
      return format.format(n)
    })
    .join(" ")
}

export function serverGroups<T extends { group: string }>(servers: T[]) {
  const groups = new Map<string, T[]>()
  for (const server of servers) {
    const group = server.group || ""
    if (!groups.has(group)) groups.set(group, [])
    groups.get(group)!.push(server)
  }
  return new Map([...groups].sort(([a], [b]) => a && b ? a.localeCompare(b) : Number(!a) - Number(!b)))
}
