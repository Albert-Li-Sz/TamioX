import assert from "node:assert/strict"
import { registerHooks } from "node:module"
import { test } from "node:test"
import xterm from "@xterm/xterm"
import search from "@xterm/addon-search"
import {
  decodeOutput,
  diagnosticText,
  finishTerminalStream,
  handshakeInput,
  insertableSnippet,
  searchSurface,
  terminalError,
  initialPtyGrid,
} from "../src/terminalSession.ts"

test("base64 output decodes every byte value and rejects malformed input", () => {
  const bytes = Uint8Array.from({ length: 256 }, (_, value) => value)
  assert.deepEqual(decodeOutput(Buffer.from(bytes).toString("base64")), bytes)
  assert.deepEqual(decodeOutput(""), new Uint8Array(0))
  assert.throws(() => decodeOutput("!"))
})

function fixture(ctx) {
  const term = new xterm.Terminal({ allowProposedApi: true, cols: 120, rows: 40, scrollback: 5000, logLevel: "off" })
  ctx.after(() => term.dispose())
  return {
    term,
    write: (data) => new Promise((resolve) => term.write(data, resolve)),
    finish: () => new Promise((resolve) => finishTerminalStream(term, resolve)),
  }
}

test("reconnect drains queued writes, keeps 3000 styled lines and discards partial OSC", async (ctx) => {
  const { term, write, finish } = fixture(ctx)
  const requests = []
  term.parser.registerOscHandler(52, (data) => { requests.push(data); return true })
  term.write("\x1b[32mgreen\x1b[0m\r\n" + "preserved\r\n".repeat(3000))
  term.write("last\x1b[?2004h\x1b[?1000h\x1b[?1049hfull screen\x1b]52;c;YQ==")
  assert.equal(await finish(), true)
  assert.equal(term.buffer.active.type, "normal")
  assert.equal(term.modes.bracketedPasteMode, false)
  assert.equal(term.modes.mouseTrackingMode, "none")
  assert.equal(term.buffer.normal.getLine(0).getCell(0).getFgColor(), 2)
  assert.equal(term.buffer.normal.getLine(3001).translateToString(true), "last")
  await write("\x07next")
  assert.deepEqual(requests, [])
  assert.equal(term.buffer.normal.getLine(3002).translateToString(true), "next")
  assert.equal(term.buffer.normal.getLine(3002).getCell(0).isFgDefault(), true)
})

test("an interrupted UTF-8 sequence or escape cannot span connections", async (ctx) => {
  const { term, write, finish } = fixture(ctx)
  await write(new Uint8Array([0xe4, 0xb8]))
  assert.equal(await finish(), true)
  await write(new Uint8Array([0xad, 0x41]))
  assert.equal(term.buffer.normal.getLine(1).translateToString(true), "A")
  await write("\x1b[31")
  assert.equal(await finish(), true)
  await write("mvisible")
  assert.equal(term.buffer.normal.getLine(2).translateToString(true), "mvisible")
})

test("search navigation never changes the selection used by either clipboard", async (ctx) => {
  const { term, write } = fixture(ctx)
  await write("user selection\r\nneedle one\r\nneedle two")
  const original = { start: { x: 0, y: 0 }, end: { x: 14, y: 0 } }
  term.getSelectionPosition = () => original
  term.select = () => assert.fail("search selected a match")
  term.clearSelection = () => assert.fail("search removed the user's selection")
  const surface = searchSurface(term)
  const addon = new search.SearchAddon()
  addon.activate(surface)
  ctx.after(() => addon.dispose())
  assert.ok(addon.findNext("needle"))
  assert.equal(surface.getSelectionPosition().start.y, 1)
  assert.ok(addon.findNext("needle"))
  assert.equal(surface.getSelectionPosition().start.y, 2)
  assert.ok(addon.findPrevious("needle"))
  assert.equal(surface.getSelectionPosition().start.y, 1)
  assert.equal(addon.findPrevious("missing"), false)
  assert.equal(surface.getSelectionPosition(), undefined)
  assert.equal(term.getSelectionPosition(), original)
})

test("a handshake queues UTF-8 and binary in order, consumes once, rejects overflow as a unit", () => {
  const input = handshakeInput(8)
  assert.equal(input.append("中"), true)
  assert.equal(input.append("\xff", true), true)
  assert.equal(input.append("abc\r"), true)
  assert.deepEqual(input.drain(), [0xe4, 0xb8, 0xad, 255, 97, 98, 99, 13])
  assert.deepEqual(input.drain(), [])
  const slow = handshakeInput(4)
  assert.equal(slow.append("run"), true)
  assert.equal(slow.append("中"), false)
  assert.equal(slow.append("\r"), false)
  assert.deepEqual(slow.drain(), [])
  assert.equal(handshakeInput().append("new"), true)
})

test("login diagnostics hide fingerprints when requested and cannot contain terminal commands", () => {
  const warning = "An unexpected change may mean someone is intercepting this connection."
  const text = ["Host key changed.", "[host]:22", "Saved fingerprint · old", "Received fingerprint · new", warning].join("\n")
  assert.equal(terminalError(text, true, (s) => s), "Host key changed.\n" + warning)
  assert.equal(terminalError(text, false, (s) => s), text)
  assert.equal(terminalError("Failed\nalice@[host]:22\nTry again", true, (s) => s), "Failed\nTry again")
  assert.doesNotMatch(diagnosticText("\x1b]52;c;YQ==\x07\r\n\u202e\u009b"), /[\p{Cc}\u202e]/u)
  assert.equal(diagnosticText("x".repeat(5000)).length, 4096)
})

test("the initial offscreen or tiny grid uses 80 columns and 40 rows", () => {
  for (const [cols, rows] of [[0, 0], [7, 20], [140, 7]]) {
    assert.deepEqual(initialPtyGrid(cols, rows), { cols: 80, rows: 40 })
  }
  assert.deepEqual(initialPtyGrid(8, 8), { cols: 8, rows: 8 })
  assert.deepEqual(initialPtyGrid(158, 51), { cols: 158, rows: 51 })
})

test("insert-only refuses unbracketed line breaks and bracket escape sequences", () => {
  assert.equal(insertableSnippet("ls", false), true)
  for (const separator of ["\n", "\r", "\r\n", "\t"]) {
    assert.equal(insertableSnippet("first" + separator + "second", false), false)
    assert.equal(insertableSnippet("first" + separator + "second", true), true)
  }
  for (const separator of ["\x1b[201~", "\x9b201~", "\u2028", "\u2029", "\x00", "\x0b", "\x7f"]) {
    assert.equal(insertableSnippet("first" + separator + "second", true), false)
  }
})

test("insert-only rechecks shell mode after confirmation, including when protection is disabled", async (ctx) => {
  const loader = registerHooks({
    resolve(specifier, context, next) {
      if (context.parentURL?.endsWith("/terminalCopy.ts")) {
        if (specifier === "./api") return {
          url: "data:text/javascript,export const readClipboard=()=>'',writeClipboard=()=>{},t=x=>x",
          shortCircuit: true,
        }
        if (specifier.startsWith("./")) return next(specifier + ".ts", context)
      }
      return next(specifier, context)
    },
  })
  ctx.after(() => loader.deregister())
  const { terminalClipboard } = await import("../src/terminalCopy.ts")
  const { term, write } = fixture(ctx)
  const config = { "clipboard-paste-protection": "false" }
  const pasted = []
  const errors = []
  term.paste = (text) => pasted.push(text)
  term.focus = () => {}
  const clipboard = terminalClipboard(term, new EventTarget(), () => ({ terminal: config }), {
    onError: (e) => errors.push(e),
    confirmPaste: async () => {
      await write("\x1b[?2004l")
      return true
    },
  })
  ctx.after(() => clipboard.dispose())
  await clipboard.paste("one\rtwo", true)
  assert.deepEqual(pasted, [])
  await write("\x1b[?2004h")
  await clipboard.paste("one\rtwo", true)
  assert.deepEqual(pasted, ["one\rtwo"])
  term.options.ignoreBracketedPasteMode = true
  await clipboard.paste("unsafe\nunsafe", true)
  term.options.ignoreBracketedPasteMode = false
  config["clipboard-paste-protection"] = "true"
  config["clipboard-paste-bracketed-safe"] = "false"
  await clipboard.paste("first\nsecond", true)
  assert.equal(errors.length, 3)
  assert.deepEqual(pasted, ["one\rtwo"])
  clipboard.cancelPending()
  await clipboard.paste("discarded", true)
  clipboard.reconnect()
  await clipboard.paste("fresh", true)
  assert.deepEqual(pasted, ["one\rtwo", "fresh"])
})
