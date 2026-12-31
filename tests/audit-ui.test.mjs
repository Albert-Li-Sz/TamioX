import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { createRequire } from "node:module"
import { test } from "node:test"
import { createElement } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import ts from "typescript"
import { checkTranslations } from "../scripts/check-i18n.mjs"

const require = createRequire(import.meta.url)
const source = readFileSync(new URL("../src/Audit.tsx", import.meta.url), "utf8")
const { outputText } = ts.transpileModule(
  source + "\nexport { AuditLog, AuditDialog, auditQuery, defaults, empty, HostList, states, decisions }",
  {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      jsx: ts.JsxEmit.ReactJSX,
      target: ts.ScriptTarget.ES2022,
    },
  },
)

// Exercise the desktop views with synthetic records. No vault or live client is opened.
function fixture({ redact = "none", expand = false } = {}) {
  const api = { language: "en", t: (s) => s, call: () => assert.fail("Unexpected IPC") }
  const deps = {
    "./api": api,
    "./EditorFrame": { Modal: ({ children }) => children },
    "./SlidingSegments": { SlidingSegments: ({ children }) => children },
    "./desktopHooks": {},
    "./preferences": { usePreferences: () => ({ redact }) },
    "./mcpPlan": { formatPlan: (_, summary, detail) => ({ summary, detail }) },
    "./agentModel": require("../src/agentModel.ts"),
    "./model": { bytes: (n) => n + " B" },
    "./audit.css": {},
  }
  const react = require("react")
  const component = {}
  function dependency(name) {
    if (name === "react" && expand)
      return { ...react, useState: (initial) => react.useState(initial === false ? true : initial) }
    return deps[name] ?? require(name)
  }
  new Function("exports", "require", outputText)(component, dependency)
  return component
}

function render(component, props) {
  return renderToStaticMarkup(createElement(component, props))
}

const base = {
  id: "step1",
  task: "Check uptime",
  taskId: "job",
  time: 1_800_000_000_000,
  source: "/test/client",
  client: "Example",
  device: "Lab",
  tool: "run_command",
  detail: "uptime",
  summary: "Run on two servers",
  elapsedMs: 810,
  status: "partial",
  decision: "reused",
  scope: "hour",
  grantId: "historical",
  decidedAt: 1_799_999_500_000,
  expiresAt: 1_800_003_100_000,
  error: "",
  restored: false,
  hosts: [
    {
      id: "host1",
      name: "East",
      status: "success",
      exitCode: 0,
      elapsedMs: 651,
      outputBytes: 1024,
      truncated: true,
    },
    {
      id: "host2",
      name: "West",
      status: "timeout",
      exitCode: null,
      error: "Timed out",
      elapsedMs: 800,
      cleared: true,
    },
  ],
}

test("audit distinguishes expired output from early removal under storage pressure", () => {
  const { HostList } = fixture()
  const hosts = ["capacity", "expired"].map((clearedReason) => ({ ...base.hosts[1], clearedReason }))
  const html = render(HostList, { record: { ...base, hosts }, name: (host) => host.name })
  assert.match(html, /Output cleared to free space/)
  assert.match(html, /Output retention period ended/)
  assert.doesNotMatch(html, /Show output/)
})

test("grouped calls keep different clients, restored history and grant timelines separate", () => {
  const { AuditLog } = fixture()
  const records = [
    base,
    { ...base, id: "step2", decision: "issued" },
    { ...base, id: "step3", client: "Elsewhere", decision: "once", scope: "once", grantId: "" },
    { ...base, id: "step4", restored: true, status: "denied", decision: "denied", scope: "" },
  ]
  const html = render(AuditLog, { records, trace() {} })
  assert.equal(html.match(/<section/g)?.length, 3)
  assert.match(html, /Existing grant · Allow for 1 Hour/)
  assert.match(html, /New grant · Allow for 1 Hour/)
  assert.match(html, /Restored/)
  assert.match(html, /Allow once/)
  assert.equal(html.match(/Declined/g)?.length, 1)
  assert.equal(render(AuditLog, { records }).match(/<section/g)?.length, 4)
})

test("details show provenance and per-host outcomes without fetching command output", () => {
  const { AuditLog } = fixture({ expand: true })
  const html = render(AuditLog, { records: [base], trace() {} })
  for (const label of [
    "Decision time",
    "Scheduled expiry",
    "View grant history",
    "Exit code 0",
    "Timed out",
    "Output truncated",
    "Output cleared",
    "651 ms",
    "Show output",
  ])
    assert.ok(html.includes(label), label)
  const legacy = render(AuditLog, { records: [{ ...base, decidedAt: 0 }] })
  assert.match(legacy, /Unknown/)
  assert.doesNotMatch(legacy, /View grant history/)
})

test("untrusted labels are escaped and masked servers stay hidden in audit details", () => {
  const { AuditLog } = fixture({ expand: true, redact: "all" })
  const record = { ...base, client: "Client\u202eID", detail: "echo <img src=x>" }
  const html = render(AuditLog, { records: [record] })
  assert.match(html, /Client\\u202eID/)
  assert.match(html, /&lt;img src=x&gt;/)
  assert.doesNotMatch(html, /East|West|<img/)
})

test("local-date filters are inclusive and grant history clears unrelated filters", () => {
  const { auditQuery, empty } = fixture()
  const filters = { ...empty, text: "uptime", host: "West", from: "2026-03-08", to: "2026-03-08" }
  const query = auditQuery(filters)
  assert.equal(query.from, new Date(2026, 2, 8).getTime())
  assert.equal(query.to, new Date(2026, 2, 9).getTime() - 1)
  assert.deepEqual(auditQuery(filters, "reference"), { ...auditQuery(empty), grantId: "reference" })
})

test("export warns about plaintext, output is opt-in and clearing has a separate confirmation", () => {
  const { AuditDialog, auditQuery, defaults, empty } = fixture()
  const props = { page: { bytes: 127, policy: defaults }, query: auditQuery({ ...empty, host: "West" }) }
  const output = render(AuditDialog, { ...props, action: "export" })
  assert.match(output, /West/)
  assert.match(output, /unencrypted/)
  assert.match(output, /type="checkbox"/)
  assert.doesNotMatch(output, /checked/)
  const clear = render(AuditDialog, { ...props, action: "clear" })
  assert.match(clear, /including hidden results/)
  assert.match(clear, /primary destructive/)
  const settings = render(AuditDialog, { ...props, action: "settings" })
  for (const value of [90, 365, 1024]) assert.ok(settings.includes('value="' + value + '"'))
  assert.doesNotMatch(settings, /primary destructive/)
})

test("dynamic result and approval labels have Chinese translations", () => {
  const { states, decisions } = fixture()
  const { translations } = checkTranslations()
  for (const label of [...states.values(), ...decisions.values()]) assert.ok(translations.has(label), label)
})
