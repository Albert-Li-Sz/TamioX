import { test } from "node:test"
import assert from "node:assert/strict"
import { registerHooks } from "node:module"
import xterm from "@xterm/xterm"
import { clipboardConfirmations, clipboardNotice } from "../src/terminalSession.ts"
import { decodeClipboardWrite, needsPasteConfirmation, pastePreview } from "../src/terminalRules.ts"

// Exercise the real terminal and clipboard handlers without touching a system clipboard.
const api = "data:text/javascript," + encodeURIComponent(
  "export const writes = [], reads = [], t = s => s, " +
  "writeClipboard = text => writes.push(text), readClipboard = () => reads.push(true)",
)
const loader = registerHooks({
  resolve(specifier, context, next) {
    if (context.parentURL?.endsWith("/terminalCopy.ts")) {
      if (specifier === "./api") return { url: api, shortCircuit: true }
      if (specifier.startsWith("./")) return next(specifier + ".ts", context)
    }
    return next(specifier, context)
  },
})
const { terminalClipboard } = await import("../src/terminalCopy.ts")
loader.deregister()
const { writes, reads } = await import(api)

function session(ctx, hooks = {}, clipboardWrite = false) {
  writes.length = reads.length = 0
  const term = new xterm.Terminal({ allowProposedApi: true, logLevel: "off" })
  const feed = (data) => new Promise((resolve) => term.write(data, resolve))
  const errors = [], replies = [], pasted = []
  term.onData((text) => replies.push(text))
  term.paste = (text) => pasted.push(text)
  term.focus = () => {}
  let answer
  const prompt = clipboardNotice((next) => { answer = next })
  const clipboard = terminalClipboard(term, new EventTarget(), () => ({ terminal: {}, clipboardWrite }), {
    confirmClipboardWrite: prompt.request,
    cancelClipboardWrite: prompt.cancel,
    onError: (reason) => errors.push(reason),
    ...hooks,
  })
  ctx.after(() => {
    prompt.cancel()
    clipboard.dispose()
    term.dispose()
  })
  return { feed, clipboard, term, errors, replies, pasted, answer: () => answer }
}

test("switching tabs keeps OSC 52 pending, cancels pastes and never carries an approval across reconnect", async (ctx) => {
  let approve
  const { feed, clipboard, answer, pasted } = session(ctx, {
    confirmPaste: () => new Promise((resolve) => { approve = resolve }),
  })
  await feed("\x1b]52;c;")
  await feed("Zmlyc3Q=\x07")
  const paste = clipboard.paste("one\ntwo")
  clipboard.cancelPending(false)
  approve(true)
  await paste
  assert.deepEqual(pasted, [])
  assert.deepEqual(writes, [])
  answer()(true)
  await Promise.resolve()
  assert.deepEqual(writes, ["first"])

  clipboard.cancelPending(false)
  await feed("\x1b]52;c;c2Vjb25k\x1b\\")
  const old = answer()
  clipboard.cancelPending()
  clipboard.reconnect()
  old(true)
  await Promise.resolve()
  assert.deepEqual(writes, ["first"])
})

test("a delayed timer cannot extend an OSC 52 approval past eight seconds", async (ctx) => {
  ctx.mock.timers.enable({ apis: ["Date", "setTimeout"] })
  let answer
  const notice = clipboardNotice((next) => { answer = next })
  const request = notice.request()
  ctx.mock.timers.setTime(8000)
  answer(true)
  assert.equal(await request, false)
})

test("paste sheets close by request ID and delayed native replies cannot approve the next paste", async () => {
  const closed = [], sheets = []
  let web
  const questions = clipboardConfirmations((value) => { web = value }, {
    open: (id, reason, preview) =>
      new Promise((resolve, reject) => sheets.push({ id, reason, preview, resolve, reject })),
    close: (id) => closed.push(id),
  })
  const first = questions.confirm("paste", "warning", "one")
  const second = questions.confirm("paste", "warning", "two")
  assert.notEqual(sheets[0].id, sheets[1].id)
  assert.deepEqual(closed, [sheets[0].id])
  assert.equal(await first, false)
  sheets[0].resolve(true)
  sheets[1].resolve(false)
  assert.equal(await second, false)
  assert.equal(web, undefined)
  assert.deepEqual(closed, [sheets[0].id])

  const third = questions.confirm("paste", "warning", "three")
  questions.cancel()
  sheets[2].reject(new Error("cancelled"))
  assert.equal(await third, false)
  assert.equal(web, undefined)
  assert.deepEqual(closed, [sheets[0].id, sheets[2].id])

  const fourth = questions.confirm("paste", "warning", "four")
  sheets[3].reject(new Error("native alert unavailable"))
  await Promise.resolve()
  assert.equal(web.preview, "four")
  web.answer(true)
  assert.equal(await fourth, true)
  const link = questions.confirm("link", "check link", "https://example.invalid/")
  assert.equal(web.kind, "link")
  assert.equal(sheets.length, 4)
  web.answer(false)
  assert.equal(await link, false)
})

test("OSC 52 warns on oversized data even past xterm's cap, drops stale prompts and keeps parsing", async (ctx) => {
  const { feed, errors, answer, replies } = session(ctx)
  await feed("\x1b]52;c;YQ==\x07")
  const old = answer()
  await feed("\x1b]52;c;" + "A".repeat(10_000_001))
  assert.deepEqual(errors, [])
  await feed("\x07")
  assert.equal(errors.length, 1)
  assert.match(errors[0], /1 MiB/)
  assert.equal(answer(), undefined)
  old(true)
  await feed("\x1b]52;c;Yg==\x07")
  assert.deepEqual(writes, [])
  assert.deepEqual(replies, [])
  answer()(true)
  await Promise.resolve()
  assert.deepEqual(writes, ["b"])
})

test("OSC 52 allows exactly 1 MiB but distinguishes invalid data and read queries", () => {
  const reason = []
  const decode = (input) => decodeClipboardWrite(input, (value) => reason.push(value))
  const limit = 1_048_576
  assert.equal(decode("c;" + Buffer.alloc(limit, 65).toString("base64")).length, limit)
  assert.equal(decode("c;" + Buffer.alloc(limit + 1, 65).toString("base64")), undefined)
  assert.equal(decode("c;" + Buffer.alloc(limit + 3, 65).toString("base64")), undefined)
  assert.equal(decode("c;?"), undefined)
  assert.deepEqual(reason, ["size", "size"])
  for (const input of ["c;", "invalid;YQ==", "c;AA==", "c;/w==", "c;:"]) {
    assert.equal(decode(input), undefined)
    assert.equal(reason.pop(), "invalid")
  }
})

test("allowing OSC 52 writes never grants reads or accepts truncated or malformed text", async (ctx) => {
  const { feed, errors, answer, replies } = session(ctx, {}, true)
  await feed("\x1b]52;c;?\x07\x1b]52;c;YWJj\x18")
  assert.deepEqual(errors, [])
  await feed("\x1b]52;c;/w==\x07\x1b]52;c;AA==\x07\x1b]52;c;YQ==\x07")
  assert.equal(errors.length, 1)
  assert.match(errors[0], /UTF-8/)
  assert.deepEqual(writes, ["a"])
  assert.deepEqual(replies, [])
  assert.deepEqual(reads, [])
  assert.equal(answer(), undefined)
})

test("paste previews expose directional controls and preserve full approved text across truncation", async (ctx) => {
  for (const control of ["\u061c", "\u200f", "\u202e", "\u2066"]) {
    assert.equal(needsPasteConfirmation(control, true, {}), true)
  }
  assert.equal(pastePreview("\t\u061c\u200f\u2028\u2029"), "\\u0009\\u061c\\u200f\\u2028\\u2029")
  const prefix = "x".repeat(4095)
  const text = prefix + "🌏\nend"
  const confirmations = []
  const { term, feed, clipboard, pasted } = session(ctx, {
    confirmPaste: async (reason, preview) => {
      confirmations.push([reason, preview])
      return true
    },
  })
  await feed("\x1b[?2004h")
  term.options.ignoreBracketedPasteMode = true
  await clipboard.paste(text)
  assert.equal(confirmations.length, 1)
  assert.match(confirmations[0][0], /commands/)
  assert.equal(confirmations[0][1], prefix + "…")
  assert.deepEqual(pasted, [text])
})
