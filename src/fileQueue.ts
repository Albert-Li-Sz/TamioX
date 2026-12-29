import type { TransferRequest } from "./fileOperations"

export type TransferState = "queued" | "running" | "cancelling" | "done" | "failed" | "cancelled" | "skipped"

export type TransferJob = TransferRequest & {
  id: string
  batch: string
  state: TransferState
  total: number
  sent: number
  currentFile?: string
  targetName?: string
  error?: string
  started?: number
  updated?: number
  speed: number
  skipped?: boolean
  invalidated?: boolean
}

type TransferEvent = { type: string; value?: string | number }
type Finish = (job: TransferJob, batchSucceeded?: boolean) => void
type Runner = (job: TransferJob, onEvent: (event: TransferEvent) => void) => () => void

export function activeTransfer(job: TransferJob) {
  return job.state === "running" || job.state === "queued" || job.state === "cancelling"
}

function transferStatus(message: string) {
  const info: Partial<TransferJob> = {}
  try {
    const data = JSON.parse(message)
    if (Number.isFinite(data.total) && data.total >= 0) info.total = data.total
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
  enqueue(requests: TransferRequest[], retry?: string) {
    const batch = crypto.randomUUID()
    const jobs: TransferJob[] = requests.map((request) => ({
      ...request,
      batch,
      id: crypto.randomUUID(),
      state: request.collision === "skip" ? "skipped" : "queued",
      total: request.entry.dir ? 0 : request.entry.size,
      sent: 0,
      speed: 0,
    }))
    this.jobs = [...this.jobs.filter((job) => job.id !== retry || activeTransfer(job)), ...jobs]
    this.publish()
    this.pump()
  }
  clear(id?: string) {
    this.jobs = this.jobs.filter((job) => activeTransfer(job) || (id !== undefined && id !== job.id))
    this.publish()
  }
  cancel(id?: string, owner?: string) {
    const stop: string[] = []
    // Mark waiting jobs first so a synchronous cancellation can't promote one.
    this.jobs = this.jobs.map((job) => {
      if ((id !== undefined && job.id !== id) || (owner !== undefined && job.owner !== owner)) return job
      if (job.state === "queued") return { ...job, state: "cancelled" }
      if (job.state !== "running") return job
      stop.push(job.id)
      return { ...job, state: "cancelling" }
    })
    this.publish()
    stop.forEach((key) => this.cancellations.get(key)?.())
  }

  invalidate(revoked: (job: TransferJob) => boolean) {
    const stop: string[] = []
    const next: TransferJob[] = []
    let changed = false
    for (const job of this.jobs) {
      if (job.invalidated || !revoked(job)) {
        next.push(job)
        continue
      }
      changed = true
      // Remove queued requests and retry history before signalling any worker.
      // A synchronous cancellation can otherwise start a revoked request.
      if (job.state === "running") stop.push(job.id)
      if (job.state === "running" || job.state === "cancelling") {
        next.push({ ...job, state: "cancelling", invalidated: true })
      }
    }
    if (!changed) return
    this.jobs = next
    this.publish()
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
            !running.some(
              (other) =>
                other.to.host === candidate.to.host &&
                other.to.path === candidate.to.path &&
                other.entry.name === candidate.entry.name,
            ),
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
    if (job.invalidated) {
      if (type === "end") {
        this.cancellations.delete(id)
        this.jobs = this.jobs.filter((item) => item.id !== id)
        this.publish()
        this.pump()
      }
      return
    }
    if (type === "progress" && typeof value === "number" && Number.isFinite(value) && value >= job.sent) {
      const now = Date.now()
      const elapsed = Math.max(1, now - (job.updated ?? job.started ?? now))
      const sample = ((value - job.sent) * 1000) / elapsed
      const speed = job.speed > 0 ? job.speed * 0.7 + sample * 0.3 : sample
      this.replace({ ...job, sent: value, speed, updated: now })
    }
    if (type === "status" && typeof value === "string") this.replace({ ...job, ...transferStatus(value) })
    if (type !== "end") return
    this.cancellations.delete(id)
    const error = typeof value === "string" && value ? value : undefined
    // A cancellation request can race a successful commit or a rollback
    // failure. Keep the backend's outcome so recovery instructions survive.
    const state = error ? (error === "Cancelled" ? "cancelled" : "failed") : job.skipped ? "skipped" : "done"
    const done: TransferJob = { ...job, state, error: state === "failed" ? error : undefined }
    this.replace(done)
    // One user action can enqueue hundreds of items. Refresh each destination
    // as it completes, but deliver only one background notification.
    const batch = this.jobs.filter((job) => job.batch === done.batch)
    const notify =
      !batch.some((job) => activeTransfer(job) || job.state === "cancelled") &&
      batch.some((job) => job.state === "done" || job.state === "failed")
    this.finish(done, notify ? !batch.some((job) => job.state === "failed") : undefined)
    this.pump()
  }
}
