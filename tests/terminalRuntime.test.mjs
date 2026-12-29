import { test } from "node:test"
import assert from "node:assert/strict"
import xterm from "@xterm/xterm"
import { UnicodeGraphemesAddon } from "@xterm/addon-unicode-graphemes"
import {
  adjustment,
  copyText,
  decodeClipboardWrite,
  fitPadding,
  fontNames,
  fontRanges,
  fontStyle,
  httpLink,
  limit,
  needsPasteConfirmation,
  openType,
  padding,
  pastePreview,
  scrollbackLines,
  scrollMultipliers,
} from "../src/terminalRules.ts"
import { terminalProtocols } from "../src/terminalProtocols.ts"

test("terminal font names, glyph ranges and OpenType settings accept only local font declarations", () => {
  assert.deepEqual(fontNames('Menlo, "Source Code Pro", 等距更纱黑体 SC'), [
    '"Menlo"',
    '"Source Code Pro"',
    '"等距更纱黑体 SC"',
  ])
  assert.deepEqual(fontNames('x"; } body{display:none'), [])
  assert.deepEqual(fontRanges("U+e000-U+e100,U+2500=Icons\nU+110000=Invalid\nU+1F600-1F610=Emoji"), [
    { family: '"Icons"', range: "U+e000-e100, U+2500" },
    { family: '"Emoji"', range: "U+1F600-1F610" },
  ])
  assert.deepEqual(fontRanges("U+f010-U+0001=Foo\nU+8000=bad);url(https://example.invalid)"), [])
  assert.equal(
    openType("liga, -calt, +dlig, zero on, ss01 off, ss02=3"),
    '"liga" 1, "calt" 0, "dlig" 1, "zero" 1, "ss01" 0, "ss02" 3',
  )
  assert.equal(openType("wght=620,slnt=-5.5\nwdth=99", true), '"wght" 620, "slnt" -5.5, "wdth" 99')
  assert.equal(openType("wght=NaN,xyz=45", true), "normal")
})

test("font styles, synthetic faces and variation axes are applied independently", () => {
  const settings = {
    "font-family-bold": "Alternate",
    "font-style-bold": "semibold",
    "font-style-italic": "false",
    "font-synthetic-style": "no-bold-italic,no-bold",
    "font-variation": "wght=455",
    "font-variation-bold": "wght=615",
  }
  assert.deepEqual(fontStyle(settings, "bold"), {
    family: ['"Alternate"'],
    weight: 600,
    style: "normal",
    synthesis: "none",
    axes: '"wght" 615',
  })
  assert.equal(fontStyle(settings, "italic").style, "normal")
  assert.equal(fontStyle(settings, "bold-italic").style, "italic")
  assert.equal(fontStyle(settings, "bold-italic").synthesis, "none")
  assert.equal(fontStyle(settings, "").axes, '"wght" 455')
})

test("cell offsets, two-sided padding, wheel settings and byte limits handle partial preferences", () => {
  assert.equal(adjustment("15%", 20), 3)
  assert.equal(adjustment("-2", 20), -2)
  assert.equal(adjustment("", 20), 0)
  assert.equal(limit("", 14, 4, 60), 14)
  assert.deepEqual(padding("4,16", 12), [4, 16])
  assert.deepEqual(padding("-5", 12), [0, 0])
  assert.deepEqual(padding("", 12), [12, 12])
  assert.deepEqual(fitPadding(512, 512, 160), [80, 80])
  assert.deepEqual(fitPadding(45, 15, 40), [30, 10])
  assert.deepEqual(fitPadding(12, 12, -1), [0, 0])
  assert.deepEqual(scrollMultipliers("precision:0.5, discrete:5"), { precision: 0.5, discrete: 5 })
  assert.deepEqual(scrollMultipliers("2,discrete:8"), { precision: 2, discrete: 8 })
  assert.deepEqual(scrollMultipliers("precision:-1,discrete:999999"), { precision: 0.01, discrete: 10000 })
  assert.equal(scrollbackLines("0", 100, 30), 0)
  assert.equal(scrollbackLines("100", 80, 24), 0)
  assert.ok(scrollbackLines("10000000", 80, 24) > scrollbackLines("10000000", 160, 24))
})

test("clipboard protection blocks control sequences even if bracketed pastes are trusted", () => {
  assert.equal(needsPasteConfirmation("echo OK", false, {}), false)
  assert.equal(needsPasteConfirmation("one\r\ntwo", false, {}), true)
  assert.equal(needsPasteConfirmation("one\ntwo", true, {}), false)
  assert.equal(needsPasteConfirmation("one\ntwo", true, { "clipboard-paste-bracketed-safe": "false" }), true)
  assert.equal(needsPasteConfirmation("one\ntwo", false, { "clipboard-paste-protection": "false" }), false)
  for (const text of ["\x1b[201~\r", "\x9b201~", "\x03", "\u0000", "\x7f"]) {
    assert.equal(needsPasteConfirmation(text, true, {}), true)
  }
  assert.equal(pastePreview("a\r\nb\x1b\u202ec"), "a\nb\\u001b\\u202ec")
  assert.equal(pastePreview("x".repeat(10000)).length, 4097)
  assert.equal(copyText("a   \r\n\t\r\nx   ", true), "a\r\n\r\nx")
  assert.equal(copyText("a   \r\n\t\r\nx   ", false), "a   \r\n\r\nx   ")
})

test("OSC 52 only decodes bounded UTF-8 writes and denies clipboard queries", () => {
  const data = Buffer.from("本地测试\ncopy").toString("base64")
  assert.equal(decodeClipboardWrite("c;" + data), "本地测试\ncopy")
  assert.equal(decodeClipboardWrite(";" + data), "本地测试\ncopy")
  for (const cmd of [
    "c;?",
    "p;?",
    "invalid;" + data,
    "c;not:base64",
    "c;AA==",
    "c;/w==",
    "c;" + "A".repeat(1_398_108),
  ]) {
    assert.equal(decodeClipboardWrite(cmd), undefined)
  }
})

test("terminal links only open explicit HTTP destinations without embedded credentials", () => {
  assert.equal(httpLink("HTTPS://EXAMPLE.invalid/abc"), "https://example.invalid/abc")
  for (const url of [
    "javascript:alert(1)",
    "file:///etc/hosts",
    "http://user@example.invalid",
    "http://x\ny",
    "https://example.invalid/\u202e",
  ]) {
    assert.equal(httpLink(url), undefined)
  }
})

test("terminal parser honors keyboard lock, Unicode mode, title and enquiry preferences", async (ctx) => {
  const term = new xterm.Terminal({ allowProposedApi: true, logLevel: "off" })
  term.loadAddon(new UnicodeGraphemesAddon())
  const data = [],
    titles = []
  term.onData((value) => data.push(value))
  const adapter = terminalProtocols(term, (value) => titles.push(value))
  ctx.after(() => {
    adapter.dispose()
    term.dispose()
  })
  const write = (text) => new Promise((resolve) => term.write(text, resolve))
  adapter.update({})
  await write("\x1b[2h\x05")
  assert.equal(term.options.disableStdin, false)
  assert.deepEqual(data, [])
  adapter.update({
    "vt-kam-allowed": "true",
    "grapheme-width-method": "legacy",
    "enquiry-response": "sample\r",
    title: "Fixed",
  })
  await write("\x1b]2;Shell\x07\x05")
  assert.equal(titles.at(-1), "Fixed")
  assert.equal(term.unicode.activeVersion, "15")
  assert.deepEqual(data, ["sample"])
  await write("\x1b[?2027h\x1b[2h")
  assert.equal(term.unicode.activeVersion, "15-graphemes")
  assert.equal(term.options.disableStdin, true)
  await write("\x1b[?2027l\x1b[2l")
  assert.equal(term.unicode.activeVersion, "15")
  assert.equal(term.options.disableStdin, false)
  adapter.toggleReadonly()
  await write("\x1b[2l")
  assert.equal(term.options.disableStdin, true)
  adapter.toggleReadonly()
  adapter.update({})
  assert.equal(titles.at(-1), "Shell")
  await write("\x1b]133;C\x07")
  assert.equal(term.options.altClickMovesCursor, false)
  await write("\x1b]133;B\x07")
  assert.equal(term.options.altClickMovesCursor, true)
  adapter.disconnect()
  adapter.update({})
  assert.equal(term.options.disableStdin, true)
})
