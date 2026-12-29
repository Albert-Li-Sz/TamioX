import { test } from "node:test"
import assert from "node:assert/strict"
import { registerHooks } from "node:module"
import xterm from "@xterm/xterm"
import {
  cancelTerminalKeys,
  handleTerminalKey,
  keyTrigger,
  macKeyboard,
  parseBinding,
  serializeBindings,
  shortcutText,
  trackTerminalPrompts,
  validArgument,
} from "../src/terminalKeyboard.ts"
import { formattedSelection } from "../src/terminalRichText.ts"

function press(term, keybind, code, mods = {}, hooks = {}) {
  const event = {
    type: "keydown",
    code,
    key: code.startsWith("Key") ? code.slice(3).toLowerCase() : code,
    preventDefault() {},
    stopPropagation() {},
    ...mods,
  }
  return handleTerminalKey(term, event, { keybind }, hooks)
}

function terminal(ctx, options = {}) {
  const term = new xterm.Terminal({ allowProposedApi: true, logLevel: "off", ...options })
  ctx.after(() => term.dispose())
  const write = (data) => new Promise((resolve) => term.write(data, resolve))
  return { term, write }
}

test("text decodes Zig escapes, validates UTF-8 and sends line breaks through paste protection", () => {
  assert.equal(shortcutText("\\x17\\t\\u{1f334}\\xe4\\xb8\\xad\\\\"), "\x17\t🌴中\\")
  for (const invalid of ["\\x0", "\\xzz", "\\xff", "\\u{110000}", "\\u{d800}", "\\u{}"]) {
    assert.equal(validArgument("text", invalid), false)
  }
  const calls = []
  const term = { input: (text) => calls.push(text) }
  const hooks = { pasteText: (text) => calls.push(["confirm", text]) }
  const config = "f1=text:\\x17\nf2=text:example\\r\\n"
  press(term, config, "F1", {}, hooks)
  press(term, config, "F2", {}, hooks)
  assert.deepEqual(calls, ["\x17", ["confirm", "example\r\n"]])
})

test("character, physical and keypad navigation bindings stay distinct across layouts", () => {
  const sent = []
  const term = { input: (text) => sent.push(text) }
  const config = [
    "ctrl+physical:KeyY=text:physical",
    "ctrl+z=text:character",
    "ctrl+é=text:accent",
    "ctrl+/=text:slash",
    "numpad_up=text:up",
    "numpad8=text:digit",
    "numpad_begin=text:center",
    "numpad_page_down=text:page",
  ].join("\n")
  for (const [code, key] of [
    ["KeyY", "z"],
    ["KeyZ", "z"],
    ["Digit2", "é"],
    ["Digit7", "/"],
  ]) {
    assert.equal(press(term, config, code, { ctrlKey: true, key }), false)
  }
  for (const [code, key] of [
    ["Numpad8", "ArrowUp"],
    ["Numpad8", "8"],
    ["Numpad5", "Clear"],
    ["Numpad3", "PageDown"],
  ]) {
    assert.equal(press(term, config, code, { location: 3, key }), false)
  }
  assert.deepEqual(sent, ["physical", "character", "accent", "slash", "up", "digit", "center", "page"])
  assert.equal(keyTrigger({ key: "Dead", code: "KeyY" }), "")
  assert.equal(keyTrigger({ key: "é", code: "KeyY", getModifierState: () => true }), "")
})

test("explicit Escape completes a long sequence even after a slow step", (ctx) => {
  ctx.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const sent = []
  const term = { input: (text) => sent.push(text) }
  const config = "f1>f2>f3>f4>f5>escape=text:complete"
  for (const key of ["F1", "F2", "F3", "F4", "F5", "Escape"]) {
    assert.equal(press(term, config, key), false)
    ctx.mock.timers.tick(3000)
  }
  assert.deepEqual(sent, ["complete"])
})

test("cancel and mismatch replay held keys once without replaying unconsumed prefixes", () => {
  const sent = []
  const term = { input: (text) => sent.push(text) }
  const config = "ctrl+k>f1=text:ok\nctrl+k>f2=end_key_sequence\nf4=end_key_sequence\nunconsumed:f3>f5=ignore"
  for (const end of ["F2", "F4", "Escape", "KeyX"]) {
    press(term, config, "KeyK", { ctrlKey: true })
    assert.equal(press(term, config, end), end === "KeyX")
  }
  assert.equal(press(term, config, "F3"), true)
  assert.equal(press(term, config, "Escape"), false)
  press(term, config, "KeyK", { ctrlKey: true })
  cancelTerminalKeys(term)
  assert.equal(press(term, config, "F1"), true)
  assert.deepEqual(sent, Array(4).fill("\x0b"))
})

test("older ambiguous sequences resolve short and long actions without firing after blur", (ctx) => {
  ctx.mock.timers.enable({ apis: ["setTimeout"] })
  const sent = []
  const term = { input: (value) => sent.push(value) }
  const config = "f5=text:short\nf5>f6=text:long"
  press(term, config, "F5")
  ctx.mock.timers.tick(1001)
  press(term, config, "F5")
  press(term, config, "F6")
  press(term, config, "F5")
  assert.equal(press(term, config, "KeyX"), true)
  press(term, config, "F5")
  cancelTerminalKeys(term)
  ctx.mock.timers.tick(2000)
  assert.deepEqual(sent, ["short", "long", "short"])
})

test("a shared prefix is replayed in order when a later step becomes unconsumed", () => {
  const sent = []
  const term = { input: (text) => sent.push(text) }
  const config = "unconsumed:a>b>c=text:ok\na>d=ignore\nperformable:e>f=end_key_sequence"
  for (const letter of ["A", "B", "C", "E", "F"]) {
    if (press(term, config, "Key" + letter)) sent.push(letter.toLowerCase())
  }
  assert.deepEqual(sent, ["a", "b", "ok", "c", "e"])
})

test("cursor_key accepts the pressed arrow and sends application or normal cursor codes", () => {
  const sent = []
  const term = { modes: {}, input: (value) => sent.push(value) }
  const config = "arrow_up=cursor_key\narrow_down=cursor_key\nf4=cursor_key\nf5=cursor_key:right"
  press(term, config, "ArrowUp")
  term.modes.applicationCursorKeysMode = true
  press(term, config, "ArrowDown")
  assert.equal(press(term, config, "F4"), true)
  press(term, config, "F5")
  assert.deepEqual(sent, ["\x1b[A", "\x1bOB", "\x1bOC"])
  assert.equal(validArgument("esc", "a".repeat(2048)), true)
  assert.equal(validArgument("scroll_page_lines", "-2e7"), true)
  assert.equal(validArgument("scroll_to_row", "5000000000"), true)
  assert.equal(validArgument("scroll_page_fractional", "0"), true)
  assert.equal(validArgument("scroll_page_lines", "1.5"), false)
})

test("additional search and snippet actions dispatch without losing empty terms or punctuation", () => {
  const sent = []
  const term = { hasSelection: () => true }
  const hooks = { action: (value) => sent.push(value) }
  const actions = ["search:", "search:a:b=c", "search_selection", "navigate_search:next", "toggle_snippets"]
  const config = actions.map((action, i) => "f" + (i + 1) + "=" + action).join("\n")
  for (let index = 1; index <= actions.length; index++) press(term, config, "F" + index, {}, hooks)
  assert.deepEqual(sent, actions)
  assert.equal(serializeBindings([parseBinding("f1=search:")]), "f1=search:")
})

test("Shift adjustment crosses the selection anchor in both directions and respects wide cells", () => {
  let range
  const selected = []
  const term = {
    cols: 20,
    rows: 5,
    buffer: {
      active: { length: 5, getLine: () => ({ getCell: (x) => ({ getWidth: () => (x === 7 ? 0 : 1) }) }) },
    },
    hasSelection: () => !!range,
    getSelectionPosition: () => range,
    clearSelection: () => {
      range = undefined
      selected.push([])
    },
    select(x, y, n) {
      range = { start: { x, y }, end: { x: x + n, y } }
      selected.push([x, n])
    },
  }
  const move = (key) => press(term, "", key, { shiftKey: true })
  term.select(5, 0, 1)
  for (const key of ["ArrowLeft", "ArrowLeft", "ArrowRight", "ArrowRight", "ArrowRight"]) {
    assert.equal(move(key), false)
  }
  assert.deepEqual(selected, [[5, 1], [], [4, 1], [], [5, 1], [5, 3]])
  cancelTerminalKeys(term)
  term._core = { _selectionService: { _model: { areSelectionValuesReversed: () => true } } }
  move("ArrowLeft")
  assert.deepEqual(selected.at(-1), [4, 4])
  term.clearSelection()
  assert.equal(move("ArrowLeft"), true)
})

test("clear_screen erases the first row and scrollback without sending bytes to the PTY", async (ctx) => {
  const { term, write } = terminal(ctx, { cols: 32, rows: 3 })
  const sent = []
  term.onData((text) => sent.push(text))
  for (const text of ["first row", "one\r\ntwo\r\nthree\r\nlast row"]) {
    await write(text)
    press(term, "f1=clear_screen", "F1")
    await write("")
    const buffer = term.buffer.active
    assert.equal(buffer.baseY, 0)
    assert.equal(buffer.cursorX, 0)
    assert.equal(buffer.cursorY, 0)
    for (let i = 0; i < term.rows; i++) assert.equal(buffer.getLine(i).translateToString(true), "")
  }
  assert.deepEqual(sent, [])
})

test("prompt markers follow xterm scrollback trimming", async (ctx) => {
  const { term, write } = terminal(ctx, { cols: 12, rows: 4, scrollback: 6 })
  const tracker = trackTerminalPrompts(term)
  await write("\x1b]133;A\x07prompt\r\n".repeat(50))
  assert.equal(term.markers.length, 9)
  tracker.dispose()
  assert.equal(term.markers.length, 0)
})

test("copy formats preserve selected text, styles, wrapped lines and escaped HTML", async (ctx) => {
  const { term, write } = terminal(ctx, { cols: 10, rows: 4, theme: { red: "#dc0000" } })
  await write("\x1b[1;31m<&>中\x1b[0m12345Z\r\n\x1b[38;2;1;2;3mend  ")
  term.getSelectionPosition = () => ({ start: { x: 0, y: 0 }, end: { x: 5, y: 2 } })
  const text = "<&>中12345Z\nend"
  const mixed = formattedSelection(term, text, "mixed")
  assert.equal(mixed.text, text)
  assert.match(mixed.html, /font-weight:bold/)
  assert.match(mixed.html, /color:#dc0000/)
  assert.match(mixed.html, /color:#010203/)
  assert.match(mixed.html, /&lt;&amp;&gt;中/)
  assert.equal(mixed.html.includes("<&>"), false)
  assert.equal(formattedSelection(term, text, "html").text, "")
  assert.deepEqual(formattedSelection(term, text, "plain"), { text })
  const vt = formattedSelection(term, text, "vt").text
  assert.equal(vt.replace(/\x1b\[[\d;]+m/g, ""), text)
  assert.match(vt, /\x1b\[0;38;5;1;1m/)
  assert.ok(vt.endsWith("\x1b[0m"))
  assert.equal(formattedSelection(term, "wrong", "mixed"), undefined)
  for (const format of ["plain", "vt", "html", "mixed"]) {
    let requested
    press(
      term,
      "f2=copy_to_clipboard:" + format,
      "F2",
      {},
      {
        copy: (name) => {
          requested = name
        },
      },
    )
    assert.equal(requested, format)
  }
})

test("middle click follows mouse reporting and retains the previous terminal's selection", async (ctx) => {
  // Load only the clipboard adapter with inert IPC. No real clipboard is accessed.
  const loader = registerHooks({
    resolve(specifier, context, next) {
      if (context.parentURL?.endsWith("/terminalCopy.ts")) {
        if (specifier === "./api")
          return {
            url: "data:text/javascript,export const readClipboard=()=>'', writeClipboard=()=>{}, t=x=>x",
            shortCircuit: true,
          }
        if (specifier.startsWith("./")) return next(specifier + ".ts", context)
      }
      return next(specifier, context)
    },
  })
  ctx.after(() => loader.deregister())
  const { terminalClipboard } = await import("../src/terminalCopy.ts")
  const prefs = () => ({
    terminal: {
      "copy-on-select": "true",
      keybind: (macKeyboard ? "super+c" : "ctrl+shift+c") + "=copy_to_clipboard:mixed",
    },
  })
  const { term: source, write: print } = terminal(ctx)
  let onSelectionChange
  Object.defineProperty(source, "onSelectionChange", {
    value(callback) {
      onSelectionChange = callback
      return { dispose() {} }
    },
  })
  source.getSelection = () => "selected"
  source.hasSelection = () => true
  const from = new EventTarget()
  const originating = terminalClipboard(source, from, prefs, {})
  await print("\x1b[1mselected")
  source.getSelectionPosition = () => ({ start: { x: 0, y: 0 }, end: { x: 8, y: 0 } })
  const copied = new Map()
  from.dispatchEvent(
    Object.assign(new Event("copy", { cancelable: true }), {
      clipboardData: { setData: (type, value) => copied.set(type, value) },
    }),
  )
  assert.equal(copied.get("text/plain"), "selected")
  assert.match(copied.get("text/html"), /font-weight:bold/)
  onSelectionChange()
  originating.dispose()
  const { term, write } = terminal(ctx)
  const received = []
  term.paste = (value) => received.push(value)
  term.focus = () => {}
  const root = new EventTarget()
  let off = false
  const destination = terminalClipboard(term, root, prefs, {}, () => off)
  ctx.after(() => destination.dispose())
  await write("\x1b[?1000h")
  assert.equal(destination.canPasteSelection(), true)
  const middle = () =>
    root.dispatchEvent(Object.assign(new Event("mousedown", { cancelable: true }), { button: 1 }))
  assert.equal(middle(), true)
  off = true
  assert.equal(middle(), false)
  term.options.disableStdin = true
  middle()
  assert.deepEqual(received, ["selected"])
})
