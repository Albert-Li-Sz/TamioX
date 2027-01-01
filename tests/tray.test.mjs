import test from "node:test"
import assert from "node:assert/strict"
import { newHost, empty, countryFlag, metric } from "../src/model.ts"
import { canPinHost, trayEntries, trayRate, trayReading, trayShortcuts } from "../src/trayModel.ts"

const t = (s) => s
const host = {
  ...newHost(),
  name: "US Web-10",
  region: "US",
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

test("Cmd+0 reaches the terminal for both default zoom and custom bindings", () => {
  for (const zoom of [true, false]) {
    assert.deepEqual(trayShortcuts(true, { find: false, zoom }), { find: false, zoom: true })
    assert.deepEqual(trayShortcuts(true, { find: true, zoom }), { find: true, zoom: true })
    assert.deepEqual(trayShortcuts(false, { find: true, zoom }), { find: false, zoom: false })
  }
})

test("the Mac tray uses the bound account and endpoint without exposing them when redacted", () => {
  const binding = {
    host: host.id,
    endpoint: "[2001:db8::1]:2222",
    username: "configured",
    account: "authenticated",
    pin: "private fingerprint",
  }
  const sessions = [
    { ...shells[0], name: "private title", binding },
    { ...shells[1], binding: { ...binding, endpoint: "[example.test]:22", account: undefined } },
    shells[2],
  ]
  const entries = (mode) => trayEntries(catalog, sessions, mode, "en", t, countryFlag, true).sessions
  assert.deepEqual(entries("none"), [
    { id: "t1", name: "US Web-10 authenticated@[2001:db8::1] -p 2222" },
    { id: "t2", name: "US Web-10 configured@example.test" },
    { id: "local", name: "This Mac" },
  ])
  for (const mode of ["sensitive", "all"]) {
    assert.doesNotMatch(
      JSON.stringify(entries(mode)),
      /2001:db8|2222|example.test|authenticated|configured|private/,
    )
  }
})

test("menu and main window use the same eligibility check for manual pinning", () => {
  const auto = { ...host, auth: "auto", username: "" }
  const identity = { id: "id", auth: "agent", automatic: true, username: "user" }
  const withIdentity = { ...catalog, identities: [identity] }
  assert.equal(canPinHost(catalog, { ...host, auth: "pending" }), false)
  assert.equal(canPinHost(catalog, { ...host, auth: "identity", identity: "missing" }), false)
  assert.equal(canPinHost(catalog, auto), false)
  assert.equal(canPinHost(withIdentity, auto), true)
  assert.equal(canPinHost({ ...withIdentity, automaticIdentities: [] }, auto), false)
  assert.equal(canPinHost({ ...catalog, identities: [{ ...identity, username: "" }] }, auto), false)
  assert.equal(canPinHost(withIdentity, { ...auto, auth: "identity", identity: "id" }), true)
})

test("offline reasons use fixed diagnostic labels and preserve history only for a trusted stream", () => {
  for (const [error, reason] of [
    ["Host key changed. Connection refused.", "Host key changed. Check the fingerprint in Settings."],
    ["Password authentication failed", "Authentication failed"],
    ["Connection refused (os error 61)", "Connection refused"],
    ["SSH connection timed out.", "SSH connection timed out."],
    ["Network is unreachable", "Network unreachable"],
    ["Connection reset by peer", "Session closed"],
  ]) {
    const failed = { time: 50, up: 600, down: 300, error: error + "\nprivate@private.example" }
    const reading = trayReading(server, failed, true, t)
    assert.equal(reading.status, "Offline · " + reason)
    assert.equal(reading.retainHistory, true)
    assert.equal(reading.time, undefined)
    assert.deepEqual(reading.traffic, [undefined, undefined])
    assert.doesNotMatch(JSON.stringify(reading), /private/)
    assert.equal(trayReading(server, failed, false, t).retainHistory, false)
    assert.equal(trayReading({ ...server, eligible: false }, failed, true, t).retainHistory, false)
  }
  assert.equal(trayReading(server, undefined, true, t).retainHistory, false)
})

test("AppKit receives English load summary and duration separately for system formatting", () => {
  const zh = (s) => ({ Load: "负载", Cores: "核心", Uptime: "运行时长" }[s] || s)
  const reading = trayReading(server, { time: 1, load: 2, load5: 0.2, load15: 0, cores: 8, uptime: 0 }, true, zh)
  assert.equal(reading.loadSummary, "Load 2.00 · 0.20 · 0.00   ·   8 cores")
  assert.equal(reading.uptime, 0)
  assert.match(reading.detail, /负载.*核心 8.*运行时长 —/)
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

test("tray flags use the IP region and never infer a country from the server name", () => {
  const hosts = [{ ...host, region: "JP" }, { ...host, id: "other", region: "", name: "SG proxy" }]
  const entries = trayEntries({ ...empty, hosts }, [], "none", "en", t, countryFlag)
  assert.deepEqual(entries.servers.map(s => s.name), ["SG proxy", "🇯🇵 US Web-10"])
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
