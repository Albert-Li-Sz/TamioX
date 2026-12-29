import { test } from "node:test"
import assert from "node:assert/strict"
import {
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
} from "../src/monitorModel.ts"

test("inspector immediately shows the watch history, then counts a shared sample once", () => {
  let watch = []
  for (let i = 0; i < 60; i++) watch = recordTrend(watch, { cpu: i, up: i + 1, down: i + 2 }, i * 3000)
  assert.equal(inspectorTrend(watch, []), watch)
  assert.equal(watch[0].up, 1)
  assert.equal(watch[0].down, 2)
  const overlap = recordTrend([], { cpu: 81 }, 59 * 3000 + 90)
  const shared = inspectorTrend(watch, overlap)
  assert.equal(shared.length, 60)
  assert.equal(shared[0].cpu, 0)
  assert.equal(shared.at(-1).cpu, 81)
  const next = recordTrend(overlap, { cpu: 91 }, 60 * 3000 + 90)
  const advanced = inspectorTrend(watch, next)
  assert.equal(advanced[0].cpu, 1)
  assert.equal(advanced.at(-1).cpu, 91)
  assert.equal(inspectorTrend(undefined, next), next)
  assert.equal(watch.at(-1).cpu, 59)
})

test("dedicated monitor cards report the root or busiest mount and only expose summary data", () => {
  const data = {
    cpu: 10, memory: 80, ram: 900, ramUsed: 720, networkDownBytesPerSecond: 0, networkUpBytesPerSecond: 25,
    hostname: "example", coreUsage: [{ id: 1, usage: 10 }], gpus: [], interfaces: [],
    disks: [
      { mount: "/data", sizeKiB: 5000, usedKiB: 5000, usedPercent: 100 },
      { mount: "/backup", sizeKiB: 10000, usedKiB: 8000, usedPercent: 80 },
    ],
  }
  const history = recordTrend([], data, 200)
  const card = monitorSummary(data, 200, history)
  assert.equal(card.disk, 100)
  assert.equal(card.capacity, 5000)
  assert.equal(card.diskUsed, 5000)
  assert.equal(card.ramUsed, 720)
  assert.equal(card.up, 25)
  assert.equal(card.down, 0)
  assert.equal(card.history, history)
  for (const key of ["hostname", "disks", "gpus", "interfaces", "coreUsage"]) assert.ok(!(key in card))
  data.disks.push({ mount: "/", sizeKiB: 1000, usedKiB: 0, usedPercent: 0 })
  assert.equal(monitorSummary(data, 300, history).disk, 0)
  assert.equal(monitorSummary({ ...data, disks: [] }, 400, history).disk, undefined)
})

test("sampling failures retry quickly while connection failures back off from five seconds", () => {
  const attempts = [1, 2, 3, 6, 7, 8]
  assert.deepEqual(attempts.map((i) => retryDelay("sample-error", i)), [1000, 5000, 10000, 25000, 30000, 30000])
  assert.deepEqual(attempts.map((i) => retryDelay("network-error", i)), [5000, 10000, 15000, 30000, 30000, 30000])
})

test("monitor rates and sizes use decimal units and integer precision at three digits", () => {
  assert.equal(metricBytes(999), "999 B")
  assert.equal(metricBytes(1000), "1.0 KB")
  assert.equal(metricBytes(99500), "99.5 KB")
  assert.equal(metricBytes(100500), "101 KB")
  assert.equal(metricBytes(1_000_000), "1.0 MB")
  assert.equal(metricBytes(1e15), "1.0 PB")
  assert.equal(metricBytes(-1), "0 B")
  assert.equal(metricBytes(), "—")
  assert.equal(metricBytes(Infinity), "—")
})

test("each load ring independently warns at 75 and 90 percent of core count", () => {
  const rings = loadRings({ cores: 8, load: 5.99, load5: 6, load15: 7.2 })
  assert.deepEqual(rings.map((r) => r.color), ["var(--good)", "var(--warning)", "var(--danger)"])
  assert.equal(loadRings({ cores: 8, load: 13 })[0].percent, 100)
  assert.equal(loadRings({ cores: 1 })[0].value, undefined)
  assert.equal(usageColor(10, "var(--accent)"), "var(--accent)")
  assert.equal(usageColor(90, "var(--accent)"), "var(--danger)")
})

test("network rates follow interface names without changing source order", () => {
  const devices = [{ name: "lo" }, { name: "eth1" }, { name: "eth0" }]
  assert.deepEqual(sortedInterfaces(devices).map((d) => d.name), ["eth0", "eth1", "lo"])
  assert.equal(devices[0].name, "lo")
})

test("charts align four grid labels with finite data even if some rates are unavailable", () => {
  const rates = plot([{ up: 3000 }, { up: Infinity }, { up: NaN }, { up: 1500 }], "up")
  assert.equal(rates.max, 3000)
  assert.equal(rates.segments.length, 2)
  assert.equal(rates.segments[1][0].y, 50)
  assert.deepEqual(rates.ticks.map((t) => t.value), [3000, 2000, 1000, 0])
  assert.deepEqual(rates.ticks.map((t) => t.y), [0, 100 / 3, 200 / 3, 100])
  assert.deepEqual(plot([], "cpu").ticks.map((t) => Math.round(t.value)), [100, 67, 33, 0])
})

test("monitor retains only 60 small samples and preserves server rates", () => {
  let history = []
  for (let n = 0; n < 80; n++) {
    const previous = history
    history = recordTrend(history, { cpu: n, networkDownBytesPerSecond: n * 5, disks: ["sample"] }, n * 1000)
    assert.notEqual(history, previous)
  }
  assert.equal(history.length, 60)
  assert.equal(history[0].time, 20000)
  assert.equal(history[59].down, 395)
  assert.equal(history[59].up, undefined)
  assert.equal(history[0].disks, undefined)
})

test("charts split around samples missing a metric and clamp percentages", () => {
  const series = plot([{ cpu: 110 }, {}, { cpu: 0 }, { cpu: 50 }], "cpu")
  assert.equal(series.max, 100)
  assert.equal(series.segments.length, 2)
  assert.deepEqual(series.segments[0][0], { x: 0, y: 0, index: 0 })
  assert.equal(series.segments[1][0].y, 100)
  assert.deepEqual(series.segments[1][1], { x: 100, y: 50, index: 3 })
  assert.deepEqual(plot([{ up: 1024 }], "up").segments[0][0], { x: 100, y: 0, index: 0 })
  assert.equal(plot([{ down: 0 }], "down").max, 1)
})

test("process sort handles numeric names, units, ties and reversing", () => {
  const rows = [
    { pid: 15, name: "Worker 10", cpu: 50, rss: 10 },
    { pid: 4, name: "Worker 2", cpu: 8, rss: 100 },
    { pid: 7, name: "Worker 8", cpu: 50, rss: 20 },
  ]
  const pids = (key, desc) => sortProcesses(rows, key, desc).map((p) => p.pid)
  assert.deepEqual(pids("name", false), [4, 7, 15])
  assert.deepEqual(pids("rss", true), [4, 7, 15])
  assert.deepEqual(pids("cpu", true), [7, 15, 4])
  assert.deepEqual(pids("cpu", false), [4, 7, 15])
  assert.deepEqual(pids("pid", true), [15, 7, 4])
  assert.deepEqual(
    rows.map((p) => p.pid),
    [15, 4, 7],
  )
})
