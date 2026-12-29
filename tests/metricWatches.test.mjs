import { test } from "node:test"
import assert from "node:assert/strict"
import { empty, endpoint, metric, newHost } from "../src/model.ts"
import { currentMetrics, metricTargets, syncMetricWatches } from "../src/metricWatches.ts"
import { trayEntries, trayReading } from "../src/trayModel.ts"

const pin = { ...newHost(), id: "pin", address: "pin.test", pinned: true }
const card = { ...newHost(), id: "card", address: "card.test", pinned: false }
const catalog = {
  ...empty,
  hosts: [pin, card],
  known: { [endpoint(pin)]: "key-one", [endpoint(card)]: "key-two" },
}

function harness() {
  const watches = new Map()
  const connections = []
  const touches = []
  const samples = []
  const errors = []
  const handlers = {
    open(id, emit) {
      const connection = { id, emit, stopped: false }
      connections.push(connection)
      return () => {
        connection.stopped = true
      }
    },
    status: (id, value) => samples.push([id, value]),
    ended: (id, message) => errors.push([id, message]),
    touch: (host, banner) => touches.push([host.id, banner]),
  }
  function sync(next, overview = false, interval = 5) {
    return syncMetricWatches(watches, metricTargets(next, overview, interval, endpoint), handlers)
  }
  return { sync, connections, touches, samples, errors }
}

test("a changed endpoint, fingerprint or login cannot show a previous server's sample", () => {
  const targets = (next) => metricTargets(next, false, 5, endpoint)
  const { signature } = targets(catalog).get(pin.id)
  const reading = { cpu: 50, time: 10 }
  const previous = new Map([[pin.id, { signature, reading }]])
  const visible = (next) => currentMetrics(targets(next), previous)[pin.id]
  assert.equal(visible({ ...catalog, hosts: [{ ...pin, name: "renamed", lastUsed: 15 }] }), reading)
  assert.equal(visible({ ...catalog, hosts: [{ ...pin, username: "guest" }] }), undefined)
  assert.equal(visible({ ...catalog, hosts: [{ ...pin, address: card.address }] }), undefined)
  assert.equal(visible({ ...catalog, known: { [endpoint(pin)]: "new-key" } }), undefined)
  assert.equal(visible({ ...catalog, known: {} }), undefined)
  assert.equal(visible({ ...catalog, hosts: [{ ...pin, pinned: false }] }), undefined)
})

test("pinned streams survive disabled overview, hidden windows and last-used catalog updates", () => {
  const { sync, connections, touches, samples } = harness()
  sync(catalog)
  assert.deepEqual(
    connections.map((c) => c.id),
    [pin.id],
  )
  const [first] = connections
  first.emit({ type: "banner", value: "SSH example" })
  first.emit({ type: "status", value: "cpu=5" })
  const saved = { ...catalog, hosts: [{ ...pin, lastUsed: 123, banner: "SSH example" }, card] }
  sync(saved, true)
  assert.deepEqual(
    connections.map((c) => c.id),
    [pin.id, card.id],
  )
  connections[1].emit({ type: "banner", value: "SSH example" })
  connections[1].emit({ type: "status", value: "cpu=25" })
  assert.deepEqual(sync(saved), [card.id])
  assert.equal(connections[1].stopped, true)
  assert.equal(first.stopped, false)
  first.emit({ type: "status", value: "cpu=50" })
  assert.deepEqual(touches, [[pin.id, "SSH example"]])
  assert.deepEqual(samples, [
    [pin.id, "cpu=5"],
    [card.id, "cpu=25"],
    [pin.id, "cpu=50"],
  ])
  assert.deepEqual(sync({ ...saved, hosts: [{ ...pin, pinned: false }] }), [pin.id])
  assert.equal(first.stopped, true)
  first.emit({ type: "status", value: "cpu=80" })
  assert.equal(samples.length, 3)
})

test("pinning and unpinning a running card reuses SSH and only records successful pinned use", () => {
  const { sync, connections, touches } = harness()
  const unpinned = { ...catalog, hosts: [{ ...pin, pinned: false }] }
  sync(unpinned, true)
  const [first] = connections
  first.emit({ type: "banner", value: "SSH server" })
  const sample = () => first.emit({ type: "status", value: "cpu=50" })
  sample()
  assert.deepEqual(touches, [])
  sync({ ...catalog, hosts: [pin] }, true)
  sample()
  sample()
  sync(unpinned, true)
  sample()
  assert.deepEqual(touches, [[pin.id, "SSH server"]])
  assert.equal(connections.length, 1)
  assert.deepEqual(sync(unpinned), [pin.id])
})

test("only known hosts with usable login settings can start a pinned stream", () => {
  const { sync, connections } = harness()
  const hosts = [
    { ...pin, id: "pending", auth: "pending" },
    { ...pin, id: "identity", auth: "identity", identity: "missing" },
    { ...pin, id: "automatic", auth: "auto" },
    { ...pin, id: "unverified", address: "new.test" },
  ]
  const incomplete = { ...catalog, hosts }
  sync(incomplete)
  sync(incomplete, true)
  assert.equal(connections.length, 0)
  const passthrough = (s) => s
  const entries = trayEntries(incomplete, [], "none", "en", passthrough, () => "")
  for (const entry of entries.servers) {
    const known = entry.id !== "unverified"
    const result = trayReading(entry, { time: 1, cpu: 50 }, known, passthrough)
    assert.equal(result.status, known ? "Set up login" : "Verify host key")
    assert.equal(result.gauges[0], undefined)
  }
  sync({ ...incomplete, identities: [{ id: "missing", auth: "agent", automatic: true }] })
  assert.deepEqual(
    connections.map((c) => c.id),
    ["identity", "automatic"],
  )
  assert.deepEqual(sync(incomplete), ["identity", "automatic"])
  assert.ok(connections.every((c) => c.stopped))
})

test("late events cannot touch a changed host and forgetting trust clears queued retries", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const { sync, connections, touches, samples, errors } = harness()
  sync(catalog)
  const changed = { ...catalog, known: { [endpoint(pin)]: "new-key" } }
  assert.deepEqual(sync(changed), [pin.id])
  assert.equal(connections.length, 2)
  const [old, active] = connections
  assert.ok(old.stopped)
  old.emit({ type: "banner", value: "old" })
  old.emit({ type: "status", value: "old" })
  active.emit({ type: "end", value: "failed" })
  active.emit({ type: "end", value: "duplicate" })
  active.emit({ type: "status", value: "late" })
  assert.deepEqual(samples, [])
  assert.deepEqual(touches, [])
  assert.deepEqual(errors, [[pin.id, "failed"]])
  assert.deepEqual(sync({ ...changed, known: {} }), [pin.id])
  t.mock.timers.tick(60000)
  assert.equal(connections.length, 2)
})

test("a reconnect records the new connection once and cannot run duplicate retry timers", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const { sync, connections, touches } = harness()
  sync(catalog)
  const [first] = connections
  first.emit({ type: "status", value: "cpu=1" })
  first.emit({ type: "status", value: "cpu=2" })
  first.emit({ type: "end", value: "ended" })
  first.emit({ type: "end", value: "again" })
  sync({ ...catalog, generation: 10 })
  t.mock.timers.tick(4999)
  assert.equal(connections.length, 1)
  t.mock.timers.tick(1)
  assert.equal(connections.length, 2)
  connections[1].emit({ type: "banner", value: "new" })
  connections[1].emit({ type: "status", value: "cpu=3" })
  assert.deepEqual(touches, [
    [pin.id, undefined],
    [pin.id, "new"],
  ])
  sync(empty)
  assert.ok(connections[1].stopped)
})

test("watch retries empty samples in one second and backs off connection failures", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const { sync, connections, samples } = harness()
  sync(catalog)
  const verifyDelay = (seconds, empty = false) => {
    const count = connections.length
    const active = connections.at(-1)
    if (empty) {
      active.emit({ type: "banner", value: "SSH example" })
      active.emit({ type: "status", value: "sample-error" })
    }
    active.emit({ type: "end", value: "failed" })
    t.mock.timers.tick(seconds * 1000 - 1)
    assert.equal(connections.length, count)
    t.mock.timers.tick(1)
    assert.equal(connections.length, count + 1)
  }
  for (const seconds of [1, 5, 10, 15, 20, 25, 30, 30]) verifyDelay(seconds, true)
  for (const seconds of [5, 10, 15, 20, 25, 30, 30]) verifyDelay(seconds)
  connections.at(-1).emit({ type: "status", value: "cpu=20" })
  verifyDelay(5)
  verifyDelay(1, true)
  assert.deepEqual(samples, [[pin.id, "cpu=20"]])
  sync(empty)
})

test("changing the refresh interval keeps the watch and its latest sample", () => {
  const { sync, connections } = harness()
  sync(catalog, true, 3)
  assert.deepEqual(sync(catalog, true, 7), [])
  assert.equal(connections.length, 2)
  assert.ok(connections.every((c) => !c.stopped))
  const targets = (seconds) => metricTargets(catalog, true, seconds, endpoint)
  const reading = { cpu: 10 }
  const samples = new Map([[pin.id, { reading, signature: targets(3).get(pin.id).signature }]])
  assert.equal(currentMetrics(targets(7), samples)[pin.id], reading)
  sync(empty)
})

test("automatic monitoring follows the native set of locally approved identities", () => {
  const { sync, connections } = harness()
  const automatic = {
    ...catalog,
    hosts: [{ ...pin, auth: "auto" }],
    identities: [{ id: "login", username: "root", auth: "agent", automatic: true }],
  }
  sync({ ...automatic, automaticIdentities: [] })
  assert.equal(connections.length, 0)
  sync({ ...automatic, automaticIdentities: ["login"] })
  assert.equal(connections.length, 1)
  sync({ ...automatic, automaticIdentities: [] })
  assert.ok(connections[0].stopped)
})

test("server measurements preserve exact capacity and per-interface rates", () => {
  const first = metric("rx=10\ntx=20", undefined, 1000)
  const next = metric(
    "disk=1\ncapacity=1000000\ndiskUsed=17\nram=2048\nramUsed=117\nrx=15\ntx=30\ndown=300\nup=400",
    first,
    2000,
  )
  assert.equal(next.ramUsed, 117)
  assert.equal(next.diskUsed, 17)
  assert.equal(next.down, 300)
  assert.equal(next.up, 400)
})
