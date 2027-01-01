import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { createRequire } from "node:module"
import { test } from "node:test"
import { createElement } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import ts from "typescript"
import * as state from "../src/updateState.ts"

// Render the real dialog without Settings mounted or a running desktop client.
const require = createRequire(import.meta.url)
function loadComponent(name, api, storage, observe) {
  const code = readFileSync(new URL("../src/" + name + ".tsx", import.meta.url), "utf8")
  const { outputText } = ts.transpileModule(code, {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      jsx: ts.JsxEmit.ReactJSX,
      target: ts.ScriptTarget.ES2022,
    },
  })
  const component = {}
  function dependency(name) {
    if (name === "./api") return api
    if (name === "./serverEditorModel") return {}
    if (name === "./model") return { bytes: (size) => size + " B" }
    if (name === "./updateState") return {
      ...state,
      createUpdateCenter(...args) {
        const center = state.createUpdateCenter(...args)
        observe?.(center)
        return center
      },
    }
    if (name === "./EditorFrame") return loadComponent("EditorFrame", api, storage)
    if (name === "react")
      return { ...require(name), useSyncExternalStore: (_, snapshot) => snapshot() }
    if (name.endsWith(".css") || name === "@tauri-apps/api/core") return {}
    return require(name)
  }
  new Function("exports", "require", "localStorage", outputText)(component, dependency, storage)
  return component
}

test("a filtered-out settings group cannot hide a manual check result, error or safe notes preview", async () => {
  let checks = 0
  const api = {
    desktop: true,
    language: "en",
    t: (s) => s,
    call: async (command) => {
      if (command === "update_status")
        return { current: "0.3.0", release: null, automatic: true }
      assert.equal(command, "check_for_updates")
      if (++checks > 1) throw "No connection"
      return {
        version: "0.4.0",
        notes: "## Fixed\n- **Copy** with `Meta`\n<img src='unused'>",
        notesTruncated: true,
        signed: true,
        packages: [{ format: "dmg", name: "TamioX.dmg", ready: true, size: 42, sha256: "0".repeat(64) }],
      }
    },
  }
  const storage = {
    getItem: () => JSON.stringify({ checks: false, downloads: true }),
    setItem: () => {},
  }
  const { UpdateDialog, Updates, checkForUpdates } = loadComponent("Updates", api, storage)
  const dialog = () => renderToStaticMarkup(createElement(UpdateDialog))
  assert.equal(dialog(), "")
  await checkForUpdates()
  const html = dialog()
  assert.match(html, /<dialog.*aria-label="Updates"/)
  assert.match(html, /TamioX 0\.4\.0/)
  assert.match(html, /<h3>Fixed<\/h3>/)
  assert.match(html, /<strong>Copy<\/strong> with <code>Meta<\/code>/)
  assert.doesNotMatch(html, /<img/)
  assert.match(html, /Open Release Notes to read the full text/)
  assert.match(html, /Open disk image/)
  assert.doesNotMatch(html, /Install on quit/)
  await checkForUpdates()
  assert.match(dialog(), /role="alert"[^>]*>No connection/)
  const settings = renderToStaticMarkup(createElement(Updates))
  const download = settings.match(/<input[^>]*aria-label="Download updates automatically"[^>]*>/)?.[0]
  assert.match(download, /disabled/)
  assert.match(download, /checked/)
})

async function readyUpdate(format, outcome = null, method = null) {
  const canInstall = format !== "dmg"
  const api = {
    desktop: true,
    language: "en",
    t: (s) => s,
    call: async (command) => {
      if (command === "update_status")
        return { current: "0.4.0", release: null, automatic: true, canInstall, outcome }
      assert.equal(command, "check_for_updates")
      return {
        version: "0.5.0",
        notes: "",
        notesTruncated: false,
        signed: true,
        packages: [{ format, name: "TamioX." + format, ready: true, canInstall, size: 42, sha256: "0".repeat(64) }],
      }
    },
  }
  let center
  const app = loadComponent("Updates", api, { getItem: () => null, setItem: () => {} }, (c) => { center = c })
  await app.checkForUpdates()
  if (method) {
    center.onRestart(() => {})
    center.apply(method)
    await app.checkForUpdates()
  }
  return {
    settings: renderToStaticMarkup(createElement(app.Updates)),
    dialog: renderToStaticMarkup(createElement(app.UpdateDialog)),
    notice: renderToStaticMarkup(createElement(app.UpdateNotice, { onOpen() {} })),
  }
}

test("supported packages show three choices, a preselected quit option and opt-in automation", async () => {
  for (const format of ["msi", "appimage", "deb", "tar.gz"]) {
    const { settings, dialog } = await readyUpdate(format)
    assert.match(settings, /aria-label="Update channel"/)
    assert.match(dialog, /Skip this version/)
    assert.match(settings, /aria-label="Default installation option"/)
    assert.match(settings, /<option value="quit" selected="">Install on quit/)
    const option = settings.match(/<input[^>]*aria-label="Apply the selected option automatically"[^>]*>/)?.[0]
    assert.ok(option)
    assert.doesNotMatch(option, /checked/)
    assert.match(dialog, /Update and restart/)
    assert.match(dialog, /class="primary">Install on quit/)
    assert.match(dialog, /Remind me later/)
    assert.doesNotMatch(dialog, /Open installer/)
  }
})

test("an unsupported DMG keeps manual instructions and deferral", async () => {
  const { settings, dialog } = await readyUpdate("dmg")
  assert.doesNotMatch(settings, /Default installation option|Apply the selected option automatically/)
  assert.match(dialog, /Open disk image/)
  assert.match(dialog, /drag TamioX to Applications/)
  assert.match(dialog, /Remind me later/)
  assert.doesNotMatch(dialog, /Install on quit|Update and restart|Install this version when I quit/)
})

test("installation results are visible in the sidebar and distinguish an unconfirmed install", async () => {
  const { settings, dialog, notice } = await readyUpdate("msi", { version: "0.4.1", state: "unknown" })
  for (const surface of [settings, dialog, notice]) {
    assert.match(surface, /Could not confirm installation of TamioX 0\.4\.1/)
    assert.doesNotMatch(surface, /0\.4\.1 was installed/)
  }
})

test("reopening from the sidebar during restart does not offer a second cancellation or promise installation on quit", async () => {
  const restarting = await readyUpdate("msi", null, "restart")
  assert.match(restarting.notice, /Update scheduled/)
  assert.match(restarting.dialog, /TamioX 0\.5\.0/)
  assert.doesNotMatch(restarting.dialog, /when you quit TamioX|Cancel scheduled update/)
  const queued = await readyUpdate("msi", null, "quit")
  assert.match(queued.dialog, /when you quit TamioX/)
  assert.match(queued.dialog, /Cancel scheduled update/)
})
