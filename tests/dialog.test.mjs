import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { createRequire } from "node:module"
import { test } from "node:test"
import ts from "typescript"

// Exercise the dialog's handlers with native backdrop hit testing: both
// outside clicks and clicks on the dialog padding target the dialog node.
const require = createRequire(import.meta.url)
const source = readFileSync(new URL("../src/EditorFrame.tsx", import.meta.url), "utf8")
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
})
const frame = {}
new Function("exports", "require", outputText)(frame, (name) => {
  if (name === "react") return { useRef: (current) => ({ current }), useEffect() {} }
  if (name === "./api") return { t: (key) => key }
  if (name.startsWith(".")) return {}
  return require(name)
})

test("only a primary click starting and ending outside a dismissible dialog closes it", () => {
  const dialog = { getBoundingClientRect: () => ({ left: 50, top: 50, right: 500, bottom: 300 }) }
  const outside = { target: dialog, currentTarget: dialog, isPrimary: true, button: 0, clientX: 30, clientY: 80 }
  const inside = { ...outside, clientX: 60 }
  let closed = 0
  const options = { title: "Command palette", close: () => closed++ }
  const ordinary = frame.Modal(options).props
  ordinary.onPointerDownCapture(outside)
  ordinary.onClick(outside)
  const panel = frame.Modal({ ...options, dismissOnBackdrop: true }).props
  for (const [down, up] of [
    [inside, inside], [inside, outside], [outside, inside],
    [{ ...outside, button: 2 }, outside], [{ ...outside, target: {} }, outside],
  ]) {
    panel.onPointerDownCapture(down)
    panel.onClick(up)
  }
  panel.onPointerDownCapture(outside)
  panel.onPointerCancel()
  panel.onClick(outside)
  assert.equal(closed, 0)
  panel.onPointerDownCapture(outside)
  panel.onClick(outside)
  assert.equal(closed, 1)
})
