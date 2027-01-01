import assert from "node:assert/strict"
import { readdirSync, readFileSync } from "node:fs"
import { createRequire } from "node:module"
import { test } from "node:test"
import { createElement } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import ts from "typescript"

const require = createRequire(import.meta.url)
function loadComponent(file) {
  const source = readFileSync(new URL("../src/" + file, import.meta.url), "utf8")
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      jsx: ts.JsxEmit.ReactJSX,
      target: ts.ScriptTarget.ES2022,
    },
  })
  const mod = {}
  const resolve = (name) =>
    name.startsWith("./") ? require("../src/" + name.slice(2) + ".ts") : require(name)
  new Function("exports", "require", outputText)(mod, resolve)
  return mod
}

const srcDir = new URL("../src/", import.meta.url)
const cssFiles = readdirSync(srcDir)
  .filter((name) => name.endsWith(".css"))
  .sort()
const cssContents = cssFiles.map((name) => [name, readFileSync(new URL(name, srcDir), "utf8")])

test("all CSS custom properties referenced across stylesheets are defined", () => {
  const defined = new Set()
  for (const [, text] of cssContents) {
    for (const match of text.matchAll(/(--[a-zA-Z0-9_-]+)\s*:/g)) defined.add(match[1])
  }
  const missing = []
  for (const [name, text] of cssContents) {
    for (const match of text.matchAll(/var\(\s*(--[a-zA-Z0-9_-]+)/g)) {
      const token = match[1]
      // --tab-* and --terminal-* are dynamically injected at runtime.
      if (token.startsWith("--tab-") || token.startsWith("--terminal-")) continue
      if (!defined.has(token)) missing.push(`${name}: ${token}`)
    }
  }
  assert.deepEqual(missing, [])
})

test("the sidebar and workspace tabs keep their base styles across routes", () => {
  const management = readFileSync(new URL("managementTheme.css", srcDir), "utf8")
  assert.doesNotMatch(management, /\.(?:appSidebar|navScroll|navTop)\b|--sidebar-/)
  assert.doesNotMatch(management, /\.workspaceToolbar[^{}]*\s[.](?:slidingSegments|segments)\b/)
  assert.match(management, /\.workspaceToolbar:not\(\.sessionBar\) > :not\(\.segments\)/)
})

test("spinners share a single canonical keyframe and core tokens exist", () => {
  const styleCss = readFileSync(new URL("style.css", srcDir), "utf8")
  for (const token of [
    "--radius-xs",
    "--radius-sm",
    "--radius-md",
    "--radius-lg",
    "--radius-xl",
    "--radius-pill",
    "--shadow-xs",
    "--shadow-sm",
    "--shadow-md",
    "--shadow-lg",
    "--shadow",
    "--glass-surface",
    "--glass-popover",
    "--glass-dialog",
    "--glass-border",
    "--glass-highlight",
    "--ease-standard",
    "--ease-out",
    "--motion-fast",
    "--motion-normal",
    "--motion-slow",
    "--spin-duration",
  ]) {
    assert.ok(styleCss.includes(token + ":"), `missing token ${token}`)
  }

  const spinKeyframes = []
  for (const [name, text] of cssContents) {
    for (const match of text.matchAll(/@keyframes\s+([a-zA-Z0-9_-]+)/g)) {
      if (/spin|rotat/i.test(match[1])) spinKeyframes.push(`${name}:${match[1]}`)
    }
  }
  assert.deepEqual(spinKeyframes, ["style.css:tamio-spin"])
})

test("UI transitions and animations honor prefers-reduced-motion", () => {
  for (const [name, text] of cssContents) {
    if (name === "terminalRuntime.css") continue
    const lines = text.split("\n")
    let depth = 0
    let motionMediaDepth = -1
    for (let i = 0; i < lines.length; i++) {
      const line = lines[i]
      if (/@media[^{]*prefers-reduced-motion\s*:\s*no-preference/.test(line)) {
        motionMediaDepth = depth + 1
      }
      if (/^\s*(animation|transition)\s*:/.test(line) && !/:\s*none\b/.test(line)) {
        assert.ok(
          motionMediaDepth > 0 && depth >= motionMediaDepth,
          `${name}:${i + 1} declares motion outside prefers-reduced-motion: no-preference (${line.trim()})`,
        )
      }
      for (const ch of line) {
        if (ch === "{") depth++
        else if (ch === "}") {
          depth--
          if (motionMediaDepth > 0 && depth < motionMediaDepth) motionMediaDepth = -1
        }
      }
    }
  }
})

test("overview preserves the original resource rings and cache arc", () => {
  const { Ring } = loadComponent("MetricRing.tsx")
  const render = (props) => renderToStaticMarkup(createElement(Ring, { title: "MEM", ...props }))
  const html = render({ value: 76.5, cache: 40, hint: "Memory usage" })
  assert.match(html, /title="Memory usage"/)
  assert.match(html, />77%</)
  assert.match(html, /MEM/)
  assert.match(html, /viewBox="0 0 40 40"/)
  assert.match(html, /stroke-dasharray="76\.5 100"/)
  assert.match(html, /stroke-dasharray="23\.5 100" stroke-dashoffset="-76\.5"/)
  assert.match(html, /var\(--warning\)/)
  assert.match(render({ value: 20 }), /var\(--good\)/)
  assert.match(render({ value: 90 }), /var\(--danger\)/)
  assert.match(render({ value: 0 }), />0%</)
  assert.match(render({}), />—</)
})

test("the entire protocol tile labels a single checkbox, with editing in separate tabs", () => {
  const editor = readFileSync(new URL("Editor.tsx", srcDir), "utf8")
  const choices = editor.slice(editor.indexOf('className="protocolChoices"'), editor.indexOf('className="protocolTabs"'))
  const label = choices.match(/<label\b[\s\S]*?<\/label>/)?.[0] ?? ""
  assert.match(label, /<input\s+type="checkbox"/)
  assert.match(label, /onChange=\{\(\) => toggleProtocol\(value\)\}/)
  assert.match(label, /protocolLabel\(/)
  assert.doesNotMatch(choices, /<button|onClick=/)
})

test("SlidingSegments renders consistently with role and accessible label", () => {
  const { SlidingSegments } = loadComponent("SlidingSegments.tsx")
  const html = renderToStaticMarkup(
    createElement(
      SlidingSegments,
      { className: "groups", role: "group", "aria-label": "Monitor" },
      createElement("button", { className: "active", type: "button" }, "Overview"),
      createElement("button", { type: "button" }, "Processes"),
    ),
  )
  assert.match(html, /class="segments slidingSegments groups"/)
  assert.match(html, /role="group"/)
  assert.match(html, /aria-label="Monitor"/)
})

test("floating popovers, menus, and notices avoid scroll clipping and stacking occlusion", () => {
  const styleCss = readFileSync(new URL("style.css", srcDir), "utf8")
  const menuBlock = styleCss.match(/\.protocolMenu\s*\{[^}]+\}/)?.[0] ?? ""
  assert.match(menuBlock, /position:\s*fixed;/)
  assert.match(menuBlock, /z-index:\s*120;/)
  const noticeBlock = styleCss.match(/\.notice\s*\{[^}]+\}/)?.[0] ?? ""
  assert.match(noticeBlock, /position:\s*fixed;/)
  assert.match(noticeBlock, /z-index:\s*120;/)
  const toolbar = readFileSync(new URL("WorkspaceToolbar.tsx", srcDir), "utf8")
  assert.match(toolbar, /createPortal\([\s\S]*className="protocolMenu"[\s\S]*document\.body/)
  const editor = readFileSync(new URL("Editor.tsx", srcDir), "utf8")
  assert.match(editor, /popover="manual"[\s\S]*className="protocolPickerMenu"/)
  const editorCss = readFileSync(new URL("Editor.css", srcDir), "utf8")
  assert.match(editorCss, /\.protocolPickerMenu:popover-open\s*\{[^}]*position:\s*fixed;/)
})
