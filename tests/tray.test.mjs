import test from "node:test"
import assert from "node:assert/strict"
import { newHost, empty, countryFlag, metric } from "../src/model.ts"
import { trayEntries, trayRate, trayReading } from "../src/trayModel.ts"

const t = (s) => s
const host = {
  ...newHost(),
  name: "US Web-10",
  address: "2001:db8::5",
  username: "admin-user",
  comment: "private description",
  pinned: true,
}
const server = { id: host.id, eligible: true }
const catalog = {
  ...empty,
  hosts: [host, { ...host, id: "web2", name: "US Web-2", pinned: false, auth: "pending" }],
}
const shells = [
  { id: "t1", name: host.name, host: host.id, initial: "private command" },
  { id: "t2", name: host.name, host: host.id },
  { id: "local", name: "Local Terminal" },
]

test("the tray reuses the monitor's 1, 5 and 15 minute load sample", () => {
  const sample = metric("load=1.4\nload5=0.12\nload15=0.6\ncpu=12", undefined, 50)
  assert.equal(trayReading(server, sample, true, t).detail, "Load 1.40 · 0.12 · 0.60")
})

test("switching languages updates existing local terminal labels", () => {
  const zh = (s) => (s === "Local Terminal" ? "本地终端" : s)
  const entries = trayEntries(catalog, shells, "none", "zh", zh, countryFlag)
  assert.equal(entries.sessions.at(-1).name, "本地终端")
})

test("tray lists hosts in natural order and targets duplicate terminal titles by ID", () => {
  const entries = trayEntries(catalog, shells, "none", "en", t, countryFlag)
  assert.deepEqual(
    entries.servers.map((s) => s.name),
    ["🇺🇸 US Web-2", "🇺🇸 US Web-10"],
  )
  assert.deepEqual(
    entries.servers.map((s) => s.eligible),
    [false, true],
  )
  assert.deepEqual(
    entries.servers.map((s) => s.address),
    ["", "[2001:db8::5]:22"],
  )
  assert.deepEqual(entries.sessions, [
    { id: "t1", name: host.name },
    { id: "t2", name: host.name + " (2)" },
    { id: "local", name: "Local Terminal" },
  ])
  assert.doesNotMatch(JSON.stringify(entries), /admin-user|private description|private command/)
})

test("redaction also covers host-derived labels, addresses, flags and dynamic shell names", () => {
  const sensitive = trayEntries(
    { ...empty, hosts: [{ ...host, name: "IPv6 " + host.address.toUpperCase() }] },
    [{ id: "s", host: host.id, name: "shell: " + host.address }],
    "sensitive",
    "en",
    t,
    countryFlag,
  )
  assert.doesNotMatch(JSON.stringify(sensitive), /2001:db8/i)
  const hidden = trayEntries(catalog, shells, "all", "en", t, countryFlag)
  assert.doesNotMatch(JSON.stringify(hidden), /Web-|2001:db8|🇺🇸|private/)
  assert.equal(hidden.sessions[0].name, hidden.servers[0].name)
})

test("untrusted, incomplete or offline readings never replay stale rates or errors", () => {
  const sample = { time: 20, cpu: 90, down: 1200, up: 66000 }
  const cases = [
    [server, sample, false, "Verify host key"],
    [{ ...server, eligible: false }, sample, true, "Set up login"],
    [server, { ...sample, error: "private details" }, true, "Offline"],
    [server, undefined, true, "Connecting…"],
  ]
  for (const [entry, reading, trusted, status] of cases) {
    const result = trayReading(entry, reading, trusted, t)
    assert.equal(result.status, status)
    assert.deepEqual(result.rates, ["↓ —", "↑ —"])
    assert.equal(result.gauges[0], undefined)
    assert.doesNotMatch(JSON.stringify(result), /private details/)
  }
})

test("network rates retain direction and use decimal units, with missing samples distinct from zero", () => {
  assert.deepEqual([undefined, NaN, 0, 999, 1000, 100500, 1200000].map(trayRate), [
    "—",
    "—",
    "0 B/s",
    "999 B/s",
    "1.0 KB/s",
    "101 KB/s",
    "1.2 MB/s",
  ])
  const reading = trayReading(
    server,
    {
      time: 30,
      cpu: 0,
      down: 1200000,
      up: 0,
      load: 0.36,
      cores: 4,
      uptime: 3690,
    },
    true,
    t,
  )
  assert.equal(reading.status, "")
  assert.equal(reading.gauges[0], 0)
  assert.deepEqual(reading.traffic, [1200000, 0])
  assert.deepEqual(reading.rates, ["↓ 1.2 MB/s", "↑ 0 B/s"])
  assert.match(reading.detail, /Load 0.36.*Cores 4.*Uptime 1h 1min/)
})
