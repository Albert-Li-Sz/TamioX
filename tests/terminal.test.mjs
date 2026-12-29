import { test } from "node:test"
import assert from "node:assert/strict"
import xterm from "@xterm/xterm"
import {
  clipboardNotice,
  snippetGroups,
  terminalDirectory,
  terminalCommand,
  terminalHistory,
  terminalRetry,
  retrySeconds,
} from "../src/terminalSession.ts"

test("reconnect keeps visible normal-buffer text without restoring hidden cells or control sequences", async (t) => {
  const term = new xterm.Terminal({ cols: 12, rows: 4, scrollback: 50, logLevel: "off" })
  t.after(() => term.dispose())
  const write = (text) => new Promise((resolve) => term.write(text, resolve))
  await write("long line wraps in two\r\n\x1b[32m世界\x1b[0m\r\n")
  await write("\x1b]52;c;YQ==\x07\x1b[8mconcealed\x1b[0m\r\n")
  await write("\x1b[?1049hfull screen")
  assert.equal(terminalHistory(term), "long line wraps in two\r\n世界\r\n")
  term.options.scrollback = 0
  assert.equal(terminalHistory(term), "")
})

test("a short history counts the last prompt rather than unused terminal rows", async (t) => {
  const term = new xterm.Terminal({ cols: 20, rows: 12, scrollback: 1, logLevel: "off" })
  t.after(() => term.dispose())
  await new Promise((resolve) => term.write("prior\r\nlast prompt", resolve))
  assert.equal(terminalHistory(term), "last prompt\r\n")
})

test("OSC 7 accepts raw or URL-encoded absolute paths from the shell", () => {
  assert.equal(terminalDirectory("file://build/srv/two words"), "/srv/two words")
  assert.equal(terminalDirectory("file:///"), "/")
  assert.equal(terminalDirectory("file:///test%20%23%3F%25"), "/test #?%")
  assert.equal(terminalDirectory("file://host/100%"), "/100%")
  assert.equal(terminalDirectory("file://[::1]/%E7%9B%AE%E5%BD%95"), "/目录")
  for (const report of [
    "https://host/directory",
    "/absolute",
    "file://host",
    "file://host/folder%00",
    "file:///home/%0aone",
    "file:///" + "x".repeat(4096),
  ])
    assert.equal(terminalDirectory(report), undefined)
})

test("only SSH transport failures get three automatic retries", () => {
  assert.equal(retrySeconds, 10)
  assert.deepEqual(
    [0, 1, 2, 3].map((i) => terminalRetry(true, "network-error", i)),
    [1, 2, 3, "exhausted"],
  )
  assert.equal(terminalRetry(false, "network-error", 0), undefined)
  for (const status of ["", "auth-error", "host-key-changed", "closed", "timeout"]) {
    assert.equal(terminalRetry(true, status, 0), undefined)
  }
})

test("snippets support natural group order, free text search and safe command endings", () => {
  const snippets = [
    { name: "Server 10", code: "line 2", comment: "find me", group: "Group 2" },
    { name: "Server 2", code: "line 1", group: "Group 2" },
    { name: "Server 1", code: "line 3", group: "Group 10" },
    { name: "Server 3", code: "line 4", group: "" },
  ]
  const grouped = snippetGroups(snippets, "")
  assert.deepEqual(
    grouped.map(([name]) => name),
    ["", "Group 2", "Group 10"],
  )
  assert.deepEqual(grouped[1][1], [snippets[1], snippets[0]])
  assert.deepEqual(snippetGroups(snippets, "  FIND ME "), [["Group 2", [snippets[0]]]])
  assert.deepEqual(snippetGroups(snippets, "LINE 3"), [["Group 10", [snippets[2]]]])
  assert.equal(terminalCommand("one\ntwo\r\nthree\r\n"), "one\rtwo\rthree\r")
  assert.equal(terminalCommand(" \r\n "), "")
})

test("snippet search keeps exact groups and matches a single user-facing field", () => {
  const draft = {
    id: "internal-id", name: "Build", comment: "daily report", code: "", group: " Ops ", symbol: "trash",
  }
  const snippets = [draft, { ...draft, group: "Ops", name: "Other", comment: "" }]
  assert.deepEqual(snippetGroups(snippets, "DAILY Rep"), [[" Ops ", [draft]]])
  assert.equal(snippetGroups(snippets, "ops").length, 2)
  for (const query of ["build daily", "internal-id", "trash", "daily  report"]) {
    assert.deepEqual(snippetGroups(snippets, query), [])
  }
})

test("only the latest OSC 52 write can be approved and dismissal silences requests for 30 seconds", async (t) => {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"] })
  let answer
  const prompt = clipboardNotice((next) => {
    answer = next
  })
  const first = prompt.request()
  const stale = answer
  const second = prompt.request()
  stale(true)
  assert.equal(await first, false)
  answer(true)
  assert.equal(await second, true)
  assert.equal(answer, undefined)

  const denied = prompt.request()
  answer(false)
  assert.equal(await denied, false)
  t.mock.timers.tick(29999)
  assert.equal(await prompt.request(), false)
  assert.equal(answer, undefined)
  t.mock.timers.tick(1)
  const expires = prompt.request()
  t.mock.timers.tick(8000)
  assert.equal(await expires, false)
  assert.equal(answer, undefined)

  const cancelled = prompt.request()
  prompt.cancel()
  assert.equal(await cancelled, false)
  assert.equal(answer, undefined)
})
