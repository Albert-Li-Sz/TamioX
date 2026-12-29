import { test } from "node:test"
import assert from "node:assert/strict"
import {
  ownersFor,
  selectedSessions,
  selectionRows,
  lastSession,
  copyName,
  fallbackPage,
  recentAfterClose,
} from "../src/sessionModel.ts"
const catalog = { hosts: [{ id: "a" }, { id: "b" }] }
const groups = ownersFor(
  catalog,
  [{ id: "one", host: "a" }, { id: "local" }, { id: "two", host: "a" }],
  ["a", "b"],
  ["a"],
)
test("server tools share an owner but local sessions stay independent", () => {
  assert.deepEqual(
    groups.map((g) => g.id),
    ["a", "local", "b"],
  )
  assert.deepEqual(
    selectionRows(groups).map((row) => row.key),
    ["group-a", "one", "two", "group-local", "group-b"],
  )
  assert.equal(lastSession(groups[0], ["files-a", "two"]), "files-a")
  assert.equal(lastSession(groups[0], ["files-a", "two"], "terminal"), "two")
  assert.equal(lastSession(groups[2], [], "monitor"), undefined)
})
test("bulk closing a session and its parent never double counts the session", () => {
  const closed = selectedSessions(groups, ["group-a", "one", "group-local"])
  assert.deepEqual(closed, ["one", "two", "files-a", "monitor-a", "local"])
  assert.equal(fallbackPage("one", new Set(closed), "host"), "host")
  assert.equal(fallbackPage("one", new Set(["one"]), "host"), "host")
  assert.equal(fallbackPage("settings", new Set(closed), "home"), "settings")
})
test("duplicate names are unique even after deleting a copy", () => {
  assert.equal(copyName([{ name: "A copy" }, { name: "A copy 3" }], "A", "copy"), "A copy 2")
})
test("closing the last visited tool resets only its own group's choice", () => {
  const recent = ["local", "files-a", "files-b", "two", "one"]
  const left = recentAfterClose(groups, recent, new Set(["files-a"]))
  assert.deepEqual(left, ["local", "files-b"])
  assert.equal(lastSession(groups[0], left), "one")
  assert.deepEqual(recentAfterClose(groups, recent, new Set(["two"])), ["local", "files-a", "files-b", "one"])
})
import { desktopShortcut } from "../src/sessionModel.ts"
test("desktop shortcuts preserve shell input and work with shifted punctuation", () => {
  const pair = (code, key, mods = {}, term = true, mac = false) =>
    desktopShortcut(
      { code, key, ctrlKey: true, shiftKey: true, metaKey: false, altKey: false, ...mods },
      term,
      mac,
    )
  assert.equal(pair("Digit1", "!"), "home")
  assert.equal(pair("Digit1", "!", {}, true, true), undefined)
  assert.equal(pair("KeyN", "n", { shiftKey: false }, false, true), undefined)
  assert.equal(pair("Digit5", "%"), "forward")
  assert.equal(pair("Comma", "<"), "settings")
  assert.equal(pair("KeyT", "T"), "terminal")
  assert.equal(pair("KeyT", "T", { altKey: true }), "open-terminals")
  assert.equal(pair("KeyT", "T", { altKey: true }, true, true), undefined)
  assert.equal(pair("KeyT", "T", {}, false), "open-terminals")
  for (const key of ["T", "W", "A", "N", "F"])
    assert.equal(pair("Key" + key, key, { shiftKey: false }), undefined)
  assert.equal(pair("KeyT", "T", { metaKey: true, ctrlKey: false }, true, true), undefined)
})
