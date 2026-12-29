import { test } from "node:test"
import assert from "node:assert/strict"
import { plot, recordTrend, sortProcesses } from "../src/monitorModel.ts"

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
