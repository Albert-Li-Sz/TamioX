import type { TransferRequest } from "./fileOperations"

export type TransferState = "queued" | "running" | "cancelling" | "done" | "failed" | "cancelled" | "skipped"

export type TransferJob = TransferRequest & {
  id: string
  batch: string
  sharedBatch: boolean
  state: TransferState
  total: number
  sent: number
  currentFile?: string
  targetName?: string
  error?: string
  warnings?: string[]
  scanned?: boolean
  started?: number
  updated?: number
  speed: number
  skipped?: boolean
  invalidated?: boolean
}

type TransferEvent = { type: string; value?: string | number }
type Outcome = boolean | "warning"
type Finish = (job: TransferJob, outcome?: Outcome) => void
type Runner = (job: TransferJob, onEvent: (event: TransferEvent) => void) => () => void

export function activeTransfer(job: TransferJob) {
  return job.state === "running" || job.state === "queued" || job.state === "cancelling"
}

export function retryable(job: TransferJob) {
  return !job.invalidated && (job.state === "failed" || job.state === "cancelled")
}

export function clearable(job: TransferJob) {
  return !activeTransfer(job) && job.state !== "failed" && !job.warnings?.length
}

export function transferPhase(job: TransferJob) {
  if (job.moveItem && job.entry.dir) return "moving"
  if (job.entry.dir && !job.scanned) return "scanning"
  return "copying"
}

// Only send the two reviewed revisions and operation arguments. UI labels,
// progress, previous errors and retry history stay in the renderer.
export function transferArguments(job: TransferJob) {
  const { from, to, entry, collision, moveItem, confirmation, skipLinks } = job
  return {
    from,
    to,
    name: entry.name,
    collision,
    moveItem,
    confirmation,
    skipLinks,
    batch: job.sharedBatch ? job.batch : undefined,
    ...(job.resume && { resume: true }),
  }
}

function transferStatus(message: string, job: TransferJob) {
  const info: Partial<TransferJob> = {}
  try {
    const data = JSON.parse(message)
    if (Number.isFinite(data.total) && data.total >= 0) {
      info.total = data.total
      info.scanned = true
    }
    if (typeof data.warning === "string" && data.warning)
      info.warnings = [...(job.warnings ?? []), data.warning]
    if (typeof data.name === "string") info.currentFile = data.name
    if (typeof data.targetName === "string") info.targetName = data.targetName
    if (data.skipped === true) info.skipped = true
  } catch {
    // Old servers can report plain text status without transfer metadata.
  }
  return info
}

export function secondsLeft(job: TransferJob) {
  return job.speed > 0 && job.total > job.sent ? Math.ceil((job.total - job.sent) / job.speed) : undefined
}

// The scheduler outlives each file page. React only observes snapshots and
// never starts or interrupts a transfer as a consequence of rendering a tab.
export class TransferQueue {
  private jobs: TransferJob[] = []
  // A row can be cleared or retried before the last worker reports its result.
  private batches = new Map<
    string,
    { pending: number; failed: boolean; cancelled: boolean; warned: boolean; done: boolean }
  >()
  // Keep only the text a user needs to recover files, never a retired login.
  private notices = new Map<string, string[]>()
  private listeners = new Set<() => void>()
  private cancellations = new Map<string, () => void>()
  private dispatching = false
  private run: Runner
  private finish: Finish

  constructor(run: Runner, finish: Finish) {
    this.run = run
    this.finish = finish
  }
  snapshot = () => this.jobs
  subscribe = (onChange: () => void) => {
    this.listeners.add(onChange)
    return () => {
      this.listeners.delete(onChange)
    }
  }
  private publish() {
    this.listeners.forEach((notify) => notify())
  }
  private replace(job: TransferJob) {
    this.jobs = this.jobs.map((item) => (item.id === job.id ? job : item))
    this.publish()
  }

  hasActive(owner?: string) {
    return this.jobs.some((job) => activeTransfer(job) && (owner === undefined || job.owner === owner))
  }

  hasNotices() {
    return this.notices.size > 0
  }

  takeNotices(id?: string): string[] {
    const messages = id ? (this.notices.get(id) ?? []) : [...this.notices.values()].flat()
    if (messages.length) {
      if (id) this.notices.delete(id)
      else this.notices.clear()
      this.jobs = [...this.jobs]
      this.publish()
    }
    return messages
  }

  private settle(job: TransferJob): Outcome | undefined {
    const batch = this.batches.get(job.batch)
    if (!batch) return
    batch.cancelled ||= job.state === "cancelled" || !!job.invalidated
    batch.failed ||= job.state === "failed"
    batch.done ||= job.state === "done"
    batch.warned ||= !!job.warnings?.length
    if (--batch.pending > 0) return
    this.batches.delete(job.batch)
    if (batch.failed) return false
    if (batch.warned) return "warning"
    if (!batch.cancelled && batch.done) return true
  }

  enqueue(requests: TransferRequest[], retry?: string | string[]) {
    const batch = crypto.randomUUID()
    const pending = requests.filter((request) => request.collision !== "skip").length
    const jobs: TransferJob[] = requests.map((request) => ({
      ...request,
      batch,
      sharedBatch: pending > 1,
      id: crypto.randomUUID(),
      state: request.collision === "skip" ? "skipped" : "queued",
      total: request.entry.dir ? 0 : request.entry.size,
      sent: 0,
      speed: 0,
    }))
    if (pending)
      this.batches.set(batch, { pending, failed: false, cancelled: false, warned: false, done: false })
    const replaced = new Set(Array.isArray(retry) ? retry : retry ? [retry] : [])
    this.jobs = [...this.jobs.filter((job) => !replaced.has(job.id) || !retryable(job)), ...jobs]
    this.publish()
    this.pump()
  }
  clear(id?: string) {
    this.jobs = this.jobs.filter((job) =>
      id === undefined ? !clearable(job) : job.id !== id || activeTransfer(job),
    )
    this.publish()
  }
  cancel(id?: string, owner?: string) {
    this.stop((job) => (id === undefined || job.id === id) && (owner === undefined || job.owner === owner))
  }
  cancelBatch(batch: string) {
    this.stop((job) => job.batch === batch)
  }
  invalidate(revoked: (job: TransferJob) => boolean) {
    this.stop(revoked, true)
  }
  private stop(matches: (job: TransferJob) => boolean, invalidate = false) {
    const stop: string[] = []
    const ended: [TransferJob, Outcome][] = []
    const next: TransferJob[] = []
    let changed = false
    // Retire queued requests before signalling workers. Cancellation can
    // synchronously finish a job and promote the next waiting request.
    for (const job of this.jobs) {
      if (job.invalidated || !matches(job)) {
        next.push(job)
        continue
      }
      changed = true
      if (job.state === "queued") {
        const cancelled: TransferJob = { ...job, state: "cancelled", invalidated: invalidate }
        const outcome = this.settle(cancelled)
        if (outcome !== undefined) ended.push([cancelled, outcome])
        if (!invalidate) next.push(cancelled)
      } else if (job.state === "running" || job.state === "cancelling") {
        if (job.state === "running") stop.push(job.id)
        next.push({ ...job, state: "cancelling", invalidated: invalidate })
      } else if (!invalidate) next.push(job)
    }
    if (!changed) return
    this.jobs = next
    this.publish()
    ended.forEach(([job, outcome]) => this.finish(job, outcome))
    stop.forEach((key) => this.cancellations.get(key)?.())
  }

  async cancelAndWait(timeoutMs: number): Promise<boolean> {
    this.cancel()
    if (!this.hasActive()) return true
    // A worker can still be restoring a replaced file after receiving Stop.
    // Keep its IPC channel alive until End confirms the worker has returned.
    return new Promise((resolve) => {
      const finish = (stopped: boolean) => {
        unsubscribe()
        clearTimeout(timer)
        resolve(stopped)
      }
      const unsubscribe = this.subscribe(() => {
        if (!this.hasActive()) finish(true)
      })
      const timer = setTimeout(() => finish(false), timeoutMs)
    })
  }

  private pump() {
    if (this.dispatching) return
    this.dispatching = true
    try {
      while (this.cancellations.size < 2) {
        const running = this.jobs.filter((job) => this.cancellations.has(job.id))
        // Serialize reservations for the same name, including Keep Both.
        const job = this.jobs.find(
          (candidate) =>
            candidate.state === "queued" &&
            !running.some((other) => other.reservation === candidate.reservation),
        )
        if (!job) return
        const next: TransferJob = { ...job, state: "running", started: Date.now() }
        this.cancellations.set(next.id, () => {})
        this.replace(next)
        try {
          const cancel = this.run(next, (event) => this.event(next.id, event))
          if (this.cancellations.has(next.id)) {
            this.cancellations.set(next.id, cancel)
            if (this.jobs.some((j) => j.id === next.id && j.state === "cancelling")) cancel()
          }
        } catch (e) {
          this.event(next.id, { type: "end", value: String(e) })
        }
      }
    } finally {
      this.dispatching = false
    }
  }
  private event(id: string, event: TransferEvent) {
    if (!this.cancellations.has(id)) return
    const job = this.jobs.find((item) => item.id === id)
    if (!job) return
    const { type, value } = event
    if (
      !job.invalidated &&
      type === "progress" &&
      typeof value === "number" &&
      Number.isFinite(value) &&
      value >= job.sent
    ) {
      const now = Date.now()
      const elapsed = Math.max(1, now - (job.updated ?? job.started ?? now))
      const sample = ((value - job.sent) * 1000) / elapsed
      const speed = job.speed > 0 ? job.speed * 0.7 + sample * 0.3 : sample
      this.replace({ ...job, sent: value, speed, updated: now })
    }
    if (type === "status" && typeof value === "string") {
      const status = transferStatus(value, job)
      if (!job.invalidated || status.warnings) this.replace({ ...job, ...status })
    }
    if (type !== "end") return
    this.cancellations.delete(id)
    const error = typeof value === "string" && value ? value : undefined
    // A cancellation request can race a successful commit or a rollback
    // failure. Keep the backend's outcome so recovery instructions survive.
    const state = error ? (error === "Cancelled" ? "cancelled" : "failed") : job.skipped ? "skipped" : "done"
    const done: TransferJob = { ...job, state, error: state === "failed" ? error : undefined }
    const messages = [...(job.warnings ?? [])]
    // Backend recovery reports put the path on a separate line. Keep those
    // details outside the job history in case its session has been revoked.
    if (error?.includes("\n")) messages.push(error)
    if (messages.length) this.notices.set(id, messages)
    const outcome = this.settle(done)
    if (job.invalidated) {
      this.jobs = this.jobs.filter((item) => item.id !== id)
      this.publish()
    } else this.replace(done)
    if (!done.invalidated || outcome !== undefined) this.finish(done, outcome)
    this.pump()
  }
}
