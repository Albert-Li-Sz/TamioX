import type { Forward } from "./model"

export interface ForwardStatus {
  id: string
  state: "starting" | "running" | "reconnecting" | "stopping" | "stopped" | "failed"
  port: number | null
  error: string | null
}

// Stop events remove entries. Remember even these IDs while the initial
// snapshot is in flight so an older reply cannot resurrect a listener.
export function mergeForwardStatuses(
  current: Map<string, ForwardStatus>,
  incoming: ForwardStatus[],
  changed?: Set<string>,
) {
  const next = new Map(current)
  for (const status of incoming) {
    if (changed?.has(status.id)) continue
    if (status.state === "stopped") next.delete(status.id)
    else next.set(status.id, status)
  }
  return next
}

// Older editors stored their generated placeholder as the label. It can
// already be stale, even when the user has never given this rule a name.
export function forwardLabel(rule: Forward) {
  const label = rule.name.trim()
  if (/^(?:Local|Remote|本地|远程) · \d{1,5} → \d{1,5}$/.test(label)) return ""
  if (/^\d{1,5} → [^\s]+:\d{1,5}$/.test(label)) return ""
  const generated = ":" + rule.listen + " → " + rule.destination + ":" + rule.port
  if (label.endsWith(generated)) return ""
  return label
}

export function forwardDescription(
  rule: Forward,
  boundPort: number | undefined,
  hidden: boolean,
  t: (key: string) => string,
) {
  const listen = rule.listen || boundPort
  const prefix = t(rule.remote ? "Remote" : "Local") + " · " + (listen ? ":" + listen : t("Automatic"))
  if (hidden) return prefix
  const host =
    rule.destination.includes(":") && !rule.destination.startsWith("[")
      ? "[" + rule.destination + "]"
      : rule.destination
  const route = prefix + " → " + host + ":" + rule.port
  return [route, forwardLabel(rule)].filter(Boolean).join(" · ")
}

export function forwardPort(input: string, listen = false) {
  if (listen && !input) return 0
  return /^\d+$/.test(input) ? Number(input) : NaN
}

export function forwardSaveKind(port: number, start: boolean) {
  if (port === 0) return start ? undefined : "forwarddraft"
  return Number.isInteger(port) && port > 0 && port <= 65535 ? "forward" : undefined
}
