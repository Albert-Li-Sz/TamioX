import { Modal } from "./EditorFrame"
import { HistoryPanel, availability, sample as collectSample } from "./HistoryPanel"
import {
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type ReactNode,
} from "react"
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
  X,
} from "lucide-react"
import { call, language, stream, t, writeClipboard } from "./api"
import { endpoint, osLogo, pct, type Host, type Metric } from "./model"
import { uptime } from "./managementModel"
import { Ring } from "./MetricRing"
import { SlidingSegments } from "./SlidingSegments"
import { useMenu, type MenuAction } from "./ManagementControls"
import {
  canSignal,
  projectTargets,
  type ProjectOperation,
  containerCpu,
  containerPage,
  fullContainerId,
  operationError,
  processLabel,
} from "./monitorOperations"
import { displayAddress, displayName, setPreference, usePreferences } from "./preferences"
import {
  historyLength,
  inspectorTrend,
  loadRings,
  metricBytes,
  monitorSummary,
  plot,
  recordTrend,
  retryDelay,
  sortedInterfaces,
  sortProcesses,
  usageColor,
  type ContainerRow,
  type MonitorMetrics,
  type ProcessRow,
  type ProcessSort,
  type RetryKind,
  type Trend,
  type TrendPoint,
} from "./monitorModel"
import "./monitor.css"

const tabs = ["Overview", "Processes", "Containers"] as const
type Tab = (typeof tabs)[number]
export type MonitorProps = {
  host: Host
  active?: boolean
  onContainer: (host: Host, container: { id: string; mode: "shell" | "logs" }, source: Source) => void
}
type PanelProps = MonitorProps & {
  tab: Tab
  dedicated?: boolean
  background?: Metric
  onReady?: (banner?: string) => void
}
type Source = {
  host: string
  transport: string
  address: string
  port: number
  username: string
  account: string
  pin: string
}
type Reading = {
  source: Source
  queryError?: string
  warning?: string
  reading: MonitorMetrics | ProcessRow[] | ContainerRow[]
  time: number
  banner?: string
}
type FeedState = {
  current?: Reading
  points: TrendPoint[]
  waiting: boolean
  retryingQuery?: boolean
  error?: string
}
type Listener = (data: FeedState) => void

// Home observes open monitors without subscribing to SSH. Closing the
// dedicated window must immediately remove its readings from the cards.
const observers = new Set<() => void>()
let summaries = new Map<string, { pin?: string; metric: Metric }>()
function observe(listener: () => void) {
  observers.add(listener)
  return () => {
    observers.delete(listener)
  }
}
function updateSummary(key: string, state?: FeedState) {
  if (!state && !summaries.has(key)) return
  summaries = new Map(summaries)
  if (!state) summaries.delete(key)
  else {
    const { current, points, waiting, error } = state
    const metric = current && !Array.isArray(current.reading)
      ? { ...monitorSummary(current.reading, current.time, points), error: waiting ? "Connecting…" : error }
      : { error }
    summaries.set(key, { pin: current?.source.pin, metric })
  }
  for (const listener of observers) listener()
}
export function useDedicatedMetrics(hosts: Host[], known: Record<string, string>) {
  const snapshot = useSyncExternalStore(observe, () => summaries)
  return useMemo(() => {
    const result = new Map<string, Metric>()
    if (snapshot.size) {
      for (const host of hosts) {
        const summary = snapshot.get(connectionKey(host) + "Overview")
        const pin = known[endpoint(host)]
        if (summary && pin && (!summary.pin || summary.pin === pin)) result.set(host.id, summary.metric)
      }
    }
    return result
  }, [hosts, known, snapshot])
}

// The inspector and an open monitor may show the same server at once.
// Share their detailed stream until the last subscriber leaves.
function createFeed(host: string, view: Tab, key: string) {
  const listeners = new Map<Listener, boolean>()
  const dedicated = () => [...listeners.values()].some(Boolean)
  let state: FeedState = { points: [], waiting: true }
  let cancel: (() => void) | undefined,
    timer: number | undefined,
    generation = 0,
    retries = 0,
    lastRetry: RetryKind | undefined,
    interval = 0
  function publish(next: FeedState) {
    state = next
    for (const listener of listeners.keys()) listener(state)
    if (view === "Overview") updateSummary(key, dedicated() ? state : undefined)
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
    let retry: RetryKind | undefined
    let banner: string | undefined
    publish({ ...state, waiting: true, retryingQuery: false, error: undefined })
    cancel = stream(
      "monitor_stream",
      crypto.randomUUID(),
      { host, view: view.toLowerCase(), interval, dedicated: dedicated() },
      (event) => {
        if (active !== generation) return
        if (event.type === "end") {
          generation++
          cancel = undefined
          if (view === "Overview") availability(host, retry === "network-error" ? true : null)
          publish({ ...state, waiting: false, retryingQuery: false, error: event.value || "Session closed" })
          if (retry) {
            retries = retry === lastRetry ? retries + 1 : 1
            lastRetry = retry
            timer = window.setTimeout(refresh, retryDelay(retry, retries))
          }
          return
        }
        if (event.type === "banner") {
          banner = event.value || undefined
          return
        }
        if (event.type !== "status") return
        if (event.value === "network-error" || event.value === "sample-error") {
          retry = event.value
          return
        }
        try {
          const sample: Reading = JSON.parse(event.value)
          if (view !== "Overview" && sample.queryError && sample.source.host === host && sample.source.pin) {
            // The backend retries on the same verified connection. Clear the
            // old controls, including any outstanding confirmation.
            publish({ points: [], waiting: false, retryingQuery: true, error: sample.queryError })
            return
          }
          const data = sample.reading
          if (
            sample.source.host !== host ||
            !sample.source.pin ||
            !data ||
            (view === "Overview") === Array.isArray(data) ||
            (!Array.isArray(data) && ![data.coreUsage, data.disks, data.gpus, data.interfaces].every(Array.isArray))
          )
            throw new Error()
          sample.time = Date.now()
          if (!Array.isArray(data)) collectSample(host, monitorSummary(data, sample.time, []))
          sample.banner = banner
          const same =
            state.current?.source.pin === sample.source.pin && state.current.source.account === sample.source.account
          const points = Array.isArray(data) ? [] : recordTrend(same ? state.points : [], data, sample.time)
          retries = 0
          publish({ current: sample, points, waiting: false })
        } catch {
          stop()
          publish({ ...state, waiting: false, retryingQuery: false, error: "Invalid monitoring data." })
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
      if (view === "Overview") updateSummary(key)
      return true
    },
    setInterval(seconds: number) {
      if (seconds === interval) return
      // Overview adopts the new period in place to preserve its rate baseline.
      // List queries take their delay when the stream starts.
      const initial = interval === 0
      interval = seconds
      if (initial || view !== "Overview") refresh()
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
    const feed = feeds.get(key) ?? createFeed(host.id, tab, key)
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

const rate = (n?: number | null) => (n == null ? "—" : metricBytes(n) + "/s")
const memorySize = (n?: number) => (n == null ? "—" : metricBytes(n * 1000))
const percent = (n?: number | null) => (n == null ? "—" : n.toFixed(1) + "%")
const bounded = (n?: number | null) => Math.max(0, Math.min(100, n ?? 0))
const stamp = (time: number) => new Date(time).toLocaleTimeString()
const duration = (n?: number) => (n != null && n > 0 && Number.isFinite(n) ? uptime(n, language) : "—")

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
          background: usageColor(n, "var(--accent)"),
        }}
      />
      <span style={{ width: Math.min(bounded(cache), 100 - n) + "%" }} />
    </div>
  )
}

function Chart({ points, series, label, mini = false }: {
  points: TrendPoint[]
  series: Trend
  label: string
  mini?: boolean
}) {
  const gradient = useId()
  const [selected, select] = useState<number>()
  const { ticks, segments } = plot(points, series)
  const end = points.length - 1,
    index = Math.min(end, selected ?? end)
  const current = points[index]
  const format = series === "cpu" || series === "memory" ? percent : rate
  const caption = current ? stamp(current.time) + " · " + format(current[series]) : "—"
  const latest = segments.at(-1)?.at(-1)
  const x = end === 0 ? 100 : (index / end) * 100
  if (!latest) return null
  return (
    <div className={mini ? "monChart monSpark" : "monChart"}>
      {!mini && (
        <div className="monAxis" aria-hidden="true">
          {ticks.map(({ y, value }) => (
            <small key={y}>{series === "cpu" || series === "memory" ? pct(value) : rate(value)}</small>
          ))}
        </div>
      )}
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
          <defs>
            <linearGradient id={gradient} x1="0" x2="0" y1="0" y2="1">
              <stop offset="0%" stopColor="currentColor" stopOpacity=".18" />
              <stop offset="100%" stopColor="currentColor" stopOpacity=".01" />
            </linearGradient>
          </defs>
          {!mini && ticks.map(({ y }) => (
            <path
              key={y}
              d={"M0 " + y + "H100"}
              stroke="var(--line)"
              vectorEffect="non-scaling-stroke"
            />
          ))}
          {segments.map((segment) => {
            const line = segment.map((p) => p.x + "," + p.y).join(" ")
            return (
              <g key={segment[0].index}>
                <polygon
                  points={segment[0].x + ",100 " + line + " " + segment[segment.length - 1].x + ",100"}
                  fill={"url(#" + gradient + ")"}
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

function LoadRings({ m }: { m: Metric }) {
  if (!m.cores) return null
  const rings = loadRings(m)
  const label = rings.map(({ value }, i) =>
    [1, 5, 15][i] + t("min") + " " + (value?.toFixed(2) ?? "—")
  ).join(" · ")
  return (
    <svg className="monRings" viewBox="0 0 68 68" role="img" aria-label={label}>
      <title>{label}</title>
      {rings.map(({ value, percent, color }, i) => (
        <g key={i} transform="rotate(-90 34 34)" fill="none" strokeWidth="5">
          <circle cx="34" cy="34" r={30 - i * 8} stroke="var(--line)" />
          {value != null && (
            <circle
              cx="34"
              cy="34"
              r={30 - i * 8}
              stroke={color}
              pathLength="100"
              strokeLinecap="round"
              strokeDasharray={Math.max(1.5, percent) + " 100"}
            />
          )}
        </g>
      ))}
    </svg>
  )
}

function Load({ m }: { m: MonitorMetrics }) {
  return (
    <Card title="System Load">
      <div className="monRow">
        <div>
          <b className="monNumber">{m.load?.toFixed(2) ?? "—"}</b>
          <div className="monLegend">
            <span>5{t("min")} {m.load5?.toFixed(2) ?? "—"}</span>
            <span>15{t("min")} {m.load15?.toFixed(2) ?? "—"}</span>
            <span>{m.cores ?? "—"} {t("Cores")}</span>
          </div>
        </div>
        <LoadRings m={m} />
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
            <span
              key={core.id}
              title={"CPU " + core.id + " · " + percent(core.usage)}
              style={{
                background: `color-mix(in srgb, ${usageColor(core.usage, "var(--accent)")} ${Math.max(8, bounded(core.usage) * .45)}%, var(--sunken))`,
              }}
            >
              {pct(core.usage)}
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
          {memorySize(m.ramUsed)} / {memorySize(m.ram)}
        </small>
      </div>
      <Bar value={m.memory} cache={m.cache} />
      <Facts
        items={[
          ["Used", memorySize(m.ramUsed)],
          ["Cache", memorySize(m.ramCache)],
          ["Free", memorySize(m.ramFree)],
        ]}
      />
      <Chart points={points} series="memory" label="Memory" />
      <Swap m={m} />
    </Card>
  )
}

function Swap({ m }: { m: Partial<MonitorMetrics> }) {
  if (m.swap == null || m.swap <= 0) return null
  return (
    <div className="monSwap">
      <div className="monRow">
        <strong>{t("Swap")}</strong>
        <small>{memorySize(m.swapUsed)} / {memorySize(m.swap)}</small>
      </div>
      <Bar value={m.swapUsed != null ? (100 * m.swapUsed) / m.swap : undefined} />
    </div>
  )
}

function Disk({ disk }: { disk: MonitorMetrics["disks"][number] }) {
  return (
    <div className="monDisk">
      <div className="monRow">
        <strong>{disk.mount}</strong>
        <small>
          {metricBytes(disk.usedKiB * 1024)} / {metricBytes(disk.sizeKiB * 1024)} ({pct(disk.usedPercent)})
        </small>
      </div>
      <Bar value={disk.usedPercent} />
    </div>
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
            ["Received", metricBytes(m.rx)],
            ["Sent", metricBytes(m.tx)],
          ]}
        />
        <small>{t("Rates include all interfaces. Totals exclude virtual interfaces and loopback.")}</small>
        {sortedInterfaces(m.interfaces).map((device) => (
          <div className="monDevice" key={device.name}>
            <code>{device.name}</code>
            <div>
              <span title={t("Received") + " · " + metricBytes(device.rx)}>
                <ArrowDown aria-label={t("Receive")} />
                {rate(device.down)}
              </span>
              <span title={t("Sent") + " · " + metricBytes(device.tx)}>
                <ArrowUp aria-label={t("Transmit")} />
                {rate(device.up)}
              </span>
            </div>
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

function SystemInfo({ host, m }: { host: Host; m?: MonitorMetrics }) {
  const { redact } = usePreferences()
  return (
    <Facts
      className="monSystem"
      items={[
        ["Hostname", redact === "none" ? m?.hostname : "••••••"],
        ["OS", m?.os],
        ["Uptime", duration(m?.uptime)],
        ["Address", displayAddress(host, redact)],
      ]}
    />
  )
}

function InspectorOverview({ m, points }: { m: Partial<MonitorMetrics>; points: TrendPoint[] }) {
  const logo = m.os && `url("/os/${osLogo(m.os)}.svg")`
  return (
    <div className="monCompact">
      {logo && (
        <div className="osBadge">
          <i style={{ maskImage: logo, WebkitMaskImage: logo }} />
          <span>{m.os}{m.uptime ? " · " + t("Uptime") + " " + duration(m.uptime) : ""}</span>
        </div>
      )}
      <section aria-label={t("Processor")}>
        <div className="monCompactRow">
          <b className="monNumber">{pct(m.cpu)}</b>
          <Facts
            items={[
              ["Kernel", pct(m.cpuSystem)],
              ["User", pct(m.cpuUser)],
              ["I/O wait", pct(m.cpuWait)],
              ["Nice", pct(m.cpuNice)],
            ]}
          />
        </div>
        <Chart points={points} series="cpu" label="Processor" mini />
        <div className="monCompactRow">
          <Facts
            items={[
              ["Cores", m.cores],
              ["Idle", pct(m.cpuIdle ?? (m.cpu == null ? undefined : bounded(100 - m.cpu)))],
              ["Uptime", duration(m.uptime)],
            ]}
          />
          <div className="monCompactLoad">
            <small>{t("Load")}</small>
            <LoadRings m={m} />
          </div>
        </div>
      </section>
      <section aria-label={t("Memory")}>
        <div className="monCompactRow">
          <Facts
            items={[
              ["Free", memorySize(m.ramFree)],
              ["Used", memorySize(m.ramUsed)],
              ["Cache", memorySize(m.ramCache)],
            ]}
          />
          <Ring title="" value={m.memory} cache={m.cache} hint={t("Memory") + " · " + pct(m.memory)} />
        </div>
        <Swap m={m} />
      </section>
      <section aria-label={t("Network")}>
        <Facts
          items={[
            ["Receive", rate(m.networkDownBytesPerSecond ?? m.down)],
            ["Transmit", rate(m.networkUpBytesPerSecond ?? m.up)],
            ["Received", metricBytes(m.rx)],
            ["Sent", metricBytes(m.tx)],
          ]}
        />
        {m.tcpRetrans != null && (
          <Facts
            items={[
              ["TCP retransmissions", percent(m.tcpRetrans)],
              ["Active opens", m.ActiveOpens],
              ["Passive opens", m.PassiveOpens],
              ["Failed attempts", m.AttemptFails],
            ]}
          />
        )}
      </section>
      {m.disks?.map((disk, i) => (
        <section key={i} aria-label={t("Disks")}>
          <Disk disk={disk} />
        </section>
      ))}
    </div>
  )
}

function Dashboard({ m, points }: { m: MonitorMetrics; points: TrendPoint[] }) {
  return (
    <div className="monColumns">
      <div className="monStack">
        <Load m={m} />
        <Processor m={m} points={points} />
        <Memory m={m} points={points} />
        {m.disks.length > 0 && (
          <Card title="Disks">
            {m.disks.map((d, i) => <Disk key={i} disk={d} />)}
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
  )
}

type Action =
  | { kind: "terminate" | "force"; pid: number; started: string }
  | { kind: ProjectOperation; id: string }
  | { kind: "compose"; operation: ProjectOperation; project: string; service?: string; ids: string[] }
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
  const kind = action.kind === "compose" ? action.operation : action.kind
  const prompt = action.kind === "compose" ? t("Apply to these containers?") : t(actionPrompts[action.kind])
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
      aria-label={prompt}
      onCancel={(e) => {
        e.preventDefault()
        cancel()
      }}
      onKeyDown={(e) => e.stopPropagation()}
    >
      <div className="sheetTitle">
        <strong>{prompt}</strong>
        <button type="button" className="icon" aria-label={t("Close")} onClick={cancel}>
          <X />
        </button>
      </div>
      <div className="sheetBody monConfirm">
        <p>
          {displayName(host, redact)} · {displayAddress(host, redact)}
        </p>
        <strong>{"pid" in action ? processLabel(name, redact !== "none") : name}</strong>
        {"pid" in action ? (
          <code>
            PID {action.pid} · {action.started}
          </code>
        ) : (
          action.kind === "compose" ? <code>{t(actionLabels[kind])} · {action.ids.length} {t("Containers")}</code>
            : <code>{action.id}</code>
        )}
        {action.kind === "force" && (
          <p className="danger">{t("The process will stop immediately. Unsaved data may be lost.")}</p>
        )}
      </div>
      <footer>
        <button className="border" onClick={cancel}>
          {t("Cancel")}
        </button>
        <button className={"primary " + (kind === "start" ? "" : "destructive")} onClick={confirm}>
          {t(actionLabels[kind])}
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
  const menu = useMenu()
  const { redact } = usePreferences()
  const keyFor = (row: ProcessRow) => row.pid + "/" + row.started
  const selected = rows.find((row) => keyFor(row) === menu.id)
  const entries: MenuAction[] = []
  if (selected) {
    const { pid, started, name } = selected
    entries.push({ label: t("Copy PID"), icon: Copy, run: () => copy(String(pid)) })
    for (const kind of ["terminate", "force"] as const) {
      entries.push({
        label: t(actionLabels[kind]) + "…",
        danger: true,
        disabled: disabled || !canSignal(selected),
        title: !started ? t("Start time unavailable. This process is read-only.") : undefined,
        run: () => ask({ kind, pid, started }, name),
      })
    }
  }
  const Direction = order.descending ? ArrowDown : ArrowUp
  function heading(key: ProcessSort, label: string) {
    return (
      <button
        aria-pressed={order.key === key}
        onClick={() =>
          setOrder({ key, descending: order.key === key ? !order.descending : key === "cpu" || key === "rss" })
        }
      >
        {t(label)} {order.key === key && <Direction />}
      </button>
    )
  }
  const sorted = order.descending ? "descending" : "ascending"
  return (
    <div className="monProcessList">
      <table>
        <thead>
          <tr>
            <th aria-sort={order.key === "name" || order.key === "pid" ? sorted : "none"}>
              <div className="monProcessTitle">{heading("name", "Process")}{heading("pid", "PID")}</div>
            </th>
            <th aria-sort={order.key === "cpu" ? sorted : "none"}>{heading("cpu", "CPU")}</th>
            <th aria-sort={order.key === "rss" ? sorted : "none"}>{heading("rss", "Memory")}</th>
          </tr>
        </thead>
        <tbody>
          {sortProcesses(rows, order.key, order.descending).map((row) => {
            const id = keyFor(row)
            const expanded = menu.id === id
            const label = processLabel(row.name, redact !== "none")
            const title = label + " · PID " + row.pid + (row.started ? " · " + row.started : "")
            return (
              <tr
                key={id}
                className={expanded ? "monSelected" : ""}
                onContextMenu={(e) => menu.show(e, id)}
              >
                <td>
                  <div className="monProcessTitle">
                    <code title={title}>{label}</code>
                    <small className={order.key === "pid" ? "monSortPid" : ""}>{row.pid}</small>
                    <button
                      className="icon"
                      aria-haspopup="menu"
                      aria-expanded={expanded}
                      aria-label={t("Actions") + " · " + title}
                      title={t("Actions")}
                      onClick={(e) => menu.show(e, id)}
                    >
                      <Ellipsis />
                    </button>
                  </div>
                </td>
                <td>{percent(row.cpu)}</td>
                <td>{metricBytes(row.rss * 1024)}</td>
              </tr>
            )
          })}
        </tbody>
      </table>
      {menu.render(entries)}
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
  const menu = useMenu()
  const [page, setPage] = useState(0)
  const [project, choose] = useState("")
  const projects = Array.from(new Set(rows.flatMap(r => r.project ? [r.project] : []))).sort()
  const [service, selectService] = useState("")
  const members = project ? rows.filter(r => r.project === project) : rows
  const services = Array.from(new Set(members.flatMap(r => r.service ? [r.service] : []))).sort()
  const filtered = service ? members.filter(r => r.service === service) : members
  const { index, pages, visible } = containerPage(filtered, page)
  // Keep only the visible page, with no extra polling or persistent names.
  const samples = useRef(new Map<string, { at: number; cpu?: string; memory?: string }[]>())
  const [history, showHistory] = useState<string>()
  useEffect(() => {
    samples.current.clear()
    showHistory(undefined)
  }, [source.host, source.account, source.pin])
  useEffect(() => {
    const now = Date.now()
    const items = new Set(visible.map(c => c.id))
    for (const id of samples.current.keys()) if (!items.has(id)) samples.current.delete(id)
    for (const c of visible) {
      if (!fullContainerId(c.id) || c.state !== "running" || (!c.cpu && !c.memory)) continue
      const points = samples.current.get(c.id) ?? []
      points.unshift({ at: now, cpu: c.cpu, memory: c.memory })
      if (points.length > 60) points.pop()
      samples.current.set(c.id, points)
    }
  }, [rows, index, project, service])
  const tracked = history ? visible.find(c => c.id === history) : undefined
  const selected = visible.find((row) => row.id === menu.id)
  const entries: MenuAction[] = []
  if (selected) {
    const { id, name } = selected
    const running = selected.state === "running"
    const locked = disabled || !fullContainerId(id)
    const actions = running ? (["restart", "stop"] as const) : (["start"] as const)
    for (const kind of actions) {
      entries.push({
        label: t(actionLabels[kind]) + "…",
        icon: kind === "stop" ? Square : kind === "restart" ? RotateCw : Play,
        danger: kind === "stop",
        disabled: locked,
        run: () => ask({ kind, id }, name),
      })
    }
    entries.push({
      label: t("Resource history"),
      icon: RotateCw,
      disabled: !fullContainerId(id),
      run: () => showHistory(id),
    })
    entries.push({
      label: t("Logs"),
      icon: FileText,
      disabled: locked,
      run: () => onContainer(host, { id, mode: "logs" }, source),
    })
    if (running) {
      entries.push({
        label: t("Shell"),
        icon: Terminal,
        disabled: locked,
        run: () => onContainer(host, { id, mode: "shell" }, source),
      })
    }
    entries.push({ label: t("Copy ID"), icon: Copy, title: id, run: () => copy(id) })
  }
  if (!rows.length) return <p className="monNotice">{t("No containers on this server.")}</p>
  return (
    <>
      {tracked && <Modal title={t("Resource history")} close={() => showHistory(undefined)}>
        <div className="sheetBody">
          <strong>{tracked.name}</strong>
          <small>{t("Up to 60 recent samples while this container is visible.")}</small>
          {!samples.current.get(tracked.id)?.length ? <p>{t("No samples yet.")}</p> :
            <table className="monHistory"><thead><tr><th>{t("Time")}</th><th>CPU</th><th>{t("Memory")}</th></tr></thead>
              <tbody>{samples.current.get(tracked.id)?.map((s, i) => <tr key={i}>
                <td>{new Date(s.at).toLocaleTimeString()}</td><td>{s.cpu || "—"}</td><td>{s.memory || "—"}</td>
              </tr>)}</tbody>
            </table>}
        </div>
      </Modal>}
      {(project || projects.length > 0) && <div className="monStatus">
        <label>Docker Compose <select value={project} onChange={e => { choose(e.target.value); selectService(""); setPage(0) }}>
          <option value="">{t("All projects")}</option>
          {project && !projects.includes(project) && <option value={project}>{project}</option>}
          {projects.map(p => <option key={p} value={p}>{p}</option>)}
        </select></label>
        {project && (service || services.length > 0) && <select aria-label={t("Compose service")} value={service}
          onChange={e => { selectService(e.target.value); setPage(0) }}>
          <option value="">{t("All services")}</option>
          {service && !services.includes(service) && <option value={service}>{service}</option>}
          {services.map(s => <option key={s}>{s}</option>)}
        </select>}
        <small>{t("Running")} · {filtered.filter(r => r.state === "running").length} / {filtered.length}</small>
        {project && (["start", "restart", "stop"] as const).map(operation => {
          const targets = projectTargets(filtered, operation)
          return <button key={operation} className="border" disabled={disabled || !targets.length}
            onClick={() => ask({ kind: "compose", project, service: service || undefined, operation,
              ids: targets.map(c => c.id) }, project + " · " + targets.map(c => (c.service ? c.service + " / " : "") + c.name).join(", "))}>
            {t(actionLabels[operation])} ({targets.length})…
          </button>
        })}
        {project && filtered.length > 100 && <small>{t("Select a service to limit each action to 100 containers.")}</small>}
      </div>}
      {pages > 1 && (
        <div className="monStatus">
          <small>{index + 1} / {pages} · {filtered.length} {t("Containers")}</small>
          <button className="border" disabled={!index} onClick={() => setPage(index - 1)}>
            {t("Previous containers")}
          </button>
          <button className="border" disabled={index + 1 >= pages} onClick={() => setPage(index + 1)}>
            {t("Next containers")}
          </button>
        </div>
      )}
      <div className="monContainers">
        {visible.map((c) => {
          const running = c.state === "running"
          const warn = c.status.includes("unhealthy") || !running
          const details = [c.name, c.image, c.id].join("\n")
          const status = c.status || c.state
          return (
            <article className="card monCard" key={c.id} onContextMenu={(e) => menu.show(e, c.id)}>
              <div className="monContainerHead">
                <strong title={details}>{c.service && c.project ? c.project + " / " + c.service + " · " : ""}{c.name}</strong>
                <small className={warn ? "danger" : ""} title={status}>{status}</small>
                <button
                  className="icon"
                  title={t("Actions") + "\n" + details}
                  aria-label={t("Actions") + " · " + c.name}
                  aria-haspopup="menu"
                  aria-expanded={menu.id === c.id}
                  onClick={(e) => menu.show(e, c.id)}
                >
                  <Ellipsis />
                </button>
              </div>
              <div className="monContainerStats">
                <Ring value={containerCpu(c)} title="" hint={t("CPU") + " · " + (c.cpu || "—")} />
                <Facts
                  items={[
                    ["Mem", running && c.memory ? <span title={c.memory}>{c.memory.split("/")[0].trim()}</span> : "—"],
                    ["Block R/W", running ? c.block : "—"],
                    ["Net ↓/↑", running ? c.network : "—"],
                  ]}
                />
              </div>
              {!fullContainerId(c.id) && <small>{t("Short ID only. Container controls are disabled.")}</small>}
            </article>
          )
        })}
      </div>
      {menu.render(entries)}
    </>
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
    if (disabled) show(undefined)
  }, [disabled])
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
    if (!pending || busy || disabled) return
    show(undefined)
    setBusy(true)
    setNotice(undefined)
    try {
      await call("monitor_action", { action: pending.action, source: pending.source, confirmed: true })
      setNotice({ error: false, value: "Action completed." })
      refresh()
    } catch (e) {
      if (pending.action.kind === "compose") refresh()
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
      {pending && !disabled && (
        <ConfirmAction pending={pending} host={host} cancel={() => show(undefined)} confirm={confirm} />
      )}
    </>
  )
}

function Panel(props: PanelProps) {
  const { host, tab, background, dedicated } = props
  const { current, points, waiting, retryingQuery, error, refresh } = useFeed(host, tab, props.dedicated === true)
  const ready = useRef<Reading | undefined>(undefined)
  useEffect(() => {
    if (dedicated && current && !waiting && !error && ready.current !== current) {
      ready.current = current
      props.onReady?.(current.banner)
    }
  }, [dedicated, props.onReady, current, waiting, error])
  const { redact } = usePreferences()
  const overview = tab === "Overview"
  const live = !error && !waiting ? current : undefined
  const reading = overview && live && !Array.isArray(live.reading) ? live.reading : undefined
  const inspector = reading ?? (waiting && !current && background?.time && !background.error ? background : undefined)
  const samples = overview && !dedicated ? inspectorTrend(background?.history, points) : points
  let status = t("Offline")
  if (live) status = t("Updated") + " " + stamp(live.time)
  else if (retryingQuery) status = t("Retrying query…")
  else if (waiting && tab === "Containers") status = t("Loading containers…")
  else if (waiting && tab === "Processes") status = t("Loading processes…")
  else if (waiting) status = t("Connecting…")
  return (
    <div className="monitorPanel">
      {overview && dedicated && <SystemInfo host={host} m={reading} />}
      <div className={!current && tab === "Containers" && waiting ? "monStatus monLoading" : "monStatus"}>
        <small>{status}</small>
        {overview && dedicated && <HistoryPanel host={host} />}
        {reading && (
          <small>
            {t("Recent samples")} · {samples.length}/{historyLength}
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
          {t(operationError(error, redact !== "none"))}
        </p>
      )}
      {tab === "Containers" && live?.warning && (
        <p className="monNotice" role="status">
          <TriangleAlert />
          {t(live.warning)}
        </p>
      )}
      {overview && dedicated && reading && <Dashboard m={reading} points={points} />}
      {overview && !dedicated && inspector && (
        <InspectorOverview m={inspector} points={samples} />
      )}
      {!overview && current && (
        <Operations
          key={JSON.stringify([current.source.pin, current.source.account])}
          {...props}
          current={current}
          disabled={waiting || !!error}
          refresh={refresh}
        />
      )}
    </div>
  )
}

export function MonitorPanel(props: PanelProps) {
  return <Panel key={connectionKey(props.host) + props.tab} {...props} />
}

export function Monitor(props: MonitorProps & { initialTab?: Tab; onTab?: (tab: Tab) => void; onReady?: (banner?: string) => void }) {
  const { redact, interval } = usePreferences()
  const [tab, select] = useState<Tab>(props.initialTab ?? "Overview")
  return (
    <div className="page monitorPage">
      <div className="monHeader">
        <h1>{displayName(props.host, redact)}</h1>
        <SlidingSegments aria-label={t("Monitor")}>
          {tabs.map((name) => (
            <button
              key={name}
              aria-pressed={tab === name}
              className={tab === name ? "active" : ""}
              onClick={() => { select(name); props.onTab?.(name) }}
            >
              {t(name)}
            </button>
          ))}
        </SlidingSegments>
        <label>
          {t("Refresh")}
          <select
            value={interval}
            onChange={(e) => setPreference("interval", Number(e.target.value))}
            aria-label={t("Refresh interval")}
            title={t("Refresh interval for servers and monitors")}
          >
            {[...new Set([3, 5, 10, 15, 30, 60, interval])].map((s) => (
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
      {props.active !== false && tab !== "Overview" && <MonitorPanel {...props} tab={tab} />}
    </div>
  )
}
