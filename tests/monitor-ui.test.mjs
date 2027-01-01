import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { createRequire } from "node:module"
import { test } from "node:test"
import { createElement } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import ts from "typescript"

const require = createRequire(import.meta.url)
const host = { id: "server", name: "Example", address: "example.test", port: 22 }
const reading = {
  hostname: "workstation", os: "Ubuntu", uptime: 90060, cpu: 21.5, cpuIdle: 78.5, memory: 25, cache: 12,
  ramUsed: 1000, ramFree: 2520, ramCache: 480, ram: 4000, cores: 2, load: 1.5, load5: 1.8, load15: 0.1,
  coreUsage: [{ id: 0, usage: 80 }], tcpRetrans: 0.5, OutSegs: 200, RetransSegs: 1,
  networkDownBytesPerSecond: 1000000, networkUpBytesPerSecond: 0, rx: 4000000, tx: 0,
  interfaces: [{ name: "eth0", rx: 4000000, tx: 0, down: 1000000, up: 0 }],
  disks: [{ mount: "/data", sizeKiB: 1000, usedKiB: 1000, usedPercent: 100 }],
  gpus: [{ name: "GPU", temperature: 42, utilization: 10 }],
}
const sample = { source: { host: host.id, account: "test", pin: "fixture" }, reading }

// Render the selected monitor tab with synthetic IPC and no desktop client.
function fixture(tab = "Overview") {
  const options = { redact: "none", interval: 7 }
  const streams = [], delays = [], failures = []
  const clock = {
    setTimeout(callback, delay) { delays.push({ callback, delay }) },
    clearTimeout() {},
  }
  let state
  const react = require("react")
  function dependency(name) {
    if (name === "react") return {
      ...react,
      useState: (initial) => react.useState(initial === "Overview" ? tab : initial?.waiting ? state ?? initial : initial),
      useSyncExternalStore: (_, read) => read(),
    }
    if (name === "./HistoryPanel") return { HistoryPanel: () => null, sample() {}, availability: (id, network) => failures.push([id, network]) }
    if (name === "./EditorFrame") return { Modal: () => null }
    if (name === "./api") return {
      language: "en",
      t: (s) => s,
      stream(command, _id, args, send) {
        assert.equal(command, "monitor_stream")
        const stream = { args, send, cancelled: false }
        streams.push(stream)
        return () => { stream.cancelled = true }
      },
    }
    if (name === "./preferences") return {
      usePreferences: () => options,
      displayAddress: (h, mode) => mode === "none" ? h.address : "••••••",
      displayName: (h) => h.name,
    }
    if (name === "./ManagementControls" || name.endsWith(".css")) return {}
    if (name === "./MetricRing") return component("MetricRing")
    if (name === "./SlidingSegments") return component("SlidingSegments")
    if (name.startsWith("./")) return require("../src/" + name.slice(2) + ".ts")
    return require(name)
  }
  function component(name, extra = "") {
    const code = readFileSync(new URL("../src/" + name + ".tsx", import.meta.url), "utf8")
    const { outputText } = ts.transpileModule(code + extra, {
      compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
    })
    const exports = {}
    new Function("exports", "require", "window", outputText)(exports, dependency, clock)
    return exports
  }
  const { Monitor, MonitorPanel, useDedicatedMetrics, createFeed, connectionKey } =
    component("Monitor", "\nexport { createFeed, connectionKey }")
  const feed = createFeed(host.id, tab, connectionKey(host) + tab)
  const listener = (next) => { state = next }
  feed.subscribe(listener, true)
  feed.setInterval(options.interval)
  return {
    feed, streams, options, delays, failures,
    stop: () => feed.unsubscribe(listener),
    sample: () => streams.at(-1).send({ type: "status", value: JSON.stringify(sample) }),
    read: () => state,
    monitor: () => renderToStaticMarkup(createElement(Monitor, { host })),
    inspector: (background) => renderToStaticMarkup(createElement(MonitorPanel, { host, tab: "Overview", background })),
    cards(pin = "fixture") {
      let result
      function Home() {
        result = useDedicatedMetrics([host], { "[example.test]:22": pin })
        return null
      }
      renderToStaticMarkup(createElement(Home))
      return result
    },
  }
}

test("dedicated monitor shows a four-field header before reading and hides stale values on failure", () => {
  const f = fixture()
  assert.match(f.monitor(), /monSystem/)
  assert.match(f.monitor(), /example\.test/)
  assert.match(f.monitor(), /value="7" selected=""/)
  f.sample()
  const html = f.monitor()
  assert.match(html, /workstation/)
  assert.match(html, /1d 1h/)
  assert.match(html, /1\.0 MB\/s/)
  assert.match(html, /1\.0 MB \/ 4\.0 MB/)
  assert.match(html, /<strong>\/data<\/strong>.*\(100%\)/)
  assert.match(html, /42 °C/)
  assert.match(html, /TCP retransmissions/)
  assert.match(html, /title="CPU 0 · 80.0%"/)
  assert.match(html, /<linearGradient/)
  assert.match(html, /<small>67%<\/small><small>33%<\/small>/)
  assert.equal(html.match(/role="slider"/g)?.length, 4)
  f.options.redact = "sensitive"
  assert.doesNotMatch(f.monitor(), /workstation|example\.test/)
  f.streams[0].send({ type: "end", value: "unreachable example.test" })
  const offline = f.monitor()
  assert.match(offline, /role="alert"/)
  assert.doesNotMatch(offline, /monColumns|example\.test|workstation|21.5%|Updated/)
  assert.equal(f.cards().get(host.id).cpu, reading.cpu)
  assert.equal(f.cards().get(host.id).error, "unreachable example.test")
})

test("inspector renders previous watch history, OS, load and memory rings in its compact view", () => {
  const f = fixture()
  const background = { time: 1, cpu: 20, os: "Ubuntu", history: [{ time: 1, cpu: 20 }] }
  assert.match(f.inspector(background), /aria-valuemax="1"/)
  f.sample()
  const html = f.inspector(background)
  assert.match(html, /monCompact/)
  assert.match(html, /ubuntu\.svg/)
  assert.match(html, /monSpark/)
  assert.match(html, /aria-valuemax="2"/)
  assert.match(html, /stroke-dashoffset="-25"/)
  assert.match(html, /monRings/)
  assert.match(html, /<strong>\/data<\/strong>/)
  assert.doesNotMatch(html, /monColumns|monCores|workstation|example\.test/)
})

for (const tab of ["Processes", "Containers"]) {
  test(`${tab} shows the configured refresh interval and updates its active list once per change`, () => {
    const f = fixture(tab)
    const html = f.monitor()
    assert.match(html, /<select[^>]*title="Refresh interval for servers and monitors"/)
    assert.match(html, /value="7" selected=""/)
    assert.match(html, /aria-label="Refresh"/)
    const first = f.streams[0]
    const update = (stream, name) => stream.send({
      type: "status", value: JSON.stringify({ source: sample.source, reading: [{ name }] }),
    })
    update(first, "previous")
    f.feed.setInterval(15)
    f.feed.setInterval(15)
    assert.equal(first.cancelled, true)
    assert.equal(f.streams.length, 2)
    assert.equal(f.streams[1].args.interval, 15)
    assert.equal(f.streams[1].args.view, tab.toLowerCase())
    assert.equal(f.read().current.reading[0].name, "previous")
    update(f.streams[1], "fresh")
    update(first, "late")
    assert.equal(f.read().current.reading[0].name, "fresh")
    f.feed.refresh()
    assert.equal(f.streams[2].args.interval, 15)
    f.stop()
    assert.equal(f.streams[2].cancelled, true)
  })
}

test("changing the overview interval preserves the feed, its banner and its rate and pin history", () => {
  const f = fixture()
  f.streams[0].send({ type: "banner", value: "SSH-2.0-fixture" })
  f.sample()
  f.feed.setInterval(30)
  f.sample()
  assert.equal(f.streams.length, 1)
  assert.equal(f.streams[0].cancelled, false)
  assert.equal(f.read().current.banner, "SSH-2.0-fixture")
  assert.equal(f.cards().get(host.id).history.length, 2)
  assert.equal(f.cards("different").size, 0)
  f.streams[0].send({ type: "status", value: "sample-error" })
  f.streams[0].send({ type: "end", value: "No monitoring data returned" })
  assert.equal(f.delays[0].delay, 1000)
  f.delays[0].callback()
  assert.equal(f.streams[1].args.interval, 30)
  f.sample()
  assert.equal(f.read().current.banner, undefined)
  assert.equal(f.cards().get(host.id).history.length, 3)
  f.stop()
  assert.equal(f.cards().size, 0)
  assert.equal(f.streams[1].cancelled, true)
})

test("overview ignores late replies, rejects incomplete samples and never retries a trust failure", () => {
  const f = fixture()
  f.streams[0].send({ type: "end", value: "Host key changed" })
  f.sample()
  assert.equal(f.read().current, undefined)
  assert.equal(f.read().error, "Host key changed")
  assert.deepEqual(f.failures, [[host.id, null]])
  assert.equal(f.delays.length, 0)
  f.feed.refresh()
  f.streams[1].send({ type: "status", value: JSON.stringify({ ...sample, reading: { cpu: 90 } }) })
  assert.equal(f.streams[1].cancelled, true)
  assert.equal(f.read().error, "Invalid monitoring data.")
  assert.equal(f.delays.length, 0)
  assert.doesNotMatch(f.monitor(), /monColumns/)
})

test("monitor reports transport failure only when the backend identifies it", () => {
  const f = fixture()
  f.streams[0].send({ type: "status", value: "network-error" })
  f.streams[0].send({ type: "end", value: "Timed out" })
  assert.deepEqual(f.failures, [[host.id, true]])
  f.stop()
})
