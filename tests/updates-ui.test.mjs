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
function loadComponent(name, api, storage) {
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
    if (name === "./updateState") return state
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
        canInstallOnQuit: true,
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
  assert.match(html, /Install this version when I quit TamioX/)
  await checkForUpdates()
  assert.match(dialog(), /role="alert"[^>]*>No connection/)
  const settings = renderToStaticMarkup(createElement(Updates))
  const download = settings.match(/<input[^>]*aria-label="Download updates automatically"[^>]*>/)?.[0]
  assert.match(download, /disabled/)
  assert.match(download, /checked/)
})
