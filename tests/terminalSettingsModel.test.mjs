import assert from "node:assert/strict"
import { registerHooks } from "node:module"
import { test } from "node:test"
import { terminalGroups, paletteOverrides } from "../src/terminalCatalog.ts"
import { parseBindings } from "../src/terminalKeyboard.ts"
import { padding, scrollMultipliers } from "../src/terminalRules.ts"
import dictionary from "../src/i18n/term_settings.json" with { type: "json" }

// Resolve the editor's extensionless imports as Vite does in the app.
const hooks = registerHooks({
  resolve(name, context, resolve) {
    if (context.parentURL?.endsWith("/terminalSettingsModel.ts") && name.startsWith("./")) name += ".ts"
    return resolve(name, context)
  },
})
const { settingIssue, validSettingNumber, maxTerminalBytes, recordingConflict, shortcutListIssue, shortcutRow } =
  await import("../src/terminalSettingsModel.ts")
hooks.deregister()

const fields = Object.values(terminalGroups)
  .flat()
  .flatMap((group) => group.fields)
function field(key) {
  return fields.find((item) => item.key === key)
}
function valid(key, value) {
  assert.equal(settingIssue(field(key), value), "", key)
}
function invalid(key, value) {
  const issue = settingIssue(field(key), value)
  assert.ok(issue, key)
  assert.ok(dictionary[issue], issue)
}

test("all four font variants accept named styles and ordered multiline fallback lists", () => {
  for (const suffix of ["", "-bold", "-italic", "-bold-italic"]) {
    const style = "font-style" + suffix
    assert.equal(field(style).control, "style")
    for (const name of ["Book", "ExtraLight", "Condensed", "false"]) valid(style, name)
    invalid(style, 'Name"; color:red')
    const font = "font-family" + suffix
    valid(font, 'JetBrains Mono\n"A,B"\nSymbols [Extra]')
    invalid(font, 'JetBrains Mono\n"Unclosed')
  }
  valid("font-synthetic-style", "bold, no-italic, no-bold-italic")
  invalid("font-synthetic-style", "bold,invalid")
})

test("mapping, feature and axis lists validate every row past the old 128 row limit", () => {
  const maps = Array.from({ length: 600 }, (_, i) => "U+" + i.toString(16) + '= "A,B"').join("\n")
  valid("font-codepoint-map", maps)
  invalid("font-codepoint-map", maps + "\nU+F000-U+E000=Symbols")
  invalid("font-codepoint-map", "U+0041=Foo,Bar")
  valid("font-feature", "+zero\n" + "-liga,".repeat(128) + "cv01=2")
  invalid("font-feature", "-liga,".repeat(128) + "cv0")
  valid("font-variation", "wght=600\n".repeat(130) + "wdth=90")
  invalid("font-variation", "wght=600\nwdth=")
  valid("adjust-cell-width", "-12.12345678%")
  for (const text of ["501%", "-101%", "257", "-257", "1px"]) invalid("adjust-cell-width", text)
})

test("decimal font sizes and byte-precise memory budgets keep their bounds", () => {
  const [min, max] = field("font-size").range
  assert.ok(validSettingNumber("13.25", min, max))
  assert.ok(!validSettingNumber("60.01", min, max))
  assert.equal(maxTerminalBytes, 4294967295)
  for (const key of ["scrollback-limit", "image-storage-limit"]) {
    assert.equal(field(key).control, "memory")
    for (const text of ["0", "1", "1048576", "2147483648", "4294967295"])
      assert.ok(validSettingNumber(text, 0, maxTerminalBytes, true), text)
    for (const text of ["", "-1", "0.1", "4294967296", "Infinity"])
      assert.ok(!validSettingNumber(text, 0, maxTerminalBytes, true), text)
  }
})

test("bulk palette, padding and scroll edits match the rendered values", () => {
  const palette = "0x0f=#123456\n255=red"
  valid("palette", palette)
  assert.deepEqual(
    [...paletteOverrides(palette)],
    [
      [15, "#123456"],
      [255, "#ff0000"],
    ],
  )
  invalid("palette", "15=red\n256=blue")
  invalid("palette", "0=red=green")
  for (const key of ["window-padding-x", "window-padding-y"]) {
    valid(key, "12")
    valid(key, "2,4")
    assert.deepEqual(padding("12", 0), [12, 12])
    assert.deepEqual(padding("2,4", 0), [2, 4])
    invalid(key, "512,513")
    invalid(key, "0,2,4")
  }
  valid("mouse-scroll-multiplier", "1.125")
  assert.deepEqual(scrollMultipliers("1.125"), { precision: 1.125, discrete: 1.125 })
  valid("mouse-scroll-multiplier", "precision:0.01,discrete:10000")
  invalid("mouse-scroll-multiplier", "precision:0.001")
})

test("long text fields keep the vault, title and ENQ safety checks", () => {
  valid("title", "x".repeat(131072))
  invalid("title", "x".repeat(131073))
  invalid("title", "字".repeat(100000))
  invalid("title", "a\u202eb")
  valid("enquiry-response", "x".repeat(4096))
  invalid("enquiry-response", "x".repeat(4097))
  invalid("enquiry-response", "hello\rworld")
})

test("shortcut text and recordings both flag duplicates and prefixes in either order", () => {
  const defaults = new Map()
  for (const [first, second] of [
    ["ctrl+k", "control+k"],
    ["f1", "f1>f4"],
    ["f1>f4", "f1"],
  ]) {
    const raw = first + "=clear_screen\nf10=ignore\nperformable:" + second + "=copy_to_clipboard"
    const issue = shortcutListIssue(raw, defaults)
    assert.equal(issue.line, 3)
    assert.equal(issue.conflict.trigger, first)
    const existing = parseBindings(first + "=clear_screen")
    const next = [...parseBindings(second + "=copy_to_clipboard").keys()][0]
    assert.equal(recordingConflict(next, "", existing).trigger, first)
    assert.equal(recordingConflict(next, first, existing), undefined)
  }
  assert.equal(shortcutListIssue("ctrl+a=ignore\nctrl+key_a=ignore", defaults), undefined)
  assert.equal(shortcutListIssue("f1>f2>f3>f4>escape=ignore", defaults), undefined)
  assert.deepEqual(shortcutListIssue("f1>super+w=ignore", defaults), { line: 1, reserved: true })
  assert.deepEqual(shortcutListIssue("\nf1=no_such_action", defaults), { line: 2 })
})

test("explicit overrides can disable a default prefix anywhere in a shortcut list", () => {
  const defaults = parseBindings("ctrl+k=clear_screen")
  assert.equal(shortcutListIssue("ctrl+k=ignore", defaults), undefined)
  assert.equal(shortcutListIssue("ctrl+k>f1=ignore", defaults).conflict.trigger, "ctrl+k")
  const text = "ctrl+k>f1=ignore\nctrl+k=unbind\nctrl+alt+u=unbind"
  assert.equal(shortcutListIssue(text, defaults), undefined)
  assert.equal(recordingConflict("ctrl+k>f2", "", parseBindings(text)), undefined)
})

test("disabled custom shortcuts remain deletable and disabled defaults remain restorable", () => {
  const custom = parseBindings("ctrl+alt+u=unbind").get("ctrl+alt+u")
  const fallback = parseBindings("ctrl+alt+u=clear_screen").get("ctrl+alt+u")
  assert.deepEqual(shortcutRow(custom, undefined, true), {
    disabled: true,
    displayed: custom,
    canDelete: true,
    canRestore: false,
  })
  assert.deepEqual(shortcutRow(custom, fallback, true), {
    disabled: true,
    displayed: fallback,
    canDelete: false,
    canRestore: true,
  })
})
