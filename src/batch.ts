import type { JobEvent } from "./api"
import type { Host, Identity, Snippet } from "./model"

export const parallelism = [1, 2, 4, 8, 16] as const
export type Parallelism = (typeof parallelism)[number]
export type BatchRequest = Readonly<{
  host: Readonly<Host>
  identities: readonly Readonly<Identity>[]
  snippet: Readonly<Snippet>
  fingerprint: string
}>
export type BatchReview = Readonly<{
  requests: readonly BatchRequest[]
  concurrency: Parallelism
}>

// Freeze the entire selection before the first fingerprint prompt. No caller can
// swap in a newer command or server while another target is awaiting approval.
export async function reviewBatch(
  snippet: Snippet,
  hosts: Host[],
  identities: Identity[],
  concurrency: Parallelism,
  verify: (host: Host) => Promise<string | undefined>,
): Promise<BatchReview | undefined> {
  if (!hosts.length || !snippet.code.trim() || snippet.code.includes("\0")) return
  if (hosts.some((h) => h.auth === "pending") || new Set(hosts.map((h) => h.id)).size !== hosts.length) return
  const command = Object.freeze({ ...snippet })
  const logins = identities.map((identity) => Object.freeze({ ...identity }))
  const targets = hosts.map((host) => Object.freeze({ ...host }))
  const requests: BatchRequest[] = []
  for (const host of targets) {
    const fingerprint = await verify(host)
    if (!fingerprint) return
    const associated = logins.filter((i) =>
      host.auth === "identity" ? i.id === host.identity : host.auth === "auto" && i.automatic,
    )
    requests.push(
      Object.freeze({ host, snippet: command, fingerprint, identities: Object.freeze(associated) }),
    )
  }
  return Object.freeze({ requests: Object.freeze(requests), concurrency })
}

export function loginNames({ host, identities }: BatchRequest) {
  if (host.username) return host.username
  return [...new Set(identities.map((i) => i.username).filter(Boolean))].join(", ")
}

// Keep the latest MiB per server, including servers whose output isn't on screen.
// Absolute offsets let a slow terminal skip evicted bytes without replaying text.
export class BatchOutput {
  private bytes = new Uint8Array(0)
  private limit = 1024 * 1024
  length = 0
  onData?: () => void

  get truncated() {
    return this.length > this.limit
  }

  append(data: Uint8Array) {
    const end = this.length + data.length
    if (this.bytes.length < Math.min(this.limit, end)) {
      const capacity = Math.min(this.limit, Math.max(1024, this.bytes.length * 2, end))
      const next = new Uint8Array(capacity)
      next.set(this.bytes)
      this.bytes = next
    }
    const chunk = data.subarray(Math.max(0, data.length - this.limit))
    const offset = (end - chunk.length) % this.limit
    const first = this.limit - offset
    this.bytes.set(chunk.subarray(0, first), offset)
    if (chunk.length > first) this.bytes.set(chunk.subarray(first))
    this.length = end
    this.onData?.()
  }

  read(since = 0) {
    const start = Math.max(0, since, this.length - this.limit)
    const index = start % this.limit
    const n = Math.max(0, this.length - start)
    const result = new Uint8Array(n)
    const first = Math.min(n, this.limit - index)
    result.set(this.bytes.subarray(index, index + first))
    if (n > first) result.set(this.bytes.subarray(0, n - first), first)
    return result
  }

  text() {
    return new TextDecoder()
      .decode(this.read())
      .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\|$)|\x1b\[[0-?]*[ -/]*[@-~]/g, "")
      .replace(/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]/g, "")
  }
}

export interface BatchResult {
  request: BatchRequest
  state: "Queued" | "Connecting…" | "Running" | "Stopping…" | "Cancelled" | "Complete" | "Failed"
  started?: number
  ended?: number
  exitCode?: number
  output: BatchOutput
  error?: string
}

type Start = (request: BatchRequest, onEvent: (event: JobEvent) => void) => () => void

export function runBatch(review: BatchReview, start: Start, update: (rows: BatchResult[]) => void) {
  const rows: BatchResult[] = review.requests.map((request) => ({
    request,
    state: "Queued",
    output: new BatchOutput(),
  }))
  const active = new Map<BatchResult, () => void>()
  let next = 0
  let stopped = false
  const publish = () => update(rows.map((row) => ({ ...row })))

  function pump() {
    while (!stopped && next < rows.length && active.size < review.concurrency) {
      const row = rows[next++]
      row.started = performance.now()
      row.state = "Connecting…"
      function receive(event: JobEvent) {
        if (row.ended !== undefined) return
        if (event.type === "data") {
          row.output.append(Uint8Array.from(atob(event.value), (ch) => ch.charCodeAt(0)))
          return
        }
        if (event.type === "ready" && !stopped) row.state = "Running"
        if (event.type === "status" && /^-?\d+$/.test(event.value)) row.exitCode = Number(event.value)
        if (event.type === "end") {
          row.ended = performance.now()
          active.delete(row)
          if (stopped && row.exitCode === undefined) row.state = "Cancelled"
          else {
            row.state = event.value || row.exitCode !== 0 ? "Failed" : "Complete"
            row.error =
              event.value || (row.exitCode === undefined ? "No exit status was received." : undefined)
          }
          if (!stopped && next < rows.length) queueMicrotask(pump)
        }
        publish()
      }
      try {
        const stop = start(row.request, receive)
        if (row.ended === undefined) active.set(row, stop)
      } catch (err) {
        receive({ type: "end", value: String(err) })
      }
    }
    publish()
  }

  pump()
  return () => {
    if (stopped) return
    stopped = true
    for (const row of rows) {
      if (row.ended !== undefined) continue
      if (row.state === "Queued") {
        row.ended = performance.now()
        row.state = "Cancelled"
      } else row.state = "Stopping…"
    }
    for (const stop of active.values()) stop()
    publish()
  }
}
