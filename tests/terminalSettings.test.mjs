import { test } from "node:test"
import assert from "node:assert/strict"
import {
  terminalGroups,
  terminalDefaults,
  terminalThemes,
  themeNames,
  themePair,
  terminalOpacity,
  resolveTheme,
  setPalette,
  paletteOverrides,
  normalizeColor,
} from "../src/terminalCatalog.ts"
import {
  defaultBindings,
  editBindings,
  effectiveBindings,
  handleTerminalKey,
  keyTrigger,
  macKeyboard,
  parseBinding,
  parseBindings,
  reservedStep,
  reservedStepForPlatform,
  reservedNativeBindings,
  serializeBindings,
  shortcutActions,
  validArgument,
  trackTerminalPrompts,
} from "../src/terminalKeyboard.ts"

test("the seven terminal categories expose the desktop keys once each", () => {
  const counts = Object.fromEntries(
    Object.entries(terminalGroups).map(([name, groups]) => [
      name,
      groups.flatMap((group) => group.fields).length,
    ]),
  )
  assert.deepEqual(counts, { text: 29, colors: 8, cursor: 7, window: 6, input: 10, keyboard: 1, advanced: 5 })
  assert.equal(Object.keys(terminalDefaults).length, 66)
  assert.equal(terminalDefaults["font-size"], "14")
  assert.equal(terminalDefaults["window-padding-x"], "12")
  assert.equal(terminalDefaults["clipboard-paste-protection"], "true")
  assert.equal(terminalDefaults["vt-kam-allowed"], "false")
  for (const { fields } of Object.values(terminalGroups).flat()) {
    for (const { key, initial, range, choices } of fields) {
      assert.match(key, /^[a-z][a-z0-9-]*$/)
      if (range) assert.ok(Number(initial) >= range[0] && Number(initial) <= range[1], key)
      if (choices) assert.ok(Object.hasOwn(choices, initial), key)
    }
  }
})

test("all bundled themes supply their exact surface and ANSI colors offline", () => {
  assert.equal(themeNames.length, 633)
  for (const name of themeNames) {
    const theme = resolveTheme({ theme: name }, false)
    assert.equal(theme.palette.length, 256, name)
    const values = [
      theme.background,
      theme.foreground,
      theme.cursorColor,
      theme.cursorText,
      theme.selectionBackground,
      theme.selectionForeground,
      ...theme.palette.slice(0, 16),
    ]
    assert.deepEqual(values, terminalThemes[name], name)
    for (const value of values) assert.match(value, /^#[a-f0-9]{6}$/i)
    assert.equal(theme.palette[16], "#000000")
    assert.equal(theme.palette[231], "#ffffff")
    assert.equal(theme.palette[255], "#eeeeee")
  }
  assert.deepEqual(resolveTheme({ theme: "__proto__" }, false), resolveTheme({}, false))
})

test("theme sides, sparse palette slots and explicit overrides remain independent", () => {
  const theme = "dark:Dracula, light:3024 Day"
  assert.deepEqual(themePair(theme), { light: "3024 Day", dark: "Dracula" })
  const light = resolveTheme({ theme }, false),
    dark = resolveTheme({ theme }, true)
  assert.equal(light.background, resolveTheme({ theme: "3024 Day" }, false).background)
  assert.equal(dark.background, "#282a36")
  let palette = setPalette("", 255, "#abc123")
  palette = setPalette(palette, 0, "001122")
  assert.equal(palette, "0=#001122\n255=#abc123")
  const overrides = {
    theme,
    palette,
    foreground: "#00AA22",
    "selection-background": "cell-foreground",
    "cursor-text": "cell-background",
  }
  for (const mode of [true, false]) {
    const result = resolveTheme(overrides, mode)
    assert.equal(result.palette[255], "#abc123")
    assert.equal(result.palette[0], "#001122")
    assert.equal(result.foreground, "#00aa22")
    assert.equal(result.selectionBackground, result.foreground)
    assert.equal(result.cursorText, result.background)
    assert.equal(result.palette[1], (mode ? dark : light).palette[1])
  }
  assert.equal(setPalette(palette, 0), "255=#abc123")
  assert.equal(setPalette("255=#abc123", 255), "")
  assert.equal(setPalette("", 256, "#123456"), "")
  assert.equal(paletteOverrides("no=bad,256=#ffffff\n-1=#000000").size, 0)
  assert.equal(
    resolveTheme({ theme, palette: "0=bad", foreground: "url(x)" }, true).foreground,
    dark.foreground,
  )
})

test("light glass only auto-selects a theme without a manual surface color or theme", () => {
  const colors = { theme: "Dracula" }
  assert.equal(terminalOpacity(colors, false, false), 1)
  assert.equal(terminalOpacity(colors, true, true), 0.3)
  assert.equal(terminalOpacity(colors, false, true), 0.3)
  assert.equal(terminalOpacity({ theme: "Apple System Colors Light" }, true, true), 0.3)
  assert.equal(terminalOpacity({ ...colors, "background-opacity": "0" }, false, true), 0)
  assert.equal(terminalOpacity({ ...colors, "background-opacity": "0.5" }, true, false), 0.5)
  assert.equal(resolveTheme({ foreground: "#221122" }, false, true).background, terminalDefaults.background)
  assert.deepEqual(
    resolveTheme({ background: "#101010" }, false, true),
    resolveTheme({ background: "#101010" }, false),
  )
  assert.deepEqual(resolveTheme({}, false, true), resolveTheme({ theme: "Apple System Colors Light" }, false))
  assert.deepEqual(resolveTheme(colors, false, true), resolveTheme(colors, false))
})

test("X11 names and binary, octal and hex palette slots resolve offline", () => {
  assert.equal(normalizeColor(" Green "), "#00ff00")
  assert.equal(normalizeColor("gray50"), "#7f7f7f")
  assert.equal(normalizeColor("Light Goldenrod Yellow"), "#fafad2")
  assert.equal(normalizeColor("constructor"), undefined)
  assert.equal(normalizeColor("url(font)"), undefined)
  const theme = resolveTheme(
    {
      background: "black",
      foreground: "Ivory",
      "cursor-text": "red",
      "selection-foreground": "DarkSlateGray",
      "bold-color": "grey100",
      palette: "0xff = red,0b10=green,0o11=blue,0o99=white,0x100=red,3=blue=red",
    },
    false,
  )
  assert.equal(theme.background, "#000000")
  assert.equal(theme.foreground, "#fffff0")
  assert.equal(theme.cursorText, "#ff0000")
  assert.equal(theme.selectionForeground, "#2f4f4f")
  assert.equal(theme.boldColor, "#ffffff")
  assert.equal(theme.palette[255], "#ff0000")
  assert.equal(theme.palette[2], "#00ff00")
  assert.equal(theme.palette[9], "#0000ff")
  assert.equal(paletteOverrides("0o99=white,0x100=red,3=blue=red,1e2=cyan").size, 0)
})

test("shortcut parsing normalizes physical keys and preserves delimiters in arguments", () => {
  const lines = [
    "shift+cmd+KeyA=ignore",
    "super+shift+a=text:x=y:z",
    "ctrl+key_b>arrow_up=scroll_page_lines:-3",
  ]
  const bindings = parseBindings(lines.join("\n"))
  assert.equal(bindings.size, 3)
  assert.equal(bindings.get("shift+super+key_a").action, "ignore")
  assert.equal(bindings.get("shift+super+a").argument, "x=y:z")
  assert.equal(bindings.get("ctrl+key_b>arrow_up").argument, "-3")
  assert.deepEqual(parseBindings(serializeBindings(bindings.values())), bindings)
  assert.equal(parseBindings("cmd+k=unknown\nsuper+x=scroll_to_row:-1\nctrl+b=constructor").size, 0)
  assert.equal(defaultBindings(true).get("alt+super+s").action, "toggle_snippets")
  assert.equal(defaultBindings(false).get("ctrl+alt+s").action, "toggle_snippets")
  assert.equal(defaultBindings(false).get("ctrl+c")?.action, "copy_to_clipboard")
  assert.equal(effectiveBindings("ctrl+shift+c=unbind").get("ctrl+shift+c").action, "unbind")
  const swapped = { key: "z", code: "KeyY", altKey: true, ctrlKey: true }
  assert.equal(keyTrigger(swapped), "ctrl+alt+z")
  assert.equal(keyTrigger(swapped, true), "ctrl+alt+key_y")
  assert.equal(keyTrigger({ key: "Process", code: "KeyA", isComposing: true }), "")
})

test("the shortcut editor only accepts well-formed single-line arguments", () => {
  for (const [name, spec] of Object.entries(shortcutActions)) {
    const example = spec.initial === "" ? "sample" : (spec.initial ?? "")
    assert.equal(validArgument(name, example), true, name)
    assert.equal(validArgument(name, example + "\n"), false, name)
  }
  assert.equal(validArgument("text", "hello\rworld"), false)
  assert.equal(validArgument("text", "hello\u2028world"), false)
  assert.equal(validArgument("text", "\x1b[5m"), false)
  assert.equal(validArgument("set_font_size", "-1"), false)
  assert.equal(validArgument("set_font_size", "17.5"), true)
  assert.equal(validArgument("csi", "1;5C"), true)
  assert.equal(validArgument("csi", "1;5"), false)
  assert.equal(validArgument("jump_to_prompt", "1.5"), false)
})

test("keybind prefixes round-trip in order without changing the physical identity", () => {
  const raw = [
    "ctrl+c=ignore",
    "keybind = unconsumed:performable: control + physical:KeyC = copy_to_clipboard",
    "performable:opt+KeyK>numpad_3=text:x:y=z ",
    "unconsumed:cmd++=increase_font_size:1",
  ].join("\r\n")
  const bindings = parseBindings(raw)
  assert.equal(bindings.size, 4)
  assert.equal(bindings.get("ctrl+c").action, "ignore")
  assert.deepEqual(bindings.get("ctrl+key_c"), {
    trigger: "ctrl+key_c",
    action: "copy_to_clipboard",
    argument: "",
    prefixes: ["unconsumed", "performable"],
  })
  assert.equal(
    serializeBindings(bindings.values()),
    [
      "ctrl+c=ignore",
      "unconsumed:performable:ctrl+key_c=copy_to_clipboard",
      "performable:alt+key_k>numpad3=text:x:y=z ",
      "unconsumed:shift+super+equal=increase_font_size:1",
    ].join("\n"),
  )
  assert.deepEqual(parseBindings(serializeBindings(bindings.values())), bindings)
  assert.deepEqual(
    reservedNativeBindings({
      keybind: "performable:super+f=start_search\nunconsumed:super+0=reset_font_size",
    }),
    { find: true, zoom: true },
  )
  for (const raw of [
    "all:ctrl+c=ignore",
    "performable:global:f4=ignore",
    "unknown:ctrl+x=ignore",
    "ctrl+oops=ignore",
    "ctrl+ctrl+x=ignore",
    "performable:=ignore",
    "ctrl+a=constructor",
  ]) {
    assert.equal(parseBinding(raw), undefined, raw)
  }
})

test("recording a shortcut leaves unrelated raw lines and prefix order intact", () => {
  const other = "keybind = unconsumed:performable:control+physical:KeyC = copy_to_clipboard"
  const previous = "performable:ctrl+b=ignore\n" + other + "\n\nctrl+b=text:i=j"
  const next = editBindings(previous, new Map([["ctrl+b", parseBinding("unconsumed:ctrl+b=text:sample")]]))
  assert.equal(next, "unconsumed:ctrl+b=text:sample\n" + other + "\n")
  assert.equal(editBindings(next, new Map([["ctrl+b", undefined]])), other + "\n")
  assert.equal(editBindings("", new Map([["f1", parseBinding("f1=ignore")]])), "f1=ignore")
  assert.equal(
    editBindings(
      next,
      new Map([
        ["ctrl+b", undefined],
        ["ctrl+key_c", undefined],
      ]),
    ),
    "",
  )
})

test("desktop defaults keep the original editing keys and preserve Shift navigation without a selection", () => {
  const mac = defaultBindings(true)
  assert.equal(mac.size, 32)
  assert.equal(mac.get("super+k").action, "clear_screen")
  assert.equal(mac.get("shift+super+v").action, "paste_from_selection")
  assert.equal(mac.get("super+arrow_up").argument, "-1")
  assert.equal(mac.get("super+page_down").action, "scroll_page_down")
  const sent = []
  const term = { input: (data) => sent.push(data), hasSelection: () => false }
  const config = { keybind: serializeBindings(mac.values()) }
  for (const code of ["ArrowLeft", "ArrowRight", "Backspace"]) {
    assert.equal(handleTerminalKey(term, key(code, { metaKey: true }), config, {}), false)
  }
  assert.deepEqual(sent, ["\x01", "\x05", "\x15"])
  assert.equal(handleTerminalKey(term, key("ArrowUp", { shiftKey: true }), config, {}), true)
})

test("global application and native menu shortcuts stay available in an active terminal", () => {
  for (const trigger of ["super+1", "shift+super+t", "super+key_w", "ctrl+super+s", "super+digit_1"]) {
    assert.equal(reservedStep(trigger), true, trigger)
  }
  for (const trigger of ["ctrl+shift+w", "ctrl+shift+comma", "ctrl+shift+digit_2", "ctrl+alt+shift+t"]) {
    assert.equal(reservedStepForPlatform(trigger, true), false, trigger)
    assert.equal(reservedStepForPlatform(trigger, false), true, trigger)
    assert.equal(reservedStep(trigger), !macKeyboard, trigger)
  }
  for (const platform of [true, false]) {
    for (const trigger of defaultBindings(platform).keys()) {
      assert.equal(reservedStep(trigger), false, trigger)
    }
  }
})

test("native accelerators are released only for remapped terminal keys", () => {
  assert.deepEqual(reservedNativeBindings({}), { find: false, zoom: false })
  assert.deepEqual(reservedNativeBindings({ keybind: "super+f=start_search\nsuper+0=reset_font_size" }), {
    find: false,
    zoom: false,
  })
  assert.deepEqual(reservedNativeBindings({ keybind: "super+f=unbind\nsuper+0=select_all" }), {
    find: true,
    zoom: true,
  })
  assert.deepEqual(reservedNativeBindings({ keybind: "cmd+KeyF>f2=ignore" }), { find: true, zoom: false })
  assert.deepEqual(reservedNativeBindings({ keybind: "super+f8=text:sample\nsuper+0=clear_screen" }), {
    find: false,
    zoom: true,
  })
})

function key(code, mods = {}) {
  return {
    type: "keydown",
    code,
    key: code.startsWith("Key") ? code.slice(3).toLowerCase() : code,
    preventDefault() {
      this.prevented = true
    },
    stopPropagation() {
      this.stopped = true
    },
    ...mods,
  }
}

test("conditional bindings leave unusable shortcuts to the shell and pass-through bindings run once", () => {
  let selected = false,
    available = false
  const calls = []
  const term = {
    hasSelection: () => selected,
    options: { disableStdin: false },
    input: (data) => calls.push(data),
  }
  const hooks = {
    copy: () => calls.push("copy"),
    copyLink: () => calls.push("link"),
    copyTitle: () => calls.push("title"),
    pasteSelection: () => calls.push("paste"),
    canCopyLink: () => available,
    canCopyTitle: () => available,
    canPasteSelection: () => available,
    action: () => false,
  }
  const prefs = {
    keybind: [
      "performable:ctrl+c=copy_to_clipboard",
      "performable:ctrl+v=paste_from_selection",
      "performable:ctrl+u=copy_url_to_clipboard",
      "performable:ctrl+t=copy_title_to_clipboard",
      "performable:ctrl+j=end_search",
      "unconsumed:ctrl+l=text:once",
      "unconsumed:performable:ctrl+b=copy_to_clipboard",
      "performable:ctrl+k=text:sample",
      "unconsumed:ctrl+super+s=text:never",
      "ctrl+q=copy_to_clipboard",
    ].join("\n"),
  }
  function dispatch(code, through, metaKey = false) {
    const event = key("Key" + code, { ctrlKey: true, metaKey })
    assert.equal(handleTerminalKey(term, event, prefs, hooks), through, code)
    assert.equal(!!event.prevented, !through && !metaKey, code)
    assert.equal(!!event.stopped, !through && !metaKey, code)
  }
  for (const code of ["C", "V", "U", "T", "B", "J"]) dispatch(code, true)
  dispatch("S", false, true)
  term.options.disableStdin = true
  dispatch("K", true)
  assert.deepEqual(calls, [])
  term.options.disableStdin = false
  dispatch("Q", false)
  dispatch("L", true)
  selected = available = true
  for (const code of ["C", "V", "U", "T", "K"]) dispatch(code, false)
  dispatch("B", true)
  assert.deepEqual(calls, ["copy", "once", "copy", "paste", "link", "title", "sample", "copy"])
})

test("prefixed sequences pass through each key unless a consuming sequence shares that step", () => {
  const sent = []
  const term = { hasSelection: () => false, input: (data) => sent.push(data), options: {} }
  const prefs = {
    keybind: [
      "unconsumed:ctrl+k>f8=text:first",
      "performable:ctrl+k>f9=copy_to_clipboard",
      "performable:ctrl+b>f7=copy_to_clipboard",
      "unconsumed:ctrl+h>f8=text:second",
      "ctrl+h>f7=text:third",
      "unconsumed:ctrl+e>ctrl+super+s=text:never",
    ].join("\n"),
  }
  const press = (code) => handleTerminalKey(term, key(code, { ctrlKey: code.startsWith("Key") }), prefs, {})
  assert.equal(press("KeyK"), true)
  assert.equal(press("F8"), true)
  assert.equal(press("KeyB"), true)
  assert.equal(press("F7"), true)
  assert.equal(press("KeyH"), false)
  assert.equal(press("F8"), true)
  assert.equal(press("KeyH"), false)
  assert.equal(press("F7"), false)
  assert.equal(press("KeyE"), true)
  assert.deepEqual(sent, ["first", "\x08", "second", "third"])
})

test("local shortcut dispatch preserves shell and window keys and scopes sequences per session", () => {
  const events = []
  const hooks = { action: (name) => events.push(name) }
  const term = { input: (data) => events.push(data), scrollLines: (n) => events.push(n) }
  const prefs = {
    keybind: "ctrl+k>f8=scroll_page_lines:-4\nctrl+y=text:abc\nctrl+h=csi:1;5C\nctrl+m=set_font_size:19",
  }
  const dispatch = (event, session = term) => handleTerminalKey(session, event, prefs, hooks)
  for (const name of ["W", "T", "N", "C", "Z"]) {
    const e = key("Key" + name, { ctrlKey: true })
    assert.equal(dispatch(e), true)
    assert.equal(e.prevented, undefined)
  }
  const windowKey = key("KeyW", { metaKey: true })
  assert.equal(dispatch(windowKey), false)
  assert.equal(windowKey.stopped, undefined)
  const prefix = key("KeyK", { ctrlKey: true })
  assert.equal(dispatch(prefix), false)
  assert.ok(prefix.prevented && prefix.stopped)
  assert.equal(dispatch(key("F8"), {}), true)
  assert.equal(dispatch(key("F8")), false)
  dispatch(key("KeyK", { ctrlKey: true }))
  assert.equal(dispatch(key("Escape")), false)
  assert.equal(dispatch(key("F8")), true)
  for (const c of ["Y", "H", "M"]) {
    assert.equal(dispatch(key("Key" + c, { ctrlKey: true })), false)
    assert.equal(dispatch(key("Key" + c, { type: "keyup", ctrlKey: true })), true)
  }
  assert.deepEqual(events, [-4, "\x0b", "abc", "\x1b[1;5C", "set_font_size:19"])
})

test("prompt jumps retain one OSC marker per scrollback line and ignore the alternate screen", () => {
  const callbacks = new Map()
  const active = { type: "normal", baseY: 0, cursorY: 4, viewportY: 9 }
  const seen = []
  let markers = 0
  const term = {
    buffer: { active },
    parser: {
      registerOscHandler(id, cb) {
        callbacks.set(id, cb)
        return { dispose: () => callbacks.delete(id) }
      },
    },
    registerMarker() {
      markers++
      return {
        line: active.cursorY,
        isDisposed: false,
        dispose() {
          this.isDisposed = true
          markers--
        },
      }
    },
    scrollToLine(n) {
      seen.push(n)
    },
  }
  const guard = trackTerminalPrompts(term)
  assert.equal(callbacks.get(133)("A"), false)
  callbacks.get(633)("A")
  assert.equal(markers, 1)
  active.type = "alternate"
  active.cursorY = 6
  callbacks.get(133)("A")
  active.type = "normal"
  active.cursorY = 15
  callbacks.get(633)("A;cl=m")
  const config = { keybind: "f5=jump_to_prompt:-1\nf6=jump_to_prompt:1" }
  for (const code of ["F5", "F6"]) handleTerminalKey(term, key(code), config, {})
  assert.deepEqual(seen, [4, 15])
  for (let i = 0; i < 1200; i++) {
    active.cursorY = i
    callbacks.get(133)("A")
  }
  assert.equal(markers, 1200)
  active.viewportY = 1199
  handleTerminalKey(term, key("F5"), { keybind: "f5=jump_to_prompt:-1199" }, {})
  assert.equal(seen.at(-1), 0)
  guard.dispose()
  assert.equal(markers, 0)
  assert.equal(callbacks.size, 0)
})

test("Ctrl+C copies a selection without sending an interrupt and still stops a command without a selection", async () => {
  const original = Object.getOwnPropertyDescriptor(globalThis, "navigator")
  try {
    for (const platform of ["Win32", "Linux", "MacIntel"]) {
      Object.defineProperty(globalThis, "navigator", { value: { platform }, configurable: true })
      const { handleTerminalKey } = await import("../src/terminalKeyboard.ts?" + platform)
      let selected = true
      let copied = 0
      const term = { hasSelection: () => selected }
      function press(mods, keybind = "") {
        const event = key("KeyC", mods)
        const pass = handleTerminalKey(term, event, { keybind }, { copy: () => copied++ })
        assert.equal(!event.prevented, pass)
        return pass
      }
      const mac = platform === "MacIntel"
      const copy = mac ? { metaKey: true } : { ctrlKey: true }
      assert.equal(press(copy), false, platform)
      assert.equal(copied, 1)
      selected = false
      if (!mac) assert.equal(press({ ...copy, repeat: true }), false, "auto-repeat must not interrupt")
      assert.equal(press({ ctrlKey: true }), true)
      selected = true
      assert.equal(press({ ctrlKey: true }, "ctrl+c=unbind"), true)
      assert.equal(press(mac ? copy : { ctrlKey: true, shiftKey: true }), false)
      assert.equal(copied, 2)
    }
  } finally {
    if (original) Object.defineProperty(globalThis, "navigator", original)
    else delete globalThis.navigator
  }
})

test("Ctrl+V pastes once on Windows, respects overrides and leaves Unix literal input alone", async () => {
  const original = Object.getOwnPropertyDescriptor(globalThis, "navigator")
  try {
    for (const platform of ["Win32", "Linux", "MacIntel"]) {
      Object.defineProperty(globalThis, "navigator", { value: { platform }, configurable: true })
      const { handleTerminalKey } = await import("../src/terminalKeyboard.ts?paste=" + platform)
      const term = { options: { disableStdin: false } }
      let reads = 0
      const press = (event, keybind = "") => {
        const through = handleTerminalKey(term, event, { keybind }, { paste: () => reads++ })
        assert.equal(!!event.prevented, !through)
        assert.equal(!!event.stopped, !through)
        return through
      }
      const ctrlV = () => key("KeyV", { ctrlKey: true })
      const windows = platform === "Win32"
      assert.equal(press(ctrlV()), !windows, platform)
      assert.equal(reads, windows ? 1 : 0)
      assert.equal(press({ ...ctrlV(), type: "keyup" }), true)
      assert.equal(press(ctrlV(), "ctrl+v=unbind"), true)
      assert.equal(press(ctrlV(), "ctrl+key_v=ignore"), false)
      assert.equal(reads, windows ? 1 : 0)
      const paste = platform === "MacIntel" ? { metaKey: true } : { ctrlKey: true, shiftKey: true }
      assert.equal(press(key("KeyV", paste)), false)
      assert.equal(reads, windows ? 2 : 1)
      if (windows) {
        assert.equal(press(key("Insert", { shiftKey: true })), false)
        assert.equal(reads, 3)
      }
    }
  } finally {
    if (original) Object.defineProperty(globalThis, "navigator", original)
    else delete globalThis.navigator
  }
})
