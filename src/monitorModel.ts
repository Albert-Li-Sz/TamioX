import type { Metric } from "./model"

export interface MonitorMetrics extends Metric {
  hostname?: string
  load5?: number
  load15?: number
  cpuUser?: number
  cpuSystem?: number
  cpuNice?: number
  cpuIdle?: number
  cpuWait?: number
  cpuSteal?: number
  cpuIrq?: number
  cpuSoftIrq?: number
  coreUsage: { id: number; usage: number }[]
  ramUsed?: number
  ramFree?: number
  ramCache?: number
  swap?: number
  swapUsed?: number
  networkUpBytesPerSecond?: number
  networkDownBytesPerSecond?: number
  tcpRetrans?: number
  OutSegs?: number
  RetransSegs?: number
  ActiveOpens?: number
  PassiveOpens?: number
  AttemptFails?: number
  interfaces: { name: string; rx: number; tx: number; up: number | null; down: number | null }[]
  disks: { mount: string; usedPercent: number; usedKiB: number; sizeKiB: number }[]
  gpus: {
    name: string
    utilization: number | null
    memoryUsed: number | null
    memoryTotal: number | null
    temperature: number | null
    fan: number | null
  }[]
}

export interface ProcessRow {
  pid: number
  cpu: number
  rss: number
  name: string
  started: string
}

export interface ContainerRow {
  project?: string
  service?: string
  id: string
  name: string
  image: string
  state: string
  status: string
  cpu?: string
  memory?: string
  network?: string
  block?: string
}

export type ProcessSort = "cpu" | "rss" | "name" | "pid"

export function sortProcesses(processes: ProcessRow[], key: ProcessSort, descending: boolean) {
  return [...processes].sort((a, b) => {
    const order =
      key === "name" ? a.name.localeCompare(b.name, undefined, { numeric: true }) : a[key] - b[key]
    return (descending ? -order : order) || a.pid - b.pid
  })
}

export const historyLength = 60
export type Trend = "cpu" | "memory" | "up" | "down"
export type TrendPoint = { time: number } & Partial<Record<Trend, number>>

// A monitor and a Home card use the same decimal scale for rates and sizes.
export function metricBytes(value?: number | null) {
  if (value == null || !Number.isFinite(value)) return "—"
  const units = ["B", "KB", "MB", "GB", "TB", "PB"]
  let n = Math.max(0, value)
  let unit = 0
  while (n >= 1000 && unit < units.length - 1) {
    n /= 1000
    unit++
  }
  return (unit === 0 || n >= 100 ? Math.round(n) : n.toFixed(1)) + " " + units[unit]
}

export function usageColor(percent: number, base = "var(--good)") {
  return percent >= 90 ? "var(--danger)" : percent >= 75 ? "var(--warning)" : base
}

export function loadRings(m: Metric) {
  const cores = Math.max(m.cores ?? 1, 1)
  return [m.load, m.load5, m.load15].map((value) => {
    const percent = Math.max(0, Math.min(100, ((value ?? 0) / cores) * 100))
    return { value, percent, color: usageColor(percent) }
  })
}

export function sortedInterfaces(devices: MonitorMetrics["interfaces"]) {
  return [...devices].sort((a, b) => a.name.localeCompare(b.name))
}

export type RetryKind = "sample-error" | "network-error"
export function retryDelay(kind: RetryKind, attempt: number) {
  if (kind === "sample-error" && attempt === 1) return 1000
  return Math.min(30000, 5000 * (kind === "sample-error" ? attempt - 1 : attempt))
}

// A card only needs the summary. Avoid copying a large GPU, core or mount
// list into Home and keep the source login and host name out of its data.
export function monitorSummary(m: MonitorMetrics, time: number, history: TrendPoint[]): Metric {
  const disk =
    m.disks.find((d) => d.mount === "/") ??
    m.disks.reduce((largest, d) => (d.usedPercent >= largest.usedPercent ? d : largest), m.disks[0])
  return {
    time,
    history,
    os: m.os,
    cpu: m.cpu,
    cores: m.cores,
    uptime: m.uptime,
    load: m.load,
    load5: m.load5,
    load15: m.load15,
    ram: m.ram,
    ramUsed: m.ramUsed,
    memory: m.memory,
    cache: m.cache,
    disk: m.disk ?? disk?.usedPercent,
    capacity: m.capacity ?? disk?.sizeKiB,
    diskUsed: m.diskUsed ?? disk?.usedKiB,
    rx: m.rx,
    tx: m.tx,
    up: m.networkUpBytesPerSecond,
    down: m.networkDownBytesPerSecond,
  }
}

// Keep numeric readings only. A server may have hundreds of mounts or cores.
export function recordTrend(points: TrendPoint[], m: Partial<MonitorMetrics>, time = Date.now()): TrendPoint[] {
  return [
    ...points.slice(1 - historyLength),
    {
      time,
      cpu: m.cpu,
      memory: m.memory,
      up: m.networkUpBytesPerSecond ?? m.up,
      down: m.networkDownBytesPerSecond ?? m.down,
    },
  ]
}

// The watch and detail stream can observe the same sample a few milliseconds
// apart. Use a fixed tolerance below the shortest interval so changing the
// interval never removes older samples from the chart.
export function inspectorTrend(background: TrendPoint[] | undefined, detail: TrendPoint[]) {
  if (!background?.length) return detail
  if (!detail.length) return background
  const before = detail[0].time - 1000
  return [...background.filter((point) => point.time < before), ...detail].slice(-historyLength)
}

export function plot(points: TrendPoint[], key: Trend) {
  const values = points.map((p) => p[key])
  const max = key === "cpu" || key === "memory"
    ? 100
    : Math.max(1, ...values.map((v) => (v != null && Number.isFinite(v) ? v : 0)))
  const segments: { x: number; y: number; index: number }[][] = []
  let gap = true
  for (const [index, value] of values.entries()) {
    if (value == null || !Number.isFinite(value)) {
      gap = true
      continue
    }
    if (gap) segments.push([])
    gap = false
    segments[segments.length - 1].push({
      x: points.length === 1 ? 100 : (index * 100) / (points.length - 1),
      y: 100 - Math.max(0, Math.min(value / max, 1)) * 100,
      index,
    })
  }
  const ticks = [3, 2, 1, 0].map((n) => ({ y: ((3 - n) * 100) / 3, value: (max * n) / 3 }))
  return { max, segments, ticks }
}
