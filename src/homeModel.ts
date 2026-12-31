import type { Host, Identity, Metric } from "./model"

// Match the fixed card size and gaps in style.css.
const gap = 12
const row = 114 + gap
export const cardColumns = (width: number) => Math.max(1, Math.floor((width + gap) / (240 + gap)))

// Opening the inspector reduces the number of columns. Keep the selected
// card in place vertically, or preserve the first visible row when resizing.
export function reflowTop(top: number, height: number, from: number, to: number, selected?: number) {
  if (from === to || !from) return top
  const offset = selected == null ? -row : Math.floor(selected / from) * row - top
  const anchor =
    selected != null && offset > -row && offset < height ? selected : Math.floor(top / row) * from
  return Math.max(0, top + (Math.floor(anchor / to) - Math.floor(anchor / from)) * row)
}

// Keep whole rows mounted beyond the viewport so Tab and Shift-Tab can
// reach adjoining cards without a separate keyboard navigation model.
export function cardWindow(count: number, width: number, height: number, top: number) {
  if (count <= 0) return { start: 0, end: 0, before: 0, after: 0 }
  const columns = cardColumns(width)
  const rows = Math.ceil(count / columns)
  const maxTop = Math.max(0, rows * row - Math.max(height, row))
  const safeTop = Math.min(Math.max(0, Number.isFinite(top) ? top : 0), maxTop)
  const first = Math.max(0, Math.min(rows - 1, Math.floor(safeTop / row)) - 3)
  const last = Math.min(rows, Math.ceil((safeTop + Math.max(height, row)) / row) + 3)
  return {
    start: first * columns,
    end: Math.min(count, last * columns),
    before: first * row,
    after: (rows - last) * row,
  }
}

export function opensCard(event: { shiftKey: boolean; ctrlKey: boolean; metaKey: boolean }) {
  return !event.shiftKey && !event.ctrlKey && !event.metaKey
}

export function loginMissing(host: Host, identities: Identity[]) {
  if (host.auth === "identity") return !identities.some((i) => i.id === host.identity)
  if (host.auth === "auto") return !identities.some((i) => i.automatic)
  return host.auth === "pending"
}

// Preserve the last sample for this watch only. The signature check in
// currentMetrics discards it when the host, key or login changes.
export function offlineReading(previous: Metric | undefined, error: string): Metric {
  return { ...previous, error }
}

export function hasReading(sample?: Metric): sample is Metric {
  return !!sample && (sample.cpu != null || sample.memory != null || sample.disk != null || !!sample.os)
}

export function cardState(active: boolean, sample?: Metric) {
  if (!active) return ""
  if (sample?.error === "Connecting…") return "pending"
  if (sample?.error) return "bad"
  return hasReading(sample) ? "good" : "pending"
}

// OS and SSH errors can contain an address, path or account. When hiding
// addresses, show only fixed diagnostic messages that contain no host data.
const safeErrors = new Set([
  "Session closed",
  "Authentication failed",
  "Automatic authentication failed.",
  "Key authentication failed",
  "Password authentication failed",
  "SSH agent authentication failed",
  "Could not resolve the SSH server address.",
  "SSH connection timed out.",
  "SSH handshake failed",
  "SSH handshake failed through the proxy command.",
  "Cannot connect to SSH agent",
  "The SSH agent has no keys.",
  "Identity not found",
  "Host key changed. Check the fingerprint in Settings.",
  "Host key changed. Connection refused. Verify the new fingerprint before removing the saved key in Settings.",
])

export function cardError(error: string, mode: "none" | "sensitive" | "all") {
  return mode === "none" || (mode === "sensitive" && safeErrors.has(error)) ? error : ""
}

export function usageHint(
  total: number | undefined,
  used: number | undefined,
  unit: 1000 | 1024,
  format: (bytes: number) => string,
) {
  if (!total || total < 0 || !Number.isFinite(total) || used == null || used < 0 || !Number.isFinite(used))
    return undefined
  return format(used * unit) + " / " + format(total * unit)
}
