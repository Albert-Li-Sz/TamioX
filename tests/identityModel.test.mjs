import assert from "node:assert/strict"
import { test } from "node:test"
import {
  affectedIdentityPins,
  identityName,
  identityOption,
  identitySource,
  matchesIdentity,
  nextIdentityIndex,
  privateKeyIssue,
  readSecret,
} from "../src/identityModel.ts"

const t = (text) => text
const item = {
  id: "legacy",
  name: "Database admin",
  group: "Office",
  comment: "Use during maintenance",
  username: "operator",
  auth: "key",
  publicKey: "ssh-ed25519 ZmFrZQ== sample",
}

test("identity pin review covers approved automatic servers and direct references only when impacted", () => {
  const direct = { auth: "identity", identity: item.id, pinned: true }
  const automatic = { auth: "auto", pinned: true }
  const catalog = {
    hosts: [direct, automatic, { ...direct, identity: "other" }, { ...automatic, pinned: false }],
  }
  const active = { ...item, automatic: true }
  assert.deepEqual(affectedIdentityPins(catalog, active, { ...active, comment: "info" }, false), [])
  assert.deepEqual(affectedIdentityPins(catalog, item, { ...item, name: "info" }, false), [])
  assert.deepEqual(affectedIdentityPins(catalog, active, { ...active, name: "info" }, false), [automatic])
  assert.deepEqual(affectedIdentityPins(catalog, active, item, false), [automatic])
  assert.deepEqual(affectedIdentityPins(catalog, item, item, true), [direct])
  assert.deepEqual(affectedIdentityPins(catalog, active, active, true), [direct, automatic])
  assert.deepEqual(affectedIdentityPins(catalog, undefined, { ...active, id: "new" }, false), [automatic])
})

test("identity search uses a contiguous substring in a single visible description", () => {
  for (const query of ["database AD", "off", "During Main", " "]) assert.ok(matchesIdentity(item, query))
  for (const query of ["base office", "admin office", "legacy", "key", "operator", "sample"])
    assert.ok(!matchesIdentity(item, query))
})

test("identity names fall back to the method and show key and agent types without exposing key contents", () => {
  const empty = { ...item, name: "" }
  assert.equal(identityName(empty, t), "SSH key")
  assert.equal(identityOption(empty, {}, t), "SSH key · Ed25519")
  assert.equal(identityOption({ ...empty, auth: "password" }, {}, t), "Password")
  const agent = { ...empty, auth: "agent", agentSocket: "1password" }
  assert.equal(identityOption(agent, {}, t), "1Password · Ed25519")
  assert.equal(identitySource({ ...agent, agentSocket: "/test" }, {}, t), "Other socket · Ed25519")
  assert.equal(identitySource({ ...agent, agentSocket: "" }, {}, t), "System agent (SSH_AUTH_SOCK) · Ed25519")
  const legacy = { ...item, publicKey: "" }
  assert.equal(identityOption(legacy, { keyAlgorithms: { legacy: "ssh-rsa" } }, t), "Database admin · RSA")
  assert.equal(identitySource(legacy, { keyAlgorithms: { legacy: "ecdsa-sha2-nistp384" } }, t), "ECDSA P-384")
})

test("identity navigation follows visible rows, clamps at both ends and ignores unrelated keys", () => {
  assert.equal(nextIdentityIndex(1, 3, "ArrowDown"), 2)
  assert.equal(nextIdentityIndex(2, 3, "ArrowDown"), 2)
  assert.equal(nextIdentityIndex(2, 3, "ArrowUp"), 1)
  assert.equal(nextIdentityIndex(0, 3, "ArrowUp"), 0)
  assert.equal(nextIdentityIndex(2, 3, "Home"), 0)
  assert.equal(nextIdentityIndex(0, 3, "End"), 2)
  assert.equal(nextIdentityIndex(-1, 0, "ArrowDown"), undefined)
  assert.equal(nextIdentityIndex(0, 3, "Tab"), undefined)
})

test("private key validation points out public material before the save attempt", () => {
  for (const value of [
    item.publicKey,
    " ecdsa-sha2-nistp256 fake",
    "sk-ssh-ed25519@example fake",
    "-----BEGIN PUBLIC KEY-----",
    "---- BEGIN SSH2 PUBLIC KEY ----",
    "-----BEGIN RSA PUBLIC KEY-----",
  ]) {
    assert.match(privateKeyIssue(value), /public key/)
  }
  for (const value of ["", "relative/file", "/absolute\n/second", "x".repeat(1024 * 1024)])
    assert.ok(privateKeyIssue(value))
  for (const value of ["/tmp/example", "~/.ssh/example", "C:\\demo\\example"])
    assert.equal(privateKeyIssue(value), undefined)
})

test("renderer only checks the private key envelope, leaving the actual parse to the backend", () => {
  for (const type of ["OPENSSH ", "EC ", "RSA ", "ENCRYPTED ", ""]) {
    const header = "-----BEGIN " + type + "PRIVATE KEY-----"
    const footer = "-----END " + type + "PRIVATE KEY-----"
    const sample = [header, "ZmFrZQ==", footer].join("\r\n")
    assert.equal(privateKeyIssue(sample), undefined)
    assert.ok(privateKeyIssue(sample.replace("ZmFrZQ==", "not:valid!")))
    assert.ok(privateKeyIssue(header + "\n" + footer))
    assert.ok(privateKeyIssue(sample + "\n" + sample))
    assert.ok(privateKeyIssue(sample.slice(0, -1)))
  }
})

test("saved key passphrase correction, clearing and leaving unchanged are distinct", () => {
  const data = new FormData()
  data.set("sealedKey", "1")
  assert.equal(readSecret(data, "key"), undefined)
  data.set("passphrase", " input ")
  assert.deepEqual(readSecret(data, "key"), { value: "", passphrase: " input " })
  data.set("clearPassphrase", "on")
  assert.deepEqual(readSecret(data, "key"), { value: "", passphrase: "" })
  assert.equal(readSecret(data, "password"), undefined)
  data.delete("sealedKey")
  assert.equal(readSecret(data, "key"), undefined)
})

test("generated and loaded keys are represented only by their transient handle", () => {
  const data = new FormData()
  data.set("privateKeyDraft", "temporary reference")
  data.set("passphrase", " input ")
  assert.deepEqual(readSecret(data, "key"), { value: "temporary reference", passphrase: " input " })
  for (const auth of ["agent", "none", "auto", "identity", "pending", "password"])
    assert.equal(readSecret(data, auth), undefined)
  data.delete("privateKeyDraft")
  data.set("value", " /tmp/example ")
  assert.deepEqual(readSecret(data, "key"), { value: "/tmp/example\n", passphrase: " input " })
  assert.deepEqual(readSecret(data, "password"), { value: " /tmp/example ", passphrase: "" })
})
