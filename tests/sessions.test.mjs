import { test } from "node:test"
import assert from "node:assert/strict"
import {
  otherPane,
  splitRatio,
  splitEdge,
  positionPane,
  pairTerminal,
  draggedRatio,
  ownersFor,
  selectedSessions,
  selectionRows,
  lastSession,
  copyName,
  fallbackPage,
  recentAfterClose,
  reconnectable,
} from "../src/sessionModel.ts"
import { hostForProtocol } from "../src/model.ts"
import { loginOptions } from "../src/fileOperations.ts"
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
test("explicit protocol selection never reuses a different protocol session", () => {
  const multi = ownersFor(
    catalog,
    [
      { id: "ssh-shell", host: "a", binding: { protocol: "ssh" } },
      { id: "telnet-shell", host: "a", binding: { protocol: "telnet" } },
    ],
    ["files-a", "files:a:ftp"],
    [],
  )[0]
  assert.equal(lastSession(multi, ["ssh-shell"], "terminal", "telnet"), "telnet-shell")
  assert.equal(lastSession(multi, ["files-a"], "files", "ftp"), "files:a:ftp")
  assert.equal(lastSession(multi, ["files-a"], "files", "webdav"), undefined)
})
test("a secondary terminal reconnects only while its own protocol profile is unchanged", () => {
  const base = {
    id: "a",
    address: "host.example",
    port: 22,
    protocol: "ssh",
    protocols: ["ssh", "telnet"],
    username: "ssh-user",
    auth: "agent",
    connections: [{ protocol: "telnet", port: 23, username: "telnet-user", auth: "none" }],
  }
  const routed = hostForProtocol(base, "telnet")
  const shell = {
    id: "telnet-shell",
    host: "a",
    loginOptions: loginOptions(routed),
    binding: {
      host: "a",
      protocol: "telnet",
      endpoint: "[host.example]:23",
      username: "telnet-user",
      pin: "",
    },
  }
  const current = { hosts: [base], identities: [], known: {} }
  assert.equal(reconnectable(shell, current), true)
  assert.equal(
    reconnectable(shell, { ...current, hosts: [{ ...base, protocols: ["ssh"] }] }),
    false,
  )
  assert.equal(
    reconnectable(shell, {
      ...current,
      hosts: [{ ...base, connections: [{ ...base.connections[0], username: "new-user" }] }],
    }),
    false,
  )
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

test("split partners survive focus changes without claiming unrelated routes", () => {
  const split = { first: "one", second: "two", stacked: false, ratio: 50 }
  assert.equal(otherPane(split, "one"), "two")
  assert.equal(otherPane({ ...split, stacked: true }, "two"), "one")
  assert.equal(otherPane(split, "files-a"), undefined)
  assert.equal(otherPane(undefined, "two"), undefined)
  assert.deepEqual([-10, 20, 46.9, 100].map(splitRatio), [20, 20, 47, 80])
})

test("dragging a terminal to any workspace edge keeps its identity and size", () => {
  const original = { first: "a", second: "b", ratio: 35, stacked: false }
  const moved = (x, y) => positionPane(original, "b", splitEdge(x, y))
  assert.deepEqual(moved(0.01, 0.5), { first: "b", second: "a", ratio: 65, stacked: false })
  assert.deepEqual(moved(0.5, 0.05), { first: "b", second: "a", ratio: 65, stacked: true })
  assert.deepEqual(moved(0.52, 0.94), { ...original, stacked: true })
  assert.deepEqual(moved(0.93, 0.4), original)
  assert.equal(splitEdge(0.48, 0.49), undefined)
  assert.equal(splitEdge(1.2, 0.15), undefined)
  assert.equal(positionPane(original, "gone", "left"), original)
})

test("switching devices replaces one split slot without duplicating another", () => {
  const pair = { first: "a", second: "b", ratio: 60, stacked: true }
  assert.deepEqual(pairTerminal(pair, "a", "c"), { ...pair, first: "c" })
  assert.deepEqual(pairTerminal(pair, "b", "c"), { ...pair, second: "c" })
  assert.equal(pairTerminal(pair, "a", "b"), pair)
  assert.deepEqual(pairTerminal(undefined, "a", "c"), { first: "a", second: "c", ratio: 50, stacked: false })
  assert.deepEqual(pairTerminal(pair, "c", "d"), { first: "c", second: "d", ratio: 50, stacked: false })
})

test("divider movement is relative to the grab point and remains precise", () => {
  assert.equal(draggedRatio(58, 0, 1200), 58)
  assert.equal(draggedRatio(50, 1, 1000), 50.1)
  assert.equal(draggedRatio(60, -12, 600), 58)
  assert.equal(draggedRatio(45, 0, 0), 45)
  assert.equal(draggedRatio(50, 650, 800), 80)
  assert.equal(draggedRatio(50, -650, 800), 20)
})
