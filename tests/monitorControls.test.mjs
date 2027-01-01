import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { createRequire } from "node:module"
import { test } from "node:test"
import { createElement } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import ts from "typescript"
import * as model from "../src/monitorModel.ts"
import * as operations from "../src/monitorOperations.ts"

// Render the real monitor controls with synthetic readings. The test captures
// menu entries and stream callbacks without opening a window or dialing SSH.
const require = createRequire(import.meta.url)
function compile(file, extra = "") {
  const code = readFileSync(new URL("../src/" + file, import.meta.url), "utf8")
  return ts.transpileModule(code + extra, {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      jsx: ts.JsxEmit.ReactJSX,
      target: ts.ScriptTarget.ES2022,
    },
  }).outputText
}
const monitor = compile("Monitor.tsx", "\nexport { Processes, Containers, ConfirmAction, createFeed }")
const ring = compile("MetricRing.tsx")
const slidingSegments = compile("SlidingSegments.tsx")
function controls(id = "", redact = "none") {
  const calls = []
  const menu = { id, render: (entries) => { menu.entries = entries } }
  const mocks = {
    "./monitor.css": {},
    "./EditorFrame": { Modal: () => null },
    "./HistoryPanel": { HistoryPanel: () => null, sample() {}, availability() {} },
    "./monitorModel": model,
    "./monitorOperations": operations,
    "./managementModel": {},
    "./model": { pct: (n) => n == null ? "—" : Math.round(n) + "%" },
    "./preferences": { usePreferences: () => ({ redact }), displayName: () => "test", displayAddress: () => "example.test" },
    "./ManagementControls": { useMenu: () => menu },
    "./api": {
      t: (s) => s,
      stream: (_, id, options, receive) => {
        calls.push({ options, receive })
        return () => { calls.at(-1).cancelled = true }
      },
    },
    "./MetricRing": {},
    "./SlidingSegments": {},
  }
  function evaluate(text, exports) {
    new Function("exports", "require", "window", text)(exports, (s) => mocks[s] ?? require(s), { clearTimeout })
  }
  const ui = {}
  evaluate(ring, mocks["./MetricRing"])
  evaluate(slidingSegments, mocks["./SlidingSegments"])
  evaluate(monitor, ui)
  return { ...ui, calls, menu }
}

test("process rows retain three columns while opening actions in a separate menu", () => {
  const row = { name: "python3 report.py …", pid: 15, started: "Fri Jan 9 20:43:34 2026", cpu: 12, rss: 24 }
  const { Processes, ConfirmAction, menu } = controls(row.pid + "/" + row.started)
  let pending
  const html = renderToStaticMarkup(createElement(Processes, {
    rows: [row], ask: (action, name) => { pending = { action, name } },
  }))
  assert.equal(html.match(/<td>/g).length, 3)
  assert.equal(html.match(/<tr[ >]/g).length, 2)
  assert.match(html, /python3 report.py … · PID 15/)
  assert.equal(menu.entries.length, 3)
  menu.entries[2].run()
  assert.deepEqual(pending.action, { kind: "force", pid: 15, started: row.started })
  const confirmation = renderToStaticMarkup(createElement(ConfirmAction, { pending }))
  assert.match(confirmation, /python3 report.py …/)
  assert.match(confirmation, /Unsaved data may be lost/)
})

test("container menu acts on a full ID and stopped cards retain their empty ring", () => {
  const id = "ab".repeat(32)
  const { Containers, menu } = controls(id)
  const source = { host: "host", pin: "synthetic", account: "sample" }
  const rows = [
    { id, name: "api", image: "image:1", state: "running", status: "Up", cpu: "25%", memory: "2 / 10" },
    { id: "cd".repeat(32), name: "stopped", image: "image:2", state: "exited", status: "Exited" },
  ]
  const calls = []
  const html = renderToStaticMarkup(createElement(Containers, {
    source, rows, onContainer: (_, command) => calls.push(command), copy: (value) => calls.push(value),
  }))
  assert.equal(html.match(/class="ring"/g).length, 2)
  assert.match(html, /title="2 \/ 10">2</)
  assert.match(html, /25%/)
  assert.doesNotMatch(html, /Restart/)
  assert.equal(menu.entries.find((e) => e.label === "Resource history").disabled, false)
  menu.entries.find((e) => e.label === "Logs").run()
  menu.entries.find((e) => e.label === "Copy ID").run()
  assert.deepEqual(calls, [{ id, mode: "logs" }, id])
  menu.id = id.slice(0, 12)
  const short = renderToStaticMarkup(createElement(Containers, { source, rows: [{ ...rows[0], id: menu.id }] }))
  assert.match(short, /Short ID only/)
  assert.ok(menu.entries.filter((e) => e.label !== "Copy ID").every((e) => e.disabled))
})

test("failed container queries drop stale actions and recover on the same stream", () => {
  const { createFeed, calls } = controls()
  const feed = createFeed("host", "Containers", "sample")
  let status
  const listener = (state) => { status = state }
  feed.subscribe(listener, false)
  feed.setInterval(5)
  const source = { host: "host", pin: "synthetic", account: "sample" }
  const send = (body) => calls[0].receive({ type: "status", value: JSON.stringify({ source, ...body }) })
  send({ reading: [{ name: "before" }] })
  assert.equal(status.current.reading[0].name, "before")
  send({ queryError: "The current user cannot access Docker." })
  assert.equal(status.current, undefined)
  assert.equal(status.retryingQuery, true)
  assert.match(status.error, /cannot access/)
  send({ reading: [{ name: "after" }] })
  assert.equal(status.current.reading[0].name, "after")
  assert.ok(!status.retryingQuery)
  assert.equal(status.error, undefined)
  assert.equal(calls.length, 1)
  feed.unsubscribe(listener)
  assert.equal(calls[0].cancelled, true)
})
