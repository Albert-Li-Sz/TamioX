import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react"
import {
  ArrowDown,
  ArrowUp,
  Check,
  Copy,
  Ellipsis,
  FileText,
  LoaderCircle,
  Play,
  RefreshCw,
  RotateCw,
  Square,
  Terminal,
  TriangleAlert,
} from "lucide-react"
import { call, stream, t, writeClipboard } from "./api"
import { bytes, pct, type Host } from "./model"
import { displayAddress, displayName, setPreference, usePreferences } from "./preferences"
import {
  historyLength,
  plot,
  recordTrend,
  sortProcesses,
  type ContainerRow,
  type MonitorMetrics,
  type ProcessRow,
  type ProcessSort,
  type Trend,
  type TrendPoint,
} from "./monitorModel"
import "./monitor.css"

const tabs = ["Overview", "Processes", "Containers"] as const
type Tab = (typeof tabs)[number]
export type MonitorProps = {
  host: Host
  onContainer: (host: Host, container: { id: string; mode: "shell" | "logs" }, source: Source) => void
}
type PanelProps = MonitorProps & { tab: Tab; dedicated?: boolean; onReady?: () => void }
type Source = { host: string; address: string; port: number; username: string; account: string; pin: string }
type Reading = {
  source: Source
  reading: MonitorMetrics | ProcessRow[] | ContainerRow[]
  time: number
}
type FeedState = { current?: Reading; points: TrendPoint[]; waiting: boolean; error?: string }
type Listener = (data: FeedState) => void

// The inspector and an open monitor may show the same server at once.
// Share their detailed stream until the last subscriber leaves.
function createFeed(host: string, view: Tab) {
  const listeners = new Map<Listener, boolean>()
  const dedicated = () => [...listeners.values()].some(Boolean)
  let state: FeedState = { points: [], waiting: true }
  let cancel: (() => void) | undefined,
    timer: number | undefined,
    generation = 0,
    retries = 0,
    interval = 0
  function publish(next: FeedState) {
    state = next
    for (const listener of listeners.keys()) listener(state)
  }
  function stop() {
    generation++
    window.clearTimeout(timer)
    cancel?.()
    cancel = undefined
  }
  function refresh() {
    stop()
    const active = generation
    let retry = false
    publish({ ...state, waiting: true, error: undefined })
    cancel = stream(
      "monitor_stream",
      crypto.randomUUID(),
      { host, view: view.toLowerCase(), interval, dedicated: dedicated() },
      (event) => {
        if (active !== generation) return
        if (event.type === "end") {
          cancel = undefined
          publish({ ...state, waiting: false, error: event.value || "Session closed" })
          if (retry) timer = window.setTimeout(refresh, Math.min(++retries * 5000, 30000))
          return
        }
        if (event.type !== "status") return
        if (event.value === "network-error") {
          retry = true
          return
        }
        try {
          const sample: Reading = JSON.parse(event.value)
          if (
            sample.source.host !== host ||
            !sample.source.pin ||
            !sample.reading ||
            (view === "Overview") === Array.isArray(sample.reading)
          )
            throw new Error()
          sample.time = Date.now()
          const same = state.current?.source.pin === sample.source.pin
          const points = Array.isArray(sample.reading)
            ? []
            : recordTrend(same ? state.points : [], sample.reading, sample.time)
          retries = 0
          publish({ current: sample, points, waiting: false })
        } catch {
          stop()
          publish({ ...state, waiting: false, error: "Invalid monitoring data." })
        }
      },
    )
  }
  return {
    subscribe(listener: Listener, open: boolean) {
      const previous = dedicated()
      listeners.set(listener, open)
      if (interval && previous !== dedicated()) refresh()
      else listener(state)
    },
    unsubscribe(listener: Listener) {
      const previous = dedicated()
      listeners.delete(listener)
      if (listeners.size) {
        if (previous !== dedicated()) refresh()
        return false
      }
      stop()
      return true
    },
    setInterval(seconds: number) {
      if (seconds !== interval) {
        interval = seconds
        refresh()
      }
    },
    refresh,
  }
}
const feeds = new Map<string, ReturnType<typeof createFeed>>()
function connectionKey(host: Host) {
  return JSON.stringify([
    host.id,
    host.address,
    host.port,
    host.username,
    host.identity,
    host.auth,
    host.proxy,
    host.agentSocket,
    host.agentKey,
  ])
}
function useFeed(host: Host, tab: Tab, dedicated: boolean) {
  const { interval } = usePreferences()
  const [state, set] = useState<FeedState>({ points: [], waiting: true })
  const key = connectionKey(host) + tab
  useEffect(() => {
    const feed = feeds.get(key) ?? createFeed(host.id, tab)
    feeds.set(key, feed)
    feed.subscribe(set, dedicated)
    return () => {
      if (feed.unsubscribe(set)) feeds.delete(key)
    }
  }, [key, host.id, tab, dedicated])
  useEffect(() => {
    feeds.get(key)?.setInterval(interval)
  }, [key, interval])
  return { ...state, refresh: () => feeds.get(key)?.refresh() }
}

const rate = (n?: number | null) => (n == null ? "—" : bytes(Math.round(n)) + "/s")
const kib = (n?: number) => (n == null ? "—" : bytes(Math.round(n * 1024)))
const percent = (n?: number | null) => (n == null ? "—" : n.toFixed(1) + "%")
const bounded = (n?: number | null) => Math.max(0, Math.min(100, n ?? 0))
const stamp = (time: number) => new Date(time).toLocaleTimeString()
function duration(n?: number) {
  if (n == null) return "—"
  if (n < 60) return Math.floor(n) + t("s")
  const days = Math.floor(n / 86400),
    hours = Math.floor(n / 3600) % 24,
    minutes = Math.floor(n / 60) % 60
  return [days && days + t("d"), (days || hours) && hours + t("h"), minutes + t("min")]
    .filter((v) => v !== 0)
    .join(" ")
}

function Facts({ items, className = "" }: { items: [string, ReactNode][]; className?: string }) {
  return (
    <dl className={"monFacts " + className}>
      {items.map(([label, value]) => (
        <div key={label}>
          <dt>{t(label)}</dt>
          <dd>{value ?? "—"}</dd>
        </div>
      ))}
    </dl>
  )
}
function Card({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="card monCard">
      <h2>{t(title)}</h2>
      {children}
    </section>
  )
}
function Bar({ value, cache }: { value?: number | null; cache?: number }) {
  const n = bounded(value)
  return (
    <div className="monBar" aria-hidden="true">
      <span
        style={{
          width: n + "%",
          background: n >= 90 ? "var(--danger)" : n >= 75 ? "var(--warning)" : undefined,
        }}
      />
      <span style={{ width: Math.min(bounded(cache), 100 - n) + "%" }} />
    </div>
  )
}

function Chart({ points, series, label }: { points: TrendPoint[]; series: Trend; label: string }) {
  const [selected, select] = useState<number>()
  const { max, segments } = plot(points, series)
  const end = points.length - 1,
    index = Math.min(end, selected ?? end)
  const current = points[index]
  const format = series === "cpu" || series === "memory" ? percent : rate
  const caption = current ? stamp(current.time) + " · " + format(current[series]) : "—"
  const latest = segments.at(-1)?.at(-1)
  const x = end === 0 ? 100 : (index / end) * 100
  if (!latest) return null
  return (
    <div className="monChart">
      <div className="monAxis">
        <small>{format(max)}</small>
        <small>0</small>
      </div>
      <div
        className="monPlot"
        role="slider"
        aria-label={t(label) + " · " + t("Recent samples")}
        aria-valuemin={1}
        aria-valuemax={points.length}
        aria-valuenow={index + 1}
        aria-valuetext={caption}
        tabIndex={0}
        onMouseMove={(e) => {
          const rect = e.currentTarget.getBoundingClientRect()
          select(Math.max(0, Math.round(((e.clientX - rect.left) / rect.width) * end)))
        }}
        onMouseLeave={() => select(undefined)}
        onBlur={() => select(undefined)}
        onFocus={() => select(end)}
        onKeyDown={(e) => {
          const next = { ArrowLeft: index - 1, ArrowRight: index + 1, Home: 0, End: end }[e.key]
          if (next != null) {
            e.preventDefault()
            e.stopPropagation()
            select(Math.max(0, Math.min(next, end)))
          }
        }}
      >
        <svg viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
          {[0, 50, 100].map((v) => (
            <path
              key={v}
              d={"M0 " + v + "H100"}
              stroke="var(--line)"
              strokeDasharray="3 3"
              vectorEffect="non-scaling-stroke"
            />
          ))}
          {segments.map((segment) => {
            const line = segment.map((p) => p.x + "," + p.y).join(" ")
            return (
              <g key={segment[0].index}>
                <polygon
                  points={segment[0].x + ",100 " + line + " " + segment[segment.length - 1].x + ",100"}
                  fill="currentColor"
                  opacity=".1"
                />
                <polyline
                  points={line}
                  stroke="currentColor"
                  strokeWidth="1.8"
                  vectorEffect="non-scaling-stroke"
                  strokeLinejoin="round"
                  fill="none"
                />
              </g>
            )
          })}
        </svg>
        {segments
          .map((s) => s[s.length - 1])
          .map((p) => (
            <i key={p.index} style={{ left: p.x + "%", top: p.y + "%" }} />
          ))}
        {selected != null && (
          <>
            <span className="monGuide" style={{ left: x + "%" }} />
            <span className="monCaption">{caption}</span>
          </>
        )}
      </div>
    </div>
  )
}

function Load({ m }: { m: MonitorMetrics }) {
  const values = [m.load, m.load5, m.load15]
  return (
    <Card title="System Load">
      <div className="monRow">
        <div>
          <b className="monNumber">{m.load?.toFixed(2) ?? "—"}</b>
          <div className="monLegend">
            {values.map((v, i) => (
              <span key={i}>
                <i /> {[1, 5, 15][i]}
                {t("min")} {v?.toFixed(2) ?? "—"}
              </span>
            ))}
          </div>
        </div>
        {!!m.cores && (
          <svg className="monRings" viewBox="0 0 68 68" aria-hidden="true">
            {values.map((value, i) => (
              <g key={i} transform="rotate(-90 34 34)" fill="none" strokeWidth="5">
                <circle cx="34" cy="34" r={30 - i * 8} stroke="var(--line)" />
                {value !== undefined && value > 0 && (
                  <circle
                    cx="34"
                    cy="34"
                    r={30 - i * 8}
                    stroke="currentColor"
                    pathLength="100"
                    strokeLinecap="round"
                    strokeDasharray={bounded((value / m.cores!) * 100) + " 100"}
                  />
                )}
              </g>
            ))}
          </svg>
        )}
      </div>
    </Card>
  )
}

function Processor({ m, points }: { m: MonitorMetrics; points: TrendPoint[] }) {
  const parts = [
    ["User", m.cpuUser],
    ["Kernel", m.cpuSystem],
    ["I/O wait", m.cpuWait],
    ["Nice", m.cpuNice],
    ["Idle", m.cpuIdle],
    ["Steal", m.cpuSteal],
    ["IRQ", m.cpuIrq],
    ["Soft IRQ", m.cpuSoftIrq],
  ] as const
  return (
    <Card title="Processor">
      <div className="monRow">
        <b className="monNumber">{pct(m.cpu)}</b>
        {m.cores != null && (
          <small>
            {m.cores} {t("Cores")}
          </small>
        )}
      </div>
      <Chart points={points} series="cpu" label="Processor" />
      <Facts
        className="monCpuParts"
        items={parts.filter(([, v]) => v != null).map(([k, v]) => [k, percent(v)])}
      />
      {m.coreUsage.length > 0 && (
        <div className="monCores">
          {m.coreUsage.map((core) => (
            <span key={core.id} title={"CPU " + core.id + " · " + percent(core.usage)}>
              <small>#{core.id}</small>
              <strong>{pct(core.usage)}</strong>
              <Bar value={core.usage} />
            </span>
          ))}
        </div>
      )}
    </Card>
  )
}

function Memory({ m, points }: { m: MonitorMetrics; points: TrendPoint[] }) {
  return (
    <Card title="Memory">
      <div className="monRow">
        <b className="monNumber">{pct(m.memory)}</b>
        <small>
          {kib(m.ramUsed)} / {kib(m.ram)}
        </small>
      </div>
      <Bar value={m.memory} cache={m.cache} />
      <Facts
        items={[
          ["Used", kib(m.ramUsed)],
          ["Cache", kib(m.ramCache)],
          ["Free", kib(m.ramFree)],
        ]}
      />
      <Chart points={points} series="memory" label="Memory" />
      {m.swap != null && m.swap > 0 && (
        <>
          <div className="monRow">
            <strong>{t("Swap")}</strong>
            <small>
              {kib(m.swapUsed)} / {kib(m.swap)}
            </small>
          </div>
          <Bar value={m.swapUsed != null ? (100 * m.swapUsed) / m.swap : undefined} />
        </>
      )}
    </Card>
  )
}

function Network({ m, points }: { m: MonitorMetrics; points: TrendPoint[] }) {
  return (
    <>
      <div className="monRates">
        {(["down", "up"] as const).map((key) => {
          const title = key === "down" ? "Receive" : "Transmit"
          return (
            <Card key={key} title={title}>
              <b className="monSpeed">
                {rate(key === "down" ? m.networkDownBytesPerSecond : m.networkUpBytesPerSecond)}
              </b>
              <Chart points={points} series={key} label={title} />
            </Card>
          )
        })}
      </div>
      <Card title="Network">
        <Facts
          items={[
            ["Received", bytes(m.rx)],
            ["Sent", bytes(m.tx)],
          ]}
        />
        <small>{t("Totals exclude virtual interfaces and loopback.")}</small>
        {m.interfaces.map((device) => (
          <div className="monDevice" key={device.name}>
            <code>{device.name}</code>
            <span title={bytes(device.rx)}>
              <ArrowDown />
              {rate(device.down)}
            </span>
            <span title={bytes(device.tx)}>
              <ArrowUp />
              {rate(device.up)}
            </span>
          </div>
        ))}
        {m.tcpRetrans != null && (
          <div className="monTcp">
            <div className="monRow">
              <strong>{t("TCP retransmissions")}</strong>
              <b title={m.RetransSegs + " / " + m.OutSegs}>{percent(m.tcpRetrans)}</b>
            </div>
            <Facts
              items={[
                ["Active opens", m.ActiveOpens],
                ["Passive opens", m.PassiveOpens],
                ["Failed attempts", m.AttemptFails],
              ]}
            />
          </div>
        )}
      </Card>
    </>
  )
}

function Dashboard({ host, m, points }: { host: Host; m: MonitorMetrics; points: TrendPoint[] }) {
  const { redact } = usePreferences()
  return (
    <>
      <Facts
        className="monSystem"
        items={[
          ["Hostname", redact === "none" ? m.hostname : "••••••"],
          ["OS", m.os],
          ["Uptime", duration(m.uptime)],
          ["Address", displayAddress(host, redact)],
        ]}
      />
      <div className="monColumns">
        <div className="monStack">
          <Load m={m} />
          <Processor m={m} points={points} />
          <Memory m={m} points={points} />
          {m.disks.length > 0 && (
            <Card title="Disks">
              {m.disks.map((d, i) => (
                <div key={i} className="monDisk">
                  <div className="monRow">
                    <code>{d.mount}</code>
                    <small>
                      {kib(d.usedKiB)} / {kib(d.sizeKiB)} · {pct(d.usedPercent)}
                    </small>
                  </div>
                  <Bar value={d.usedPercent} />
                </div>
              ))}
            </Card>
          )}
        </div>
        <div className="monStack">
          <Network m={m} points={points} />
          {m.gpus.length > 0 && (
            <Card title="Graphics">
              {m.gpus.map((g, i) => (
                <div key={i} className="monDisk">
                  <div className="monRow">
                    <strong>{g.name}</strong>
                    <b>{percent(g.utilization)}</b>
                  </div>
                  {g.utilization != null && <Bar value={g.utilization} />}
                  <div className="monRow">
                    {g.memoryUsed != null && g.memoryTotal != null && (
                      <small>
                        {g.memoryUsed} / {g.memoryTotal} MiB
                      </small>
                    )}
                    {g.temperature != null && <small>{g.temperature} °C</small>}
                    {g.fan != null && (
                      <small>
                        {t("Fan")} {pct(g.fan)}
                      </small>
                    )}
                  </div>
                </div>
              ))}
            </Card>
          )}
        </div>
      </div>
    </>
  )
}

type Action =
  | { kind: "terminate" | "force"; pid: number; started: string }
  | { kind: "start" | "stop" | "restart"; id: string }
type Pending = { action: Action; name: string; source: Source }
type Controls = {
  ask: (action: Action, name: string) => void
  copy: (value: string) => void
  disabled: boolean
}
const actionLabels = {
  terminate: "Terminate",
  force: "Force terminate",
  start: "Start",
  stop: "Stop",
  restart: "Restart",
}
const actionPrompts = {
  terminate: "Send SIGTERM to this process?",
  force: "Send SIGKILL to this process?",
  start: "Start this container?",
  stop: "Stop this container?",
  restart: "Restart this container?",
}

function ConfirmAction({
  pending,
  host,
  cancel,
  confirm,
}: {
  pending: Pending
  host: Host
  cancel: () => void
  confirm: () => void
}) {
  const dialog = useRef<HTMLDialogElement>(null)
  const { action, name } = pending
  const { redact } = usePreferences()
  useLayoutEffect(() => {
    const el = dialog.current!
    el.showModal()
    return () => el.close()
  }, [])
  return (
    <dialog
      className="prompt monDialog"
      ref={dialog}
      aria-label={t(actionPrompts[action.kind])}
      onCancel={(e) => {
        e.preventDefault()
        cancel()
      }}
      onKeyDown={(e) => e.stopPropagation()}
    >
      <div className="sheetTitle">
        <strong>{t(actionPrompts[action.kind])}</strong>
      </div>
      <div className="monConfirm">
        <p>
          {displayName(host, redact)} · {displayAddress(host, redact)}
        </p>
        <strong>{name}</strong>
        {"pid" in action ? (
          <code>
            PID {action.pid} · {action.started}
          </code>
        ) : (
          <code>{action.id}</code>
        )}
        {action.kind === "force" && (
          <p className="danger">{t("The process will stop immediately. Unsaved data may be lost.")}</p>
        )}
      </div>
      <footer>
        <button className="border" onClick={cancel}>
          {t("Cancel")}
        </button>
        <button className={"primary " + (action.kind === "start" ? "" : "destructive")} onClick={confirm}>
          {t(actionLabels[action.kind])}
        </button>
      </footer>
    </dialog>
  )
}

function Processes({ rows, ask, copy, disabled }: Controls & { rows: ProcessRow[] }) {
  const [order, setOrder] = useState<{ key: ProcessSort; descending: boolean }>({
    key: "cpu",
    descending: true,
  })
  const [open, setOpen] = useState<string>()
  const keys: [ProcessSort, string][] = [
    ["name", "Process"],
    ["pid", "PID"],
    ["cpu", "CPU"],
    ["rss", "Memory"],
  ]
  const Direction = order.descending ? ArrowDown : ArrowUp
  return (
    <div className="monProcessList">
      <table>
        <thead>
          <tr>
            {keys.map(([key, label]) => (
              <th
                key={key}
                aria-sort={order.key === key ? (order.descending ? "descending" : "ascending") : "none"}
              >
                <button
                  onClick={() =>
                    setOrder({
                      key,
                      descending: order.key === key ? !order.descending : key === "cpu" || key === "rss",
                    })
                  }
                >
                  {t(label)} {order.key === key && <Direction />}
                </button>
              </th>
            ))}
            <th aria-label={t("Actions")} />
          </tr>
        </thead>
        {sortProcesses(rows, order.key, order.descending).map((row) => {
          const id = row.pid + row.started
          const expanded = open === id
          const toggle = () => setOpen(expanded ? undefined : id)
          return (
            <tbody key={id} className={expanded ? "monSelected" : ""}>
              <tr
                onContextMenu={(e) => {
                  e.preventDefault()
                  setOpen(id)
                }}
              >
                <td>
                  <code title={row.name}>{row.name}</code>
                </td>
                <td>{row.pid}</td>
                <td>{percent(row.cpu)}</td>
                <td>{kib(row.rss)}</td>
                <td>
                  <button
                    className="icon"
                    aria-expanded={expanded}
                    aria-label={t("Actions") + " · " + row.name + " · " + row.pid}
                    title={t("Actions")}
                    onClick={toggle}
                  >
                    <Ellipsis />
                  </button>
                </td>
              </tr>
              {expanded && (
                <tr>
                  <td colSpan={5}>
                    <div className="monCommands">
                      <button className="border" onClick={() => copy(String(row.pid))}>
                        <Copy />
                        {t("Copy PID")}
                      </button>
                      {(["terminate", "force"] as const).map((kind) => (
                        <button
                          className="danger border"
                          key={kind}
                          disabled={disabled || row.pid <= 1}
                          onClick={() => ask({ kind, pid: row.pid, started: row.started }, row.name)}
                        >
                          {t(actionLabels[kind])}…
                        </button>
                      ))}
                    </div>
                  </td>
                </tr>
              )}
            </tbody>
          )
        })}
      </table>
    </div>
  )
}

function Containers({
  host,
  rows,
  source,
  onContainer,
  ask,
  copy,
  disabled,
}: Controls & MonitorProps & { rows: ContainerRow[]; source: Source }) {
  if (rows.length === 0) return <p className="monNotice">{t("No containers on this server.")}</p>
  return (
    <div className="monContainers">
      {rows.map((c) => {
        const running = c.state === "running"
        const warn = c.status.includes("unhealthy") || !running
        return (
          <article className="card monCard" key={c.id}>
            <div className="monRow">
              <strong>{c.name}</strong>
              <small className={warn ? "danger" : ""}>{c.status || c.state}</small>
            </div>
            <div className="monRow">
              <code>{c.image}</code>
              <button
                className="soft monCopy"
                title={t("Copy ID") + " · " + c.id}
                aria-label={t("Copy ID")}
                onClick={() => copy(c.id)}
              >
                <Copy />
                {c.id.slice(0, 12)}
              </button>
            </div>
            {running && (
              <Facts
                items={[
                  ["CPU", c.cpu],
                  ["Memory", c.memory],
                  ["Block R/W", c.block],
                  ["Net ↓/↑", c.network],
                ]}
              />
            )}
            <div className="monCommands">
              {running ? (
                <>
                  <button
                    className="border"
                    disabled={disabled}
                    onClick={() => ask({ kind: "restart", id: c.id }, c.name)}
                  >
                    <RotateCw />
                    {t("Restart")}
                  </button>
                  <button
                    className="border danger"
                    disabled={disabled}
                    onClick={() => ask({ kind: "stop", id: c.id }, c.name)}
                  >
                    <Square />
                    {t("Stop")}
                  </button>
                </>
              ) : (
                <button
                  className="border"
                  disabled={disabled}
                  onClick={() => ask({ kind: "start", id: c.id }, c.name)}
                >
                  <Play />
                  {t("Start")}
                </button>
              )}
              <button
                className="border"
                disabled={disabled}
                onClick={() => onContainer(host, { id: c.id, mode: "logs" }, source)}
              >
                <FileText />
                {t("Logs")}
              </button>
              {running && (
                <button
                  className="border"
                  disabled={disabled}
                  onClick={() => onContainer(host, { id: c.id, mode: "shell" }, source)}
                >
                  <Terminal />
                  {t("Shell")}
                </button>
              )}
            </div>
          </article>
        )
      })}
    </div>
  )
}

function Operations({
  host,
  tab,
  onContainer,
  current,
  disabled,
  refresh,
}: PanelProps & { current: Reading; disabled: boolean; refresh: () => void }) {
  const [pending, show] = useState<Pending>()
  const [busy, setBusy] = useState(false)
  const [notice, setNotice] = useState<{ error: boolean; value: string }>()
  const { redact } = usePreferences()
  useEffect(() => {
    if (!notice || notice.error) return
    const timer = window.setTimeout(() => setNotice(undefined), 3000)
    return () => clearTimeout(timer)
  }, [notice])
  async function copy(value: string) {
    try {
      await writeClipboard(value)
      setNotice({ error: false, value: "Copied" })
    } catch {
      setNotice({ error: true, value: "Could not copy to clipboard." })
    }
  }
  async function confirm() {
    if (!pending || busy) return
    show(undefined)
    setBusy(true)
    setNotice(undefined)
    try {
      await call("monitor_action", { action: pending.action, source: pending.source, confirmed: true })
      setNotice({ error: false, value: "Action completed." })
      refresh()
    } catch (e) {
      setNotice({ error: true, value: redact === "none" ? String(e) : "Action failed." })
    } finally {
      setBusy(false)
    }
  }
  const controls: Controls = {
    ask: (action, name) => show({ action, name, source: current.source }),
    copy,
    disabled: busy || disabled,
  }
  return (
    <>
      {busy && (
        <p className="monNotice" role="status">
          <LoaderCircle />
          {t("Applying action…")}
        </p>
      )}
      {notice && (
        <div className={"monNotice " + (notice.error ? "danger" : "")} role="status">
          {notice.error ? <TriangleAlert /> : <Check />}
          {t(notice.value)}
          {notice.error && (
            <button className="border" onClick={() => setNotice(undefined)}>
              {t("Close")}
            </button>
          )}
        </div>
      )}
      {tab === "Processes" ? (
        <Processes rows={current.reading as ProcessRow[]} {...controls} />
      ) : (
        <Containers
          host={host}
          source={current.source}
          onContainer={onContainer}
          rows={current.reading as ContainerRow[]}
          {...controls}
        />
      )}
      {pending && (
        <ConfirmAction pending={pending} host={host} cancel={() => show(undefined)} confirm={confirm} />
      )}
    </>
  )
}

function Panel(props: PanelProps) {
  const { host, tab } = props
  const { current, points, waiting, error, refresh } = useFeed(host, tab, props.dedicated === true)
  const ready = useRef(false)
  useEffect(() => {
    if (props.dedicated && current && !waiting && !error && !ready.current) {
      ready.current = true
      props.onReady?.()
    }
  }, [props.dedicated, props.onReady, current, waiting, error])
  const { redact } = usePreferences()
  return (
    <div className="monitorPanel">
      <div className="monStatus">
        <small>
          {current ? t("Updated") + " " + stamp(current.time) : waiting ? t("Connecting…") : t("Offline")}
        </small>
        {current && tab === "Overview" && (
          <small>
            {t("Recent samples")} · {points.length}/{historyLength}
          </small>
        )}
        <button
          className="icon"
          title={t("Refresh")}
          aria-label={t("Refresh")}
          disabled={waiting}
          onClick={refresh}
        >
          {waiting ? <LoaderCircle /> : <RefreshCw />}
        </button>
      </div>
      {error && (
        <p className="monNotice danger" role="alert">
          <TriangleAlert />
          {redact === "none" ? t(error) : t("Could not refresh monitoring data.")}
        </p>
      )}
      {current &&
        (tab === "Overview" ? (
          <Dashboard host={host} m={current.reading as MonitorMetrics} points={points} />
        ) : (
          <Operations {...props} current={current} disabled={waiting || !!error} refresh={refresh} />
        ))}
    </div>
  )
}

export function MonitorPanel(props: PanelProps) {
  return <Panel key={connectionKey(props.host) + props.tab} {...props} />
}

export function Monitor(props: MonitorProps & { onReady?: () => void }) {
  const { redact, interval } = usePreferences()
  const [tab, select] = useState<Tab>("Overview")
  return (
    <div className="page monitorPage">
      <div className="monHeader">
        <h1>{displayName(props.host, redact)}</h1>
        <div className="segments" aria-label={t("Monitor")}>
          {tabs.map((name) => (
            <button
              key={name}
              aria-pressed={tab === name}
              className={tab === name ? "active" : ""}
              onClick={() => select(name)}
            >
              {t(name)}
            </button>
          ))}
        </div>
        <label>
          {t("Refresh")}
          <select
            value={interval}
            onChange={(e) => setPreference("interval", Number(e.target.value))}
            title={t("Refresh interval for servers and monitors")}
          >
            {[3, 5, 10, 15, 30, 60].map((s) => (
              <option key={s} value={s}>
                {s} {t("s")}
              </option>
            ))}
          </select>
        </label>
      </div>
      <div hidden={tab !== "Overview"}>
        <MonitorPanel {...props} tab="Overview" dedicated />
      </div>
      {tab !== "Overview" && <MonitorPanel {...props} tab={tab} />}
    </div>
  )
}
