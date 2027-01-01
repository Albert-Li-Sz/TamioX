import { Environment } from "./Environment"
import { lazy, Suspense, useEffect, useRef, useState } from "react"
import { Ban, Check, CircleAlert, Clock3, Copy, LoaderCircle, Play, ShieldCheck, Square } from "lucide-react"
import { load, stream, t, writeClipboard } from "./api"
import { endpoint, type Catalog, type Host, type Snippet } from "./model"
import { displayName, usePreferences } from "./preferences"
import { Modal } from "./EditorFrame"
import { ServerChoices } from "./ManagementControls"
import { hostPort } from "./managementModel"
import {
  loginNames,
  parallelism,
  reviewBatch,
  runBatch,
  uncertain,
  retryable,
  type BatchResult,
  type BatchReview,
  type Parallelism,
} from "./batch"
import "./batch.css"
import { batches } from "./updateGuard"

const BatchTerminal = lazy(() => import("./BatchTerminal"))

interface Props {
  snippet: Snippet
  catalog: Catalog
  ensureVerified: (host: Host) => Promise<boolean>
  close: () => void
}

export function BatchSnippet({ snippet, catalog, ensureVerified, close }: Props) {
  const [selection, select] = useState(new Set<string>())
  const [concurrency, setConcurrency] = useState<Parallelism>(4)
  const [review, setReview] = useState<BatchReview>()
  const [checking, setChecking] = useState(false)
  const [error, setError] = useState("")
  const [declined, setDeclined] = useState(false)
  const [rows, setRows] = useState<BatchResult[]>([])
  const stop = useRef<ReturnType<typeof runBatch>>(undefined)
  const [pilot, setPilot] = useState(true)
  const [threshold, limit] = useState(1)
  const [paused, pause] = useState(false)
  const live = useRef(true)
  const { redact } = usePreferences()
  const selected = catalog.hosts.filter((h) => selection.has(h.id) && h.auth !== "pending")
  const title = t("Run") + " · " + (review?.requests[0].snippet.name ?? snippet.name)
  const invalid = !snippet.code.trim() || snippet.code.includes("\0")

  useEffect(() => {
    live.current = true
    return () => {
      live.current = false
      stop.current?.()
    }
  }, [])

  async function prepare() {
    if (checking || invalid || !selected.length) return
    setChecking(true)
    setError("")
    setDeclined(false)
    const pins = { ...catalog.known }
    try {
      const plan = await reviewBatch(snippet, selected, catalog.identities, concurrency, async (host) => {
        if (!live.current) return
        const key = endpoint(host)
        if (!pins[key]) {
          if (!(await ensureVerified(host)) || !live.current) return
          const current = await load()
          if (!current.known[key]) throw t("The command, server or host key changed. Review this run again.")
          pins[key] = current.known[key]
        }
        return pins[key]
      })
      if (live.current) {
        setReview(plan)
        setDeclined(!plan)
      }
    } catch (e) {
      if (live.current) setError(t(String(e)))
    } finally {
      if (live.current) setChecking(false)
    }
  }

  function run(plan: BatchReview) {
    if (stop.current) return
    const id = Symbol()
    stop.current = runBatch(
      plan,
      (request, onEvent) => stream("batch_snippet", crypto.randomUUID(), { request }, onEvent),
      (results, waiting) => {
        if (live.current) pause(waiting)
        const count = results.filter((row) => row.ended === undefined).length
        if (count) batches.set(id, { title, count, stop: () => stop.current?.() })
        else batches.delete(id)
        if (live.current) setRows(results)
      },
      { pilot, threshold },
    )
  }

  if (rows.length)
    return <Results title={title} rows={rows} stop={(host) => stop.current?.(host)} close={close}
      paused={paused} toggle={() => paused ? stop.current?.resume() : stop.current?.pause()}
      retry={() => {
        const requests = retryable(rows)
        if (!requests.length || !review) return
        stop.current = undefined
        select(new Set(requests.map(r => r.host.id)))
        setReview({ requests, concurrency: review.concurrency })
        setRows([])
      }} />
  if (review)
    return (
      <Modal wide title={title} close={close} className="batchSheet batchReview">
        <Review review={review} />
        {review.requests.length > 1 && <div className="batchOptions">
          <label><input type="checkbox" checked={pilot} onChange={e => setPilot(e.target.checked)} />
            {t("Run first, then pause")} · {visible(review.requests[0].host.name)}</label>
          <label>{t("Pause after failures")}
            <select value={threshold} onChange={e => limit(Number(e.target.value))}>
              {[1, 2, 3, 5, 10].map(n => <option key={n}>{n}</option>)}
            </select>
          </label>
        </div>}
        <footer>
          <button className="border" onClick={() => setReview(undefined)}>
            {t("Back")}
          </button>
          <button
            className="primary"
            onClick={(e) => {
              if (e.detail < 2) run(review)
            }}
          >
            <Play />
            {t(pilot && review.requests.length > 1 ? "Run first server" : "Run")}
          </button>
        </footer>
      </Modal>
    )

  return (
    <Modal
      wide
      className="batchSheet batchPicker"
      title={title}
      close={close}
      subtitle={t("Set up login on each server before running.")}
    >
      <ServerChoices
        hosts={catalog.hosts}
        selected={selection}
        setSelected={select}
        disabled={checking}
        requireLogin
      />
      <div className="batchOptions">
        <label>
          {t("Concurrent servers")}
          <select
            value={concurrency}
            disabled={checking}
            onChange={(e) => setConcurrency(Number(e.target.value) as Parallelism)}
          >
            {parallelism.map((n) => (
              <option key={n}>{n}</option>
            ))}
          </select>
        </label>
        {redact !== "none" && <small>{t("Review shows server names, addresses and fingerprints.")}</small>}
        {declined && <small role="status">{t("Verification stopped. No commands ran.")}</small>}
        {(error || invalid) && (
          <p role="alert" className="error">
            {invalid ? t("This snippet has no valid command to run.") : error}
          </p>
        )}
      </div>
      <footer>
        <span className="grow">{t("{count} selected").replace("{count}", String(selected.length))}</span>
        <button className="border" onClick={close}>
          {t("Cancel")}
        </button>
        <button className="primary" onClick={prepare} disabled={!selected.length || invalid || checking}>
          {checking && <LoaderCircle className="batchSpin" />}
          {t(checking ? "Checking host key…" : "Review")}
        </button>
      </footer>
    </Modal>
  )
}

// Display control and bidirectional formatting characters explicitly during
// review. The original bytes are still sent to the SSH exec channel.
function visible(value: string) {
  return value.replace(
    /[\x00-\x08\x0b-\x1f\x7f-\x9f\u200b-\u200f\u202a-\u202e\u2066-\u2069]/g,
    (c) => "⟦U+" + c.charCodeAt(0).toString(16).toUpperCase().padStart(4, "0") + "⟧",
  )
}

function Review({ review }: { review: BatchReview }) {
  const { requests, concurrency } = review
  const code = requests[0].snippet.code
  return (
    <div className="batchReviewBody">
      <strong>{t("Review the command and servers before running.")}</strong>
      <pre dir="ltr" tabIndex={0}>
        {visible(code)}
      </pre>
      <div className="batchSummary">
        <strong>
          {t("Servers")} · {requests.length}
        </strong>
        <span>
          {t("Concurrent servers")} · {Math.min(requests.length, concurrency)}
        </span>
      </div>
      <div className="batchTargets" tabIndex={0}>
        {requests.map((request) => {
          const h = request.host
          const users = loginNames(request)
          return (
            <div key={h.id}>
              <bdi>{visible(h.name)} <Environment id={h.id}/></bdi>
              <code dir="ltr">
                {visible(users || t("Automatic"))}@{visible(hostPort(h.address, h.port))}
              </code>
              <small>
                <ShieldCheck />
                <code>{request.fingerprint}</code>
              </small>
              {h.proxy && (
                <small>
                  ProxyCommand <code dir="ltr">{visible(h.proxy)}</code>
                </small>
              )}
            </div>
          )
        })}
      </div>
    </div>
  )
}

function duration(row: BatchResult, now: number) {
  if (row.started === undefined) return t(row.state)
  const elapsed = Math.max(0, (row.ended ?? now) - row.started) / 1000
  return elapsed.toFixed(1) + " " + t("s")
}

function StateIcon({ state }: { state: BatchResult["state"] }) {
  if (state === "Complete") return <Check className="batchSuccess" />
  if (state === "Failed") return <CircleAlert className="danger" />
  if (state === "Cancelled") return <Ban />
  if (state === "Queued") return <Clock3 />
  return <LoaderCircle className="accent batchSpin" />
}

function Output({ row, active, stop }: { row: BatchResult; active: boolean; stop?: () => void }) {
  const [copy, setCopy] = useState("")
  const begin = row.executed ? "[*] " + t("Execution started") : ""
  const end =
    row.ended === undefined
      ? ""
      : row.state === "Complete"
        ? "[*] " + t("Execution completed")
        : row.state === "Cancelled"
          ? "[*] " + t("Cancelled")
          : "[E] " +
            visible(
              row.error ? t(row.error) : t("Exit code {code}").replace("{code}", String(row.exitCode)),
            )
  useEffect(() => {
    if (!copy) return
    const timer = setTimeout(() => setCopy(""), 2000)
    return () => clearTimeout(timer)
  }, [copy])

  return (
    <section className="batchOutput" inert={!active} aria-hidden={!active}>
      <div className="batchOutputBar">
        <span className="grow" role="status">
          {t(uncertain(row) ? "Result unknown" : row.state)}
          {row.exitCode !== undefined &&
            " · " + t("Exit code {code}").replace("{code}", String(row.exitCode))}
        </span>
        {stop && row.started !== undefined && row.ended === undefined && (
          <button
            className="border"
            title={t("Disconnect this server and continue with the queue. Its command may keep running.")}
            disabled={row.state === "Stopping…"}
            onClick={stop}
          >
            <Square />
            {t("Stop this run")}
          </button>
        )}
        <button
          className="border"
          disabled={!row.output.length && !row.error}
          aria-live="polite"
          onClick={async () => {
            const text = [row.output.text(), row.error && t(row.error)].filter(Boolean).join("\n")
            try {
              await writeClipboard(text)
              setCopy("Copied")
            } catch {
              setCopy("Copy failed")
            }
          }}
        >
          {copy === "Copied" ? <Check /> : <Copy />}
          {t(copy || "Copy output")}
        </button>
      </div>
      {row.output.truncated && (
        <small className="batchNotice">
          {t("Only the latest 1,048,576 characters of output are retained, up to 8 MiB.")}
        </small>
      )}
      {row.error && (
        <pre className="batchFailure" role="alert">
          {t(row.error)}
        </pre>
      )}
      {row.executed || row.ended !== undefined ? (
        <Suspense fallback={<p className="batchEmpty">{t("Loading…")}</p>}>
          <BatchTerminal output={row.output} begin={begin} end={end} />
        </Suspense>
      ) : (
        <p className="batchEmpty">{t("Waiting for output…")}</p>
      )}
    </section>
  )
}

function Results({
  paused, toggle, retry,
  title,
  rows,
  stop,
  close,
}: {
  paused: boolean
  toggle: () => void
  retry: () => void
  title: string
  rows: BatchResult[]
  stop: (host?: string) => void
  close: () => void
}) {
  const [index, select] = useState(0)
  const [visited, setVisited] = useState(() => new Set([0]))
  const [now, tick] = useState(performance.now())
  const [confirm, setConfirm] = useState(false)
  const { redact } = usePreferences()
  const finished = rows.filter((row) => row.ended !== undefined).length
  const running = finished < rows.length
  const stopping = running && rows.every((row) => row.ended !== undefined || row.state === "Stopping…")
  const stoppingOne = !stopping && rows.some((row) => row.state === "Stopping…")
  const cancelled = rows.some((row) => row.state === "Cancelled")
  const progress = t("{done} of {total} finished")
    .replace("{done}", String(finished))
    .replace("{total}", String(rows.length))
  const stopNotice = t(
    "Stopping disconnects SSH and skips queued servers. Commands already started on a server may continue.",
  )
  const dismiss = () => (running && !stopping ? setConfirm(true) : close())
  useEffect(() => {
    if (!running) return
    const timer = setInterval(() => tick(performance.now()), 250)
    return () => clearInterval(timer)
  }, [running])

  return (
    <>
      <Modal wide className="batchSheet batchResults" title={title} close={dismiss}>
        <div className="batchRunBody">
          <div className="batchSplit">
            <div className="batchHosts" role="group" aria-label={t("Servers")}>
              {rows.map((row, i) => {
                const h = row.request.host
                const name = displayName(h, redact)
                const address = redact === "none" ? hostPort(h.address, h.port) : ""
                const label = [name, address, t(row.state)].filter(Boolean).join(" · ")
                return (
                  <button
                    key={h.id}
                    aria-pressed={i === index}
                    onClick={() => {
                      select(i)
                      if (!visited.has(i)) setVisited(new Set(visited).add(i))
                    }}
                    title={label}
                    aria-label={label}
                  >
                    <bdi>{name} <Environment id={h.id} /></bdi>
                    <span className="batchState">
                      <StateIcon state={row.state} />{uncertain(row) && "?"}
                      {duration(row, now)}
                    </span>
                  </button>
                )
              })}
            </div>
            <div className="batchPanes">
              {/* Keep visited xterm buffers mounted, including their scroll position and selection. */}
              {rows.map((row, i) =>
                visited.has(i) ? (
                  <Output
                    key={row.request.host.id}
                    row={row}
                    active={i === index}
                    stop={rows.length > 1 ? () => stop(row.request.host.id) : undefined}
                  />
                ) : null,
              )}
            </div>
          </div>
          <progress value={finished} max={rows.length} aria-label={progress} />
          {stopping && <small>{stopNotice}</small>}
          {!stopping && (stoppingOne || cancelled) && (
            <small>{t("Commands already started on a server may continue.")}</small>
          )}
        </div>
        <footer>
          <span className="grow" role="status">
            {progress}
          </span>
          {running && !stopping && rows.some(r => r.state === "Queued") && (
            <button className="border" onClick={toggle}>{t(paused ? "Continue queued servers" : "Pause queue")}</button>
          )}
          {!running && !!retryable(rows).length && <button className="border" onClick={retry}>{t("Review failed servers")}</button>}
          {running && (
            <button className="border" title={stopNotice} disabled={stopping} onClick={() => stop()}>
              <Square />
              {t(stopping ? "Stopping…" : "Stop")}
            </button>
          )}
          <button className="primary" onClick={dismiss}>
            {t("Done")}
          </button>
        </footer>
      </Modal>
      {confirm && running && (
        <Modal title={t("Stop running this snippet?")} close={() => setConfirm(false)}>
          <div className="sheetBody">{stopNotice}</div>
          <footer>
            <button className="border" onClick={() => setConfirm(false)}>
              {t("Keep running")}
            </button>
            <button
              className="primary destructive"
              onClick={() => {
                stop()
                close()
              }}
            >
              {t("Stop and Close")}
            </button>
          </footer>
        </Modal>
      )}
    </>
  )
}
