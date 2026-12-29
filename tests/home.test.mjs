import assert from "node:assert/strict"
import { test } from "node:test"
import {
  cardError,
  cardState,
  cardWindow,
  hasReading,
  loginMissing,
  offlineReading,
  opensCard,
  reflowTop,
  usageHint,
} from "../src/homeModel.ts"
import { empty, endpoint, metric, newHost } from "../src/model.ts"
import { currentMetrics, metricTargets } from "../src/metricWatches.ts"

test("selection modifiers prevent a card double-click from starting a terminal", () => {
  assert.equal(opensCard({}), true)
  for (const key of ["shiftKey", "metaKey", "ctrlKey"]) {
    assert.equal(opensCard({ [key]: true }), false)
  }
  assert.equal(opensCard({ ctrlKey: true, shiftKey: true }), false)
})

test("a dangling identity and an empty automatic login offer the editor", () => {
  const identities = [{ id: "manual", automatic: false }]
  assert.ok(loginMissing({ auth: "identity", identity: "gone" }, identities))
  assert.ok(loginMissing({ auth: "auto" }, identities))
  assert.ok(loginMissing({ auth: "pending" }, identities))
  assert.ok(!loginMissing({ auth: "auto" }, [{ id: "auto", automatic: true }]))
  assert.ok(!loginMissing({ auth: "identity", identity: "manual" }, identities))
  for (const auth of ["agent", "key", "password", "none"]) assert.ok(!loginMissing({ auth }, []))
})

test("a disconnected watch keeps the previous reading only while the trusted target matches", () => {
  const host = { ...newHost(), address: "test.invalid" }
  const catalog = { ...empty, hosts: [host], known: { [endpoint(host)]: "first" } }
  const targets = metricTargets(catalog, true, 3, endpoint)
  const reading = { os: "Test OS", cpu: 65, time: 123, history: [{ time: 123, cpu: 65 }] }
  const offline = offlineReading(reading, "Session closed")
  assert.deepEqual(offline, { ...reading, error: "Session closed" })
  assert.deepEqual(offlineReading(undefined, "No data"), { error: "No data" })
  assert.equal(reading.error, undefined)
  const samples = new Map([[host.id, { reading: offline, signature: targets.get(host.id).signature }]])
  assert.equal(currentMetrics(targets, samples)[host.id].cpu, 65)
  const replaced = { ...catalog, known: { [endpoint(host)]: "second" } }
  assert.equal(currentMetrics(metricTargets(replaced, true, 3, endpoint), samples)[host.id], undefined)
})

test("sensitive mode permits known diagnostics and never returns an arbitrary address", () => {
  const text = "SSH connection timed out."
  assert.equal(cardError(text, "sensitive"), text)
  assert.equal(cardError(text + " test.invalid", "sensitive"), "")
  assert.equal(cardError(text, "all"), "")
  assert.equal(cardError("details", "none"), "details")
})

test("cached gauges do not imply a live connection during an outage or retry", () => {
  const sample = { cpu: 0 }
  assert.equal(hasReading(sample), true)
  assert.equal(cardState(true, sample), "good")
  assert.equal(cardState(true, { ...sample, error: "Session closed" }), "bad")
  assert.equal(cardState(true, { ...sample, error: "Connecting…" }), "pending")
  assert.equal(cardState(false, sample), "")
  assert.equal(cardState(true), "pending")
})

test("capacity tooltips report measured values instead of multiplying rounded percentages", () => {
  const sample = metric("disk=1\ncapacity=1000000000\ndiskUsed=4\nram=8192\nramUsed=0\nmemory=0")
  assert.equal(usageHint(sample.capacity, sample.diskUsed, 1024, String), "4096 / 1024000000000")
  assert.equal(usageHint(sample.ram, sample.ramUsed, 1000, String), "0 / 8192000")
  assert.equal(usageHint(1000000000, undefined, 1024, String), undefined)
})

test("the virtual grid keeps total height, complete rows and keyboard neighbors at every scroll position", () => {
  const count = 2003
  for (const width of [220, 240, 491, 492, 743, 744, 1248, 1800]) {
    const columns = Math.max(1, Math.floor((width + 12) / 252))
    const height = Math.ceil(count / columns) * 126 - 12
    for (const top of [0, 50, 126, 8101, height / 2, height - 603, height + 10]) {
      const { start, end, before, after } = cardWindow(count, width, 603, top)
      const rendered = Math.ceil((end - start) / columns) * 126 - 12
      assert.equal(start % columns, 0)
      assert.equal(before + rendered + after, height)
      assert.ok(end <= count && start < end)
      assert.ok(end - start <= 12 * columns)
      assert.ok(start === 0 || before <= top - 126)
      assert.ok(end === count || before + rendered > top + 603 + 126)
    }
  }
  assert.deepEqual(cardWindow(0, 0, 0, 0), { start: 0, end: 0, before: 0, after: 0 })
})

test("opening the inspector deep in the grid keeps the selected card in view", () => {
  const top = 18000
  const selected = 574
  const next = reflowTop(top, 720, 4, 2, selected)
  assert.equal(Math.floor(selected / 2) * 126 - next, Math.floor(selected / 4) * 126 - top)
  assert.equal(reflowTop(next, 720, 2, 4, selected), top)
  assert.equal(reflowTop(top, 720, 4, 2, 0), reflowTop(top, 720, 4, 2))
})
