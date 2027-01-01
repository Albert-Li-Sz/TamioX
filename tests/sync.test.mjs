import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { createRequire } from "node:module"
import { test } from "node:test"
import { createElement } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import ts from "typescript"
import * as agentModel from "../src/agentModel.ts"
import messages from "../src/i18n/sync_ui.json" with { type: "json" }

// Render the settings component with a synthetic IPC snapshot. No vault,
// folder provider, desktop window or credentials are needed.
const require = createRequire(import.meta.url)
const source = readFileSync(new URL("../src/Sync.tsx", import.meta.url), "utf8")
const { outputText } = ts.transpileModule(source, {
  compilerOptions: {
    module: ts.ModuleKind.CommonJS,
    jsx: ts.JsxEmit.ReactJSX,
    target: ts.ScriptTarget.ES2022,
    esModuleInterop: true,
  },
})
function render(state, language = "en", review) {
  const result = {}
  const react = require("react")
  const initial = [state, "", false, undefined, review]
  function dependency(name) {
    if (name === "react") {
      return { ...react, useState: (value) => react.useState(initial.length ? initial.shift() : value) }
    }
    if (name === "./api") {
      return { desktop: true, language, t: (s) => language === "zh" ? messages[s] ?? s : s }
    }
    if (name === "./agentModel") return agentModel
    if (name === "./EditorFrame") return { Modal: ({ children }) => children }
    if (name === "./Passphrase" || name === "@tauri-apps/api/event") return {}
    if (name === "./i18n/sync_ui.json?keys") return Object.keys(messages)
    return require(name)
  }
  new Function("exports", "require", outputText)(result, dependency)
  return renderToStaticMarkup(createElement(result.SyncSettings))
}

const enabled = {
  enabled: true, directory: "/test", exists: true, status: "synced", revision: "fixture",
  pending: [], kinds: { settings: true, terminalInput: false },
}

test("a local file update makes no delivery claim and input settings are opt-in", () => {
  const ready = render(enabled)
  assert.match(ready, /Check your folder provider for delivery/)
  assert.doesNotMatch(ready, /Up to date/)
  const toggle = ready.match(/<input[^>]*aria-label="Terminal input settings"[^>]*>/)?.[0]
  assert.ok(toggle)
  assert.doesNotMatch(toggle, /checked/)
  assert.doesNotMatch(render({ ...enabled, kinds: { settings: false } }), /Terminal input settings/)
})

test("blocked records and reviewable changes display different actions in both languages", () => {
  const pending = [
    { kind: "forward", item: "web", review: null },
    { kind: "server", item: "host", review: null },
    { kind: "identity", item: "identity", review: null },
    { kind: "login", item: "demo", review: { identity: "fixture" } },
  ]
  const state = { ...enabled, status: "pending", pending }
  const html = render(state)
  assert.match(html, /Pending changes · 4/)
  assert.match(html, /matching server and connection address/)
  assert.match(html, /local forward still uses/)
  assert.match(html, /local server still uses/)
  assert.equal(html.match(/Review change…/g)?.length, 1)
  assert.doesNotMatch(html, /Local sync file updated/)
  const zh = render(state, "zh")
  assert.match(zh, /待处理的更改 · 4/)
  assert.match(zh, /检查更改…/)
})

test("startup reviews display control characters literally and escape untrusted markup", () => {
  const review = {
    revision: "fixture",
    entry: { choice: { startup: "fixture" }, title: "test", detail: "echo \u202e<em>demo</em>" },
  }
  const html = render(enabled, "en", review)
  assert.match(html, /will run automatically/)
  assert.ok(html.includes("echo \\u202e&lt;em&gt;demo&lt;/em&gt;"))
  assert.match(html, /Apply on this device/)
})
