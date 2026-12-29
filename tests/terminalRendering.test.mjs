import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { test } from "node:test"
import xterm from "@xterm/xterm"
import { UnicodeGraphemesAddon } from "@xterm/addon-unicode-graphemes"
import { cellPair, mappedFonts, splitCellRuns } from "../src/terminalCells.ts"
import { resolveTheme } from "../src/terminalCatalog.ts"
import { hollowCursor, terminalProtocols } from "../src/terminalProtocols.ts"
import {
  cellMetrics,
  fallbackFonts,
  fontNames,
  fontRanges,
  fontStyle,
  lineBytes,
  linkModifier,
  localFaceSources,
  scrollbackLines,
  terminalScrollback,
  thickenFace,
  validFontNames,
  wheelClassifier,
} from "../src/terminalRules.ts"

function terminal(ctx, options = {}) {
  const term = new xterm.Terminal({ allowProposedApi: true, logLevel: "off", ...options })
  term.loadAddon(new UnicodeGraphemesAddon())
  const protocols = terminalProtocols(term)
  protocols.update({})
  ctx.after(() => {
    protocols.dispose()
    term.dispose()
  })
  const write = (text) => new Promise((resolve) => term.write(text, resolve))
  return { term, protocols, write }
}

test("bundled regular and italic variable faces lead the fallback list", () => {
  assert.match(fallbackFonts, /^"JetBrains Mono",/)
  for (const suffix of ["", "-Italic"]) {
    const font = readFileSync(new URL("../src/fonts/JetBrainsMono" + suffix + ".ttf", import.meta.url))
    assert.equal(font.readUInt32BE(), 0x00010000)
    assert.ok(font.includes("fvar"))
  }
})

test("named faces retain their family and style while CSS declarations stay inert", () => {
  const names = ['"A,B"', "Font [VF]", "O'Brien", "N".repeat(150), ...Array.from({ length: 30 }, (_, i) => "Face" + i)]
  assert.ok(validFontNames(names.join(", ")))
  assert.deepEqual(fontNames(names.join(", ")), names.map((name, i) => i ? '"' + name + '"' : name))
  for (const invalid of ['"A,B', "A,,B", 'x";background:url(x)', "x\\", "Foo{}"]) {
    assert.equal(validFontNames(invalid), false, invalid)
  }
  assert.equal(localFaceSources('"Family Name"', "Book Display"), 'local("Family Name Book Display"),local("FamilyName-BookDisplay")')
  assert.equal(localFaceSources('"Family Name"', 'Bold");src:url(//example.invalid)'), "")
  assert.equal(fontStyle({ "font-style": "ExtraLight" }, "").weight, 200)
  assert.equal(fontStyle({ "font-style": "Light" }, "").weight, 300)
  const variant = fontStyle({ "font-style-bold-italic": "UltraBold Oblique" }, "bold-italic")
  assert.equal(variant.weight, 800)
  assert.equal(variant.style, "italic")
})

test("cell offsets, baselines and line positions use the corresponding font metrics", () => {
  const font = { width: 10, ascent: 16, descent: 4, xHeight: 9, capHeight: 11 }
  const metrics = (offset) => cellMetrics({
    "adjust-cell-height": offset,
    "adjust-cell-width": offset,
    "adjust-font-baseline": "75%",
  }, 14, font, 2)
  assert.deepEqual([metrics("-80%").cellWidth, metrics("-90%").cellWidth], [2, 1])
  assert.deepEqual([metrics("-80%").cellHeight, metrics("-90%").cellHeight], [4, 2])
  assert.equal(metrics("100%").baselineShift, 3)
  assert.equal(cellMetrics({ "adjust-font-baseline": "15" }, 14, font, 2).baseline, 1)
  const natural = cellMetrics({ "font-family": "Custom" }, 14, font, 2)
  assert.equal(natural.positions.strikethrough, 11)
  assert.equal(natural.positions.overline, 3)
  assert.ok(natural.positions.underline > natural.baseline)
  const bundled = cellMetrics({}, 28, font, 2)
  assert.equal(bundled.thickness, 28 * 0.05)
  assert.equal(bundled.positions.strikethrough, 16 - 28 * 0.32)
  assert.equal(bundled.positions.underline, 16 + 28 * 0.155)
})

test("font thickening uses the bundled weight axis without overriding explicit variations", () => {
  const settings = { "font-thicken": "true" }
  assert.deepEqual(thickenFace(settings, [], 400, "normal"), { weight: 500, stroke: "0px" })
  assert.equal(thickenFace({ ...settings, "font-thicken-strength": "0" }, [], 400, "normal").weight, 410)
  assert.match(thickenFace(settings, [], 400, '"wght" 300').stroke, /em$/)
  assert.match(thickenFace(settings, ['"Local Font"'], 400, "normal").stroke, /em$/)
})

test("merged selections preserve ANSI, RGB, inverse, bold and wide character colors", async (ctx) => {
  const { term, write } = terminal(ctx)
  const settings = {
    "selection-foreground": "cell-background",
    "selection-background": "cell-foreground",
    "bold-color": "#fefefe",
  }
  const colors = resolveTheme(settings, true)
  const text = "a中bcd"
  await write("\x1b[31;44ma\x1b[32m中\x1b[38;2;1;2;3mb\x1b[7mc\x1b[0;1;48;2;5;6;7md")
  const line = term.buffer.active.getLine(0)
  const { runs, column } = splitCellRuns(line, 0, text, true, colors, settings)
  assert.equal(column, 6)
  assert.deepEqual(runs.map(({ value, text, fill, columns }) => [value, text, fill, columns]), [
    ["a", colors.palette[4], colors.palette[1], 1],
    ["中", colors.palette[4], colors.palette[2], 2],
    ["b", colors.palette[4], "#010203", 1],
    ["c", "#010203", colors.palette[4], 1],
    ["d", "#050607", "#fefefe", 1],
  ])
  await write("\x1b[0;7me")
  assert.equal(cellPair(line.getCell(6), colors, settings).fill, colors.background)
})

test("Unicode family mapping handles combined glyphs without uncovering concealed text", async (ctx) => {
  const { term, write } = terminal(ctx)
  const map = mappedFonts(fontRanges("U+0061-U+007A=Letter Family\nU+4E00-9FFF=Ideographic Family"))
  await write("a\u0301中\x1b[8mz")
  const result = splitCellRuns(term.buffer.active.getLine(0), 0, "a\u0301中 ", false, resolveTheme({}, true), {}, map)
  assert.deepEqual(result.runs.map(({ value, family }) => [value, family]), [
    ["a\u0301", '"Letter Family"'], ["中", '"Ideographic Family"'], [" ", ""],
  ])
  assert.equal(result.column, 4)
})

test("DEC 12 follows the program only on request and preserves adjacent modes", async (ctx) => {
  const { term, protocols, write } = terminal(ctx)
  await write("\x1b[?12l\x1b[?2004;12;12;1h\x1b[?12;1l")
  assert.equal(term.options.cursorBlink, true)
  assert.equal(term.modes.bracketedPasteMode, true)
  assert.equal(term.modes.applicationCursorKeysMode, false)
  protocols.update({ "cursor-style-blink": "false" })
  await write("\x1b[?1;12;2027h")
  assert.equal(term.options.cursorBlink, false)
  assert.equal(term.modes.applicationCursorKeysMode, true)
  assert.equal(term.unicode.activeVersion, "15-graphemes")
  protocols.update({ "cursor-style-blink": "" })
  await write("\x1b[?12h")
  assert.equal(term.options.cursorBlink, true)
  await write("\x1b[?12;2004l")
  assert.equal(term.options.cursorBlink, false)
  assert.equal(term.modes.bracketedPasteMode, false)
})

test("DECSCUSR can replace a hollow default with a solid block until reset", async (ctx) => {
  const { term, write } = terminal(ctx)
  const config = { "cursor-style": "block_hollow" }
  assert.equal(hollowCursor(term, config), true)
  await write("\x1b[2 q")
  assert.equal(hollowCursor(term, config), false)
  await write("\x1b[0 q")
  assert.equal(hollowCursor(term, config), true)
})

test("Alt-click needs a primary-screen OSC 133 prompt and stops at execution", async (ctx) => {
  const { term, write, protocols } = terminal(ctx)
  assert.equal(term.options.altClickMovesCursor, false)
  await write("\x1b]633;A\x07")
  assert.equal(term.options.altClickMovesCursor, false)
  await write("\x1b]133;B\x07")
  assert.equal(term.options.altClickMovesCursor, true)
  await write("\x1b[?1049h")
  assert.equal(term.options.altClickMovesCursor, false)
  await write("\x1b[?1049l\x1b]133;C\x07")
  assert.equal(term.options.altClickMovesCursor, false)
  protocols.update({ "cursor-click-to-move": "false" })
  await write("\x1b]133;A\x07")
  assert.equal(term.options.altClickMovesCursor, false)
})

test("trackpad momentum keeps its multiplier and link modifiers follow the platform", () => {
  const classify = wheelClassifier()
  const sample = { deltaMode: 0, deltaX: 0, deltaY: 2, timeStamp: 10 }
  assert.equal(classify(sample), true)
  assert.equal(classify({ ...sample, deltaY: 120, wheelDeltaY: -120, timeStamp: 45 }), true)
  assert.equal(classify({ ...sample, deltaY: 20, wheelDeltaY: -120, timeStamp: 300 }), false)
  assert.equal(classify({ ...sample, deltaMode: 1, timeStamp: 1000 }), false)
  assert.equal(classify({ ...sample, deltaY: 250, hasPreciseScrollingDeltas: true }), true)
  for (const mac of [true, false]) {
    assert.equal(linkModifier({ ctrlKey: !mac, metaKey: mac }, mac), true)
    assert.equal(linkModifier({ ctrlKey: mac, metaKey: !mac }, mac), false)
  }
})

test("scrollback charges actual line payload and trims the oldest row before the screen", async (ctx) => {
  const { term, write } = terminal(ctx, { rows: 2, cols: 10 })
  const budget = terminalScrollback(term)
  ctx.after(() => budget.dispose())
  budget.resize("480")
  assert.equal(scrollbackLines("480", 10, 2), 2)
  await write("A\r\nB\u0301\r\nC\r\nD")
  const normal = term.buffer.normal
  assert.equal(normal.baseY, 1)
  assert.equal(normal.getLine(0).translateToString(true), "B\u0301")
  assert.equal(lineBytes(normal.getLine(0)), 124)
  assert.equal(lineBytes(normal.getLine(1)), 120)
  await write("\r\nE\r\nF\r\nG")
  assert.equal(normal.baseY, 2)
  assert.equal(normal.getLine(0).translateToString(true), "D")
  assert.equal(normal.getLine(normal.baseY + 1).translateToString(true), "G")
  assert.equal(term.options.scrollback, 2)
  budget.resize("0")
  assert.equal(normal.baseY, 0)
  assert.equal(normal.getLine(1).translateToString(true), "G")
})

test("long fixed titles and ENQ text survive without control characters or response floods", async (ctx) => {
  const { term, protocols, write } = terminal(ctx)
  const data = []
  term.onData((line) => data.push(line))
  protocols.update({ title: "T".repeat(800) + "\u202e", "enquiry-response": "A".repeat(4096) + "\n" })
  assert.equal(protocols.title(), "T".repeat(800))
  await write("\x05".repeat(100))
  assert.equal(data[0], "A".repeat(4096))
  assert.ok(data.length < 10)
})
