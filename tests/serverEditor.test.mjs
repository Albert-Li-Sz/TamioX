import { test } from "node:test"
import assert from "node:assert/strict"
import { quick } from "../src/model.ts"
import {
  credentialProblem,
  savedSshSettings,
  serverAuth,
  serverAuthOptions,
  serverTags,
  serverSnapshot,
  startVerification,
} from "../src/serverEditorModel.ts"

test("pasting an address retains the current port unless a port was supplied", () => {
  assert.equal(quick("ssh bob@host.example", 8022).port, 8022)
  assert.equal(quick("bob@[2001:db8::2]", 8022).port, 8022)
  assert.equal(quick("ssh -p 22 bob@host.example", 8022).port, 22)
  assert.equal(quick("[2001:db8::2]:2222", 8022).port, 2222)
  assert.equal(quick("bob@host.example:65536", 8022), null)
  assert.equal(quick("bob@host.example", 0), null)
})

test("missing login data saves as pending without replacing an existing password or choosing none", () => {
  assert.equal(serverAuth("password", undefined, false, false), "pending")
  assert.equal(serverAuth("password", "pending", false, false), "pending")
  assert.equal(serverAuth("identity", undefined, false, false), "pending")
  assert.equal(serverAuth("identity", undefined, false, true), "identity")
  assert.equal(serverAuth("password", "password", false, false), "password")
  assert.equal(serverAuth("password", undefined, true, false), "password")
  assert.equal(serverAuth("none", undefined, false, false), "none")
  assert.equal(serverAuth("auto", undefined, false, false), "auto")
})

test("tags normalize each nonempty entry on save and re-open", () => {
  assert.equal(serverTags(" , edge,  , 夜班 ,test data , edge,  "), "edge, 夜班, test data, edge")
  assert.equal(serverTags(", ,"), "")
  assert.equal(serverTags("edge, 夜班"), "edge, 夜班")
})

test("saving a non-SSH profile keeps hidden SSH settings", () => {
  const existing = { startup: "welcome", proxy: "proxy %h", integration: true }
  assert.deepEqual(
    savedSshSettings(false, existing, { startup: "", proxy: "", integration: false }),
    existing,
  )
  assert.deepEqual(
    savedSshSettings(true, existing, { startup: "next", proxy: "", integration: false }),
    { startup: "next", proxy: "", integration: false },
  )
})

test("new NFS profiles offer AUTH_SYS before it has been selected", () => {
  assert.deepEqual(serverAuthOptions("nfs"), [
    ["password", "Password"],
    ["none", "AUTH_SYS"],
  ])
})

test("login setup errors stay with credentials and connection errors stay by the address", () => {
  assert.ok(credentialProblem("Check the private key format and passphrase"))
  assert.ok(credentialProblem("Enable at least one usable identity for automatic authentication."))
  assert.ok(credentialProblem("Review and approve the SSH agent socket on this device first."))
  assert.ok(!credentialProblem("Host key changed. Connection refused."))
  assert.ok(!credentialProblem("SSH handshake failed through the proxy command."))
})

test("restoring all server fields clears the discard prompt without copying credentials", () => {
  const fields = new FormData()
  fields.set("name", "")
  fields.set("address", "host.example")
  fields.set("tags", "edge")
  fields.set("auth", "password")
  fields.set("value", "")
  const initial = serverSnapshot(fields)
  for (const [key, change] of [
    ["name", "new"],
    ["tags", "edge2"],
    ["address", "other.example"],
    ["auth", "none"],
    ["value", "placeholder-input"],
  ]) {
    const saved = fields.get(key)
    fields.set(key, change)
    assert.notEqual(serverSnapshot(fields), initial)
    fields.set(key, saved)
    assert.equal(serverSnapshot(fields), initial)
  }
  for (const field of ["value", "passphrase", "privateKeyDraft"]) {
    fields.set(field, "placeholder-input")
    assert.ok(!serverSnapshot(fields).includes("placeholder-input"))
  }
})

test("all protocol drafts contribute to the close prompt without including secret values", () => {
  const ssh = new FormData()
  ssh.set("auth", "password")
  ssh.set("port", "22")
  const serial = new FormData()
  serial.set("serialDevice", "/dev/ttyFAKE")
  const before = JSON.stringify({ ports: [22], baud: 115200 })
  const changed = JSON.stringify({ ports: [22], baud: 9600 })
  assert.equal(serverSnapshot(ssh, before), serverSnapshot(serial, before))
  assert.notEqual(serverSnapshot(ssh, before), serverSnapshot(ssh, changed))
  ssh.set("value", "synthetic-input")
  assert.notEqual(serverSnapshot(ssh, before), serverSnapshot(serial, before))
  assert.ok(!serverSnapshot(ssh, before).includes("synthetic-input"))
})

test("cancelling a verification releases the editor and isolates any subsequent verification", async () => {
  const pending = new Map()
  const verify = (id) => new Promise((resolve) => pending.set(id, resolve))
  const cancel = async (id) => pending.has(id)
  const first = startVerification(verify, cancel)
  assert.equal(await first.cancel(), true)
  assert.equal(await first.result, undefined)
  const second = startVerification(verify, cancel)
  assert.equal(pending.size, 2)
  const [late, current] = pending.values()
  late("late")
  current("current")
  assert.equal(await second.result, "current")
})

test("when the native commit wins, cancelling cannot suppress the saved result", async () => {
  let commit
  const verification = startVerification(
    () => new Promise((resolve) => { commit = resolve }),
    async () => false,
  )
  assert.equal(await verification.cancel(), false)
  commit("saved")
  assert.equal(await verification.result, "saved")
})

test("new servers start with password login, SSH config imports keep agent login", async () => {
  const { newHost, parseConfig } = await import("../src/model.ts")
  assert.equal(newHost().auth, "password")
  assert.equal(parseConfig("Host sample\n  HostName sample.test", [])[0].auth, "agent")
})
