import { test } from "node:test"
import assert from "node:assert/strict"
import { emptySessions, sessions } from "../src/sessionState.ts"

const shell = (id, account) => ({
  id,
  host: "a",
  name: id,
  binding: account ? { host: "a", endpoint: "[10.0.0.1]:22", username: "root", pin: "", protocol: "ssh", account } : undefined,
})
const apply = (state, ...actions) => actions.reduce(sessions, state)
const host = { id: "a", auth: "password", username: "root" }

test("opening a view adds it once and unchanged status keeps the same store", () => {
  let state = apply(
    emptySessions,
    { type: "shell", shell: shell("one") },
    { type: "files", route: "files:a:ssh" },
    { type: "monitor", id: "a" },
    { type: "desktop", route: "desktop:a:vnc" },
    { type: "state", id: "one", state: "ready" },
    { type: "title", id: "one", title: "web" },
  )
  assert.deepEqual(
    [state.shells.length, state.files, state.monitors, state.desktops, state.states.one, state.titles.one],
    [1, ["files:a:ssh"], ["a"], ["desktop:a:vnc"], "ready", "web"],
  )
  const again = apply(
    state,
    { type: "files", route: "files:a:ssh" },
    { type: "monitor", id: "a" },
    { type: "desktop", route: "desktop:a:vnc" },
    { type: "state", id: "one", state: "ready" },
    { type: "title", id: "one", title: "web" },
  )
  assert.equal(again, state)
  state = sessions(state, { type: "state", id: "one", state: "ended" })
  assert.equal(state.states.one, "ended")
  assert.equal(state.titles, again.titles)
})

test("the reported account and the last folder follow their own session", () => {
  let state = apply(
    emptySessions,
    { type: "shell", shell: shell("one", "root") },
    { type: "shell", shell: shell("two") },
    { type: "directory", host: "a", path: "/srv", account: "root" },
    { type: "directory", host: "a", path: "/srv", account: "root" },
  )
  assert.deepEqual(state.directories.a, { path: "/srv", account: "root", serial: 1 })
  state = apply(
    state,
    { type: "account", id: "one", account: "deploy" },
    { type: "directory", host: "a", path: "/var", account: "deploy" },
  )
  assert.equal(state.shells[0].binding.account, "deploy")
  assert.equal(state.shells[1].binding, undefined)
  assert.deepEqual(state.directories.a, { path: "/var", account: "deploy", serial: 2 })
})

test("a catalog change retires folders whose server or login no longer matches", () => {
  let state = apply(
    emptySessions,
    { type: "directory", host: "a", path: "/srv", account: "root" },
    { type: "directory", host: "b", path: "/srv", account: "root" },
    { type: "directory", host: "c", path: "/srv", account: "root" },
    { type: "directory", host: "d", path: "/srv", account: "root" },
  )
  const kept = sessions(state, {
    type: "catalog",
    retired: new Set(["d"]),
    hosts: new Map([["a", host], ["b", { ...host, id: "b", username: "deploy" }], ["c", { ...host, id: "c", auth: "pending" }]]),
    identities: [],
  })
  assert.deepEqual(Object.keys(kept.directories), ["a"])
  state = sessions(kept, { type: "catalog", retired: new Set(), hosts: new Map([["a", host]]), identities: [] })
  assert.equal(state, kept)
})

test("visits move to the front and closing a view resets its server's recent routes", () => {
  const one = shell("one")
  const owners = [
    {
      id: "a",
      host,
      routes: [
        { id: "one", tool: "terminal", shell: one },
        { id: "two", tool: "terminal", shell: shell("two") },
        { id: "files:a:ssh", tool: "files" },
        { id: "monitor-a", tool: "monitor" },
      ],
    },
    { id: "local", routes: [{ id: "local", tool: "terminal", shell: shell("local") }] },
  ]
  let state = apply(
    emptySessions,
    { type: "shell", shell: one },
    { type: "shell", shell: shell("two") },
    { type: "shell", shell: shell("local") },
    { type: "files", route: "files:a:ssh" },
    { type: "monitor", id: "a" },
    { type: "state", id: "one", state: "ready" },
    { type: "title", id: "one", title: "web" },
    { type: "directory", host: "a", path: "/srv", account: "root" },
    { type: "visit", id: "one" },
    { type: "visit", id: "local" },
    { type: "visit", id: "one" },
  )
  assert.deepEqual(state.recent, ["one", "local"])
  state = sessions(state, { type: "close", closing: new Set(["one", "monitor-a"]), owners })
  assert.deepEqual(state.shells.map((item) => item.id), ["two", "local"])
  assert.deepEqual(state.files, ["files:a:ssh"])
  assert.deepEqual(state.monitors, [])
  assert.deepEqual(state.desktops, [])
  assert.deepEqual(state.states, {})
  assert.deepEqual(state.titles, {})
  assert.equal(sessions(state, { type: "state", id: "one", state: "ended" }), state)
  assert.equal(sessions(state, { type: "title", id: "one", title: "late" }), state)
  assert.deepEqual(state.recent, ["local"])
  assert.deepEqual(state.directories.a, { path: "/srv", account: "root", serial: 1 })
})
