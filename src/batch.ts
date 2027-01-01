import type { JobEvent } from "./api"
import { decodeOutput } from "./terminalSession.ts"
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

const characterLimit = 1024 * 1024
const byteLimit = 8 * characterLimit
const graphemes = typeof Intl.Segmenter === "function" ? new Intl.Segmenter() : undefined

function byteLength(value: string) {
  let length = 0
  for (const ch of value) {
    const code = ch.codePointAt(0)!
    length += code < 0x80 ? 1 : code < 0x800 ? 2 : code < 0x10000 ? 3 : 4
  }
  return length
}

// Keep raw bytes for xterm, but evict whole characters. A second byte ceiling
// protects against a stream of combining marks forming one enormous grapheme.
export class BatchOutput {
  private bytes = new Uint8Array(0)
  private starts = new Uint8Array(0)
  private head = 0
  private last = 0
  private parsed = 0
  private count = 0
  length = 0
  onData?: () => void

  get truncated() {
    return this.head > 0
  }

  // One bit per byte records character boundaries without storing a million offsets.
  private mark(position: number) {
    const i = position % this.bytes.length
    this.starts[i >> 3] |= 1 << (i & 7)
    this.last = position
    this.count++
  }

  private discard() {
    const capacity = this.bytes.length
    let i = this.head % capacity
    this.starts[i >> 3] &= ~(1 << (i & 7))
    this.count--
    do {
      i = ++this.head % capacity
    } while (this.head < this.parsed && !(this.starts[i >> 3] & (1 << (i & 7))))
  }

  private reserve(size: number) {
    if (size <= this.bytes.length) return
    let capacity = Math.max(1024, this.bytes.length)
    while (capacity < size) capacity *= 2
    const bytes = new Uint8Array(capacity)
    const starts = new Uint8Array(capacity >> 3)
    for (let n = this.head; n < this.length; n++) {
      const from = n % this.bytes.length
      const to = n % capacity
      bytes[to] = this.bytes[from]
      if (this.starts[from >> 3] & (1 << (from & 7))) starts[to >> 3] |= 1 << (to & 7)
    }
    this.bytes = bytes
    this.starts = starts
  }

  private indexCharacters() {
    // Revisit the final cluster when a packet splits UTF-8, CRLF, a combining
    // sequence or an emoji. Bound this lookback for pathological single clusters.
    const start = this.count && this.parsed - this.last <= 8192 ? this.last : this.parsed
    let text: string
    try {
      text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(this.read(start), {
        stream: true,
      })
    } catch {
      // Binary output still round-trips byte for byte, even if decoding fails.
      while (this.parsed < this.length) this.mark(this.parsed++)
      this.last = this.parsed
      return
    }
    if (start < this.parsed) this.count--
    this.parsed = start
    if (/^[\x00-\x0c\x0e-\x7f]*$/.test(text)) {
      for (let i = 0; i < text.length; i++) this.mark(this.parsed++)
    } else if (graphemes) {
      for (const { segment } of graphemes.segment(text)) {
        this.mark(this.parsed)
        this.parsed += byteLength(segment)
      }
    } else {
      for (const ch of text) {
        this.mark(this.parsed)
        this.parsed += byteLength(ch)
      }
    }
  }

  append(data: Uint8Array) {
    for (let index = 0; index < data.length; index += 32768) {
      const chunk = data.subarray(index, index + 32768)
      const end = this.length + chunk.length
      while (end - this.head > byteLimit) this.discard()
      this.reserve(end - this.head)
      const offset = this.length % this.bytes.length
      const first = this.bytes.length - offset
      this.bytes.set(chunk.subarray(0, first), offset)
      if (chunk.length > first) this.bytes.set(chunk.subarray(first))
      this.length = end
      this.indexCharacters()
      while (this.count > characterLimit) this.discard()
    }
    this.onData?.()
  }

  read(since = 0) {
    const start = Math.max(this.head, since)
    const n = Math.max(0, this.length - start)
    const result = new Uint8Array(n)
    if (!n) return result
    const index = start % this.bytes.length
    const first = Math.min(n, this.bytes.length - index)
    result.set(this.bytes.subarray(index, index + first))
    if (n > first) result.set(this.bytes.subarray(0, n - first), first)
    return result
  }

  text() {
    // A copy between two SSH packets should not show half a UTF-8 character.
    return new TextDecoder()
      .decode(this.read(), { stream: true })
      .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\|$)|\x1b\[[0-?]*[ -/]*[@-~]/g, "")
      .replace(/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]/g, "")
  }
}

// Serialize lifecycle lines with xterm's asynchronous writes. Keep those
// labels out of the command's bytes so Copy Output stays useful for scripts.
export function watchBatchOutput(
  output: BatchOutput,
  write: (value: string | Uint8Array, done: () => void) => void,
) {
  let cursor = 0
  let busy = false
  let closed = false
  let started = false
  let finished = false
  let begin = ""
  let end = ""
  function flush() {
    if (closed || busy || finished) return
    let value: Uint8Array | string
    if (begin && !started) {
      value = begin + "\r\n"
      started = true
    } else if (cursor < output.length) {
      value = output.read(cursor)
      cursor = output.length
    } else if (end) {
      value = (cursor ? "\r\n" : "") + end + "\r\n"
      finished = true
    } else return
    busy = true
    write(value, () => {
      busy = false
      flush()
    })
  }
  output.onData = flush
  return {
    update(first: string, last: string) {
      begin = first
      end = last
      flush()
    },
    dispose() {
      closed = true
      if (output.onData === flush) output.onData = undefined
    },
  }
}

export interface BatchResult {
  request: BatchRequest
  state: "Queued" | "Connecting…" | "Running" | "Stopping…" | "Cancelled" | "Complete" | "Failed"
  started?: number
  executed?: boolean
  ended?: number
  exitCode?: number
  output: BatchOutput
  error?: string
}

type Start = (request: BatchRequest, onEvent: (event: JobEvent) => void) => () => void

export function uncertain(row: BatchResult) {
  return row.ended !== undefined && row.exitCode === undefined &&
    (row.state === "Failed" || !!row.executed)
}

export function retryable(rows: BatchResult[]) {
  return rows.filter(row => row.state === "Failed" && row.exitCode !== undefined && row.exitCode !== 0)
    .map(row => row.request)
}

export function runBatch(review: BatchReview, start: Start, update: (rows: BatchResult[], paused: boolean) => void,
  policy?: { pilot: boolean; threshold: number }) {
  const rows: BatchResult[] = review.requests.map((request) => ({
    request,
    state: "Queued",
    output: new BatchOutput(),
  }))
  const active = new Map<BatchResult, () => void>()
  let next = 0
  let stopped = false
  let paused = false
  let failures = 0
  let pilot = policy?.pilot && rows.length > 1
  let boundary = pilot ? 1 : policy ? Math.min(rows.length, review.concurrency) : rows.length
  const publish = () => update(rows.map((row) => ({ ...row })), paused)

  function pump() {
    if (policy && !active.size && next === boundary && !pilot) boundary = Math.min(rows.length, next + review.concurrency)
    while (!stopped && !paused && next < boundary && active.size < review.concurrency) {
      const row = rows[next++]
      row.started = performance.now()
      row.state = "Connecting…"
      function receive(event: JobEvent) {
        if (row.ended !== undefined) return
        if (event.type === "data") {
          row.output.append(decodeOutput(event.value))
          return
        }
        if (event.type === "ready") {
          row.executed = true
          if (row.state !== "Stopping…") row.state = "Running"
        }
        if (event.type === "status" && /^-?\d+$/.test(event.value)) row.exitCode = Number(event.value)
        if (event.type === "end") {
          row.ended = performance.now()
          active.delete(row)
          if (row.state === "Stopping…" && row.exitCode === undefined && !event.value) row.state = "Cancelled"
          else {
            row.state = event.value || row.exitCode !== 0 ? "Failed" : "Complete"
            row.error =
              event.value || (row.exitCode === undefined ? "No exit status was received." : undefined)
          }
          if (row.state === "Failed" || uncertain(row)) failures++
          if (!stopped && next < rows.length) {
            if (pilot || (policy && failures >= policy.threshold)) paused = true
            queueMicrotask(pump)
          }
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
  function cancel(host?: string) {
    if (stopped) return
    if (host === undefined) stopped = true
    const cancel: (() => void)[] = []
    for (const row of rows) {
      if (host !== undefined && row.request.host.id !== host) continue
      if (row.ended !== undefined || row.state === "Stopping…") continue
      if (row.state === "Queued") {
        if (!stopped) continue
        row.ended = performance.now()
        row.state = "Cancelled"
      } else {
        row.state = "Stopping…"
        const stop = active.get(row)
        if (stop) cancel.push(stop)
      }
    }
    for (const stop of cancel) stop()
    publish()
  }
  return Object.assign(cancel, {
    pause() { paused = true; publish() },
    resume() {
      if (!paused || stopped || (pilot && rows[0].ended === undefined)) return
      paused = false
      pilot = false
      failures = 0
      pump()
    },
  })
}
