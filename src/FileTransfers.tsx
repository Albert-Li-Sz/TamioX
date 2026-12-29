import { useState, useSyncExternalStore } from "react"
import {
  ArrowDownCircle,
  ArrowUpCircle,
  ArrowRightCircle,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  CircleX,
  CornerDownRight,
  FolderOpen,
  GripVertical,
  TriangleAlert,
  X,
} from "lucide-react"
import { stream, t } from "./api"
import { bytes, type Host } from "./model"
import { displayName, getPreferences } from "./preferences"
import { dragFiles, notifyTransfer, revealLocal } from "./fileNative"
import {
  child,
  replacedSession,
  sessionRejected,
  validTransfer,
  type FileLocation,
  type VerifiedTargets,
} from "./fileOperations"
import { TransferQueue, activeTransfer, secondsLeft, type TransferJob } from "./fileQueue"

// Account selection can change on the backend even when the catalog's
// username is blank. Drop every reference to the rejected SFTP session.
export type Rejected = (location: FileLocation) => boolean
export const rejectedSessions = new Set<(matches: Rejected, replacement?: FileLocation) => void>()
function dropSessions(stale: Rejected, replacement?: FileLocation) {
  transfers.invalidate((job) => stale(job.from) || stale(job.to))
  rejectedSessions.forEach((reject) => reject(stale, replacement))
}

export function acceptSession(location: FileLocation) {
  if (location.binding?.session) dropSessions((old) => replacedSession(old, location), location)
}

export function revokeSession(...locations: FileLocation[]) {
  const sessions = new Set(locations.flatMap((loc) => (loc.binding?.session ? [loc.binding.session] : [])))
  if (!sessions.size) return
  // The worker cannot tell us which endpoint of a relay was rejected. Stop
  // jobs for both sessions together before freeing either worker slot.
  dropSessions((loc) => !!loc.binding?.session && sessions.has(loc.binding.session))
}

export const folderListeners = new Set<(folder: FileLocation, origin?: string) => void>()

export function refreshFolder(folder: FileLocation, origin?: string) {
  folderListeners.forEach((listener) => listener(folder, origin))
}

export function fileError(message: string) {
  const [first, ...details] = message.split("\n")
  return [t(first), ...details].join("\n")
}

export const transfers = new TransferQueue(
  ({ id, from, to, entry, collision, moveItem }, onEvent) =>
    stream("transfer", id, { from, to, name: entry.name, collision, moveItem }, onEvent),
  (job, batchSucceeded) => {
    if (sessionRejected(job.error)) {
      revokeSession(job.from, job.to)
    } else {
      refreshFolder(job.to)
      if (job.moveItem) refreshFolder(job.from)
    }
    if (batchSucceeded !== undefined) {
      const direction =
        job.from.host && !job.to.host ? "download" : !job.from.host && job.to.host ? "upload" : "transfer"
      void notifyTransfer(batchSucceeded, direction).catch(() => {})
    }
  },
)

export function hasActiveTransfers(owner?: string) {
  return transfers.hasActive(owner)
}
export function cancelTransfers(owner?: string) {
  transfers.cancel(undefined, owner)
}

export async function stopTransfersForQuit(): Promise<void> {
  const stopping = new Set(
    transfers
      .snapshot()
      .filter(activeTransfer)
      .map((job) => job.id),
  )
  const stopped = await transfers.cancelAndWait(getPreferences().timeout * 1000)
  if (!stopped)
    throw t("Transfers are still stopping. Keep this window open and try quitting again after they finish.")
  // Recovery instructions include the path to a retained backup. Don't lose
  // that path if rollback failed while the window was about to close.
  const warnings = transfers.snapshot().filter((job) => stopping.has(job.id) && job.error?.includes("\n"))
  if (warnings.length) throw warnings.map((job) => fileError(job.error!)).join("\n\n")
}

type Report = (error: unknown) => void

export function DragFiles({ paths, report }: { paths: () => string[]; report: Report }) {
  const label = t("Drag to the file manager")
  return (
    <button
      className="icon fb-drag-handle"
      draggable
      title={label}
      aria-label={label}
      onPointerDown={(e) => e.stopPropagation()}
      onDoubleClick={(e) => e.stopPropagation()}
      onClick={(e) => {
        e.stopPropagation()
        const path = paths()[0]
        if (path) void revealLocal(path).catch(report)
      }}
      onDragStart={(event) => {
        event.preventDefault()
        event.stopPropagation()
        void dragFiles(paths()).catch(report)
      }}
    >
      <GripVertical />
    </button>
  )
}

export function folderTitle(hosts: Host[], id: string | null) {
  const host = hosts.find((h) => h.id === id)
  return id === null ? t("Local") : host ? displayName(host) : t("Remote")
}

function speedText(job: TransferJob) {
  const seconds = secondsLeft(job)
  const rate = bytes(Math.round(job.speed)) + "/s"
  if (!seconds) return rate
  const format = (n: number) => n.toString().padStart(2, "0")
  const duration = [Math.floor(seconds / 60) % 60, seconds % 60].map(format)
  if (seconds >= 3600) duration.unshift(String(Math.floor(seconds / 3600)))
  return rate + " · " + t("Remaining") + " " + duration.join(":")
}

function Progress({ job }: { job: TransferJob }) {
  const percent = job.total > 0 ? Math.min(100, Math.floor((100 * job.sent) / job.total)) : undefined
  return (
    <>
      <progress aria-label={t("Transfer progress")} max={100} value={percent} />
      <span className="fb-pace">{percent === undefined ? "—" : percent + "%"}</span>
      <span className="fb-pace">{speedText(job)}</span>
    </>
  )
}

function jobStatus(job: TransferJob) {
  switch (job.state) {
    case "running":
      return bytes(job.sent) + (job.total ? " / " + bytes(job.total) : "")
    case "queued":
      return t("Queued")
    case "skipped":
      return t("Skipped")
    case "cancelled":
      return t("Cancelled")
    case "cancelling":
      return t("Cancelling…")
    case "failed":
      return t("Transfer failed") + " · " + fileError(job.error || "Failed")
    case "done":
      return t(job.exported ? "Ready to drag" : "Complete") + " · " + bytes(job.total || job.sent)
  }
}

function JobIcon({ job }: { job: TransferJob }) {
  if (job.state === "failed") return <TriangleAlert className="danger" />
  if (job.state === "done") return <CheckCircle2 className="fb-done" />
  if (job.state === "cancelled" || job.state === "skipped") return <CircleX />
  if (job.moveItem) return <CornerDownRight className="accent" />
  if (job.from.host === job.to.host || (job.from.host && job.to.host))
    return <ArrowRightCircle className="accent" />
  return job.from.host ? <ArrowDownCircle className="accent" /> : <ArrowUpCircle className="accent" />
}

type TransferBarProps = {
  hosts: Host[]
  targets: VerifiedTargets
  report: Report
  expanded: boolean
  toggle: () => void
  retry: (job: TransferJob) => void
}

export function TransferBar({ hosts, targets, report, expanded, toggle, retry }: TransferBarProps) {
  const snapshots = useSyncExternalStore(transfers.subscribe, transfers.snapshot)
  const jobs = snapshots.filter((job) => !job.invalidated && validTransfer(job, targets))
  const [scroll, setScroll] = useState(0)
  if (!jobs.length) return null
  const active = jobs.filter(activeTransfer)
  const running = active.find((job) => job.state === "running") ?? active[0]
  const failed = jobs.some((job) => job.state === "failed")
  const count = active.length
  const rows = expanded ? [...active, ...jobs.filter((job) => !activeTransfer(job)).reverse()] : []
  const start = Math.max(0, Math.min(rows.length - 5, Math.floor(scroll / 50)) - 3)
  const end = Math.min(rows.length, start + 12)
  const summary = failed
    ? t("Some transfers failed")
    : jobs.some((j) => j.state === "cancelled" || j.state === "skipped")
      ? t("Transfers finished")
      : t("All done")
  return (
    <div className="fb-queue" aria-label={t("Transfers")}>
      {expanded && (
        <div className="fb-jobs" onScroll={(e) => setScroll(e.currentTarget.scrollTop)}>
          <div style={{ height: rows.length * 50, paddingTop: start * 50 }}>
            {rows.slice(start, end).map((job) => {
              const destination = child(job.to, job.targetName ?? job.entry.name)
              const to = folderTitle(hosts, job.to.host)
              const from = folderTitle(hosts, job.from.host)
              const title =
                (job.moveItem ? t("Move") + " · " : "") + job.entry.name + " · " + from + " → " + to
              const details =
                jobStatus(job) +
                " · " +
                (job.exported && job.state === "done"
                  ? t("Temporary copy. Drag it to a folder before quitting.")
                  : destination)
              return (
                <div className="fb-job" key={job.id}>
                  {job.error ? (
                    <button
                      className="icon"
                      title={t("Show error details")}
                      aria-label={t("Show error details")}
                      onClick={() => report(job.error)}
                    >
                      <JobIcon job={job} />
                    </button>
                  ) : (
                    <JobIcon job={job} />
                  )}
                  <div className="fb-job-label">
                    <span title={title}>{title}</span>
                    <small title={details} className={job.error ? "danger" : ""}>
                      {details}
                    </small>
                  </div>
                  {job.state === "running" && <Progress job={job} />}
                  {job.state === "done" && job.to.host === null && (
                    <>
                      <DragFiles paths={() => [destination]} report={report} />
                      <button
                        className="icon"
                        title={t("Show in file manager")}
                        aria-label={t("Show in file manager")}
                        onClick={() => void revealLocal(destination).catch(report)}
                      >
                        <FolderOpen />
                      </button>
                    </>
                  )}
                  {(job.state === "cancelled" || job.state === "failed") && (
                    <button className="border" onClick={() => retry(job)}>
                      {t("Retry")}
                    </button>
                  )}
                  {activeTransfer(job) ? (
                    <button
                      className="border"
                      disabled={job.state === "cancelling"}
                      onClick={() => transfers.cancel(job.id)}
                    >
                      {t("Cancel")}
                    </button>
                  ) : (
                    <button
                      className="icon"
                      title={t("Clear")}
                      aria-label={t("Clear")}
                      onClick={() => transfers.clear(job.id)}
                    >
                      <X />
                    </button>
                  )}
                </div>
              )
            })}
          </div>
        </div>
      )}
      <div className="fb-summary">
        <button
          onClick={() => {
            setScroll(0)
            toggle()
          }}
          aria-expanded={expanded}
        >
          {expanded ? <ChevronDown /> : <ChevronUp />}
          {t("Transfers")} ({count ? count + "/" : ""}
          {jobs.length})
        </button>
        {running ? (
          <>
            <JobIcon job={running} />
            <span className="fb-job-name" title={running.currentFile || running.entry.name}>
              {running.currentFile || running.entry.name}
            </span>
            {running.state === "running" ? <Progress job={running} /> : <span>{jobStatus(running)}</span>}
            <button
              className="icon"
              title={t("Cancel")}
              aria-label={t("Cancel")}
              disabled={running.state === "cancelling"}
              onClick={() => transfers.cancel(running.id)}
            >
              <CircleX />
            </button>
          </>
        ) : (
          <>
            <span role="status" className={failed ? "danger" : ""}>
              {summary}
            </span>
            <div className="grow" />
            <button className="border" onClick={() => transfers.clear()}>
              {t("Clear")}
            </button>
          </>
        )}
      </div>
    </div>
  )
}
