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

// Keep numeric readings only. A server may have hundreds of mounts or cores.
export function recordTrend(points: TrendPoint[], m: MonitorMetrics, time = Date.now()): TrendPoint[] {
  return [
    ...points.slice(1 - historyLength),
    {
      time,
      cpu: m.cpu,
      memory: m.memory,
      up: m.networkUpBytesPerSecond,
      down: m.networkDownBytesPerSecond,
    },
  ]
}

export function plot(points: TrendPoint[], key: Trend) {
  const values = points.map((p) => p[key])
  const max = key === "cpu" || key === "memory" ? 100 : Math.max(1, ...values.map((v) => v ?? 0))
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
  return { max, segments }
}
