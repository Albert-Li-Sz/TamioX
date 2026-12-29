import { test } from "node:test"
import assert from "node:assert/strict"
import { automaticIdentities, countryFlag, osLogo, parseConfig, quick, metric, endpoint, bytes } from "../src/model.ts"
test("automatic sign-in preview follows native permissions, ordering and usernames", () => {
  const identities = ["alpha", "Test", "物", "missing", "blocked", "off", "pending"].map((name) => ({
    id: name,
    name,
    auth: name === "pending" ? "pending" : "agent",
    automatic: name !== "off",
    username: name === "missing" ? "  " : "user",
  }))
  const preview = (automaticIdentitiesFromVault, user = "") =>
    automaticIdentities({ identities, automaticIdentities: automaticIdentitiesFromVault }, user).map((i) => i.id)
  const approved = ["Test", "alpha", "missing", "off", "pending", "stale", "物"]
  assert.deepEqual(preview(approved), ["Test", "alpha", "物"])
  assert.deepEqual(preview(approved, "override"), ["Test", "alpha", "missing", "物"])
  assert.deepEqual(preview([], "override"), [])
  assert.deepEqual(preview(undefined), ["Test", "alpha", "blocked", "物"])
  assert.equal(identities[0].name, "alpha")
})
test("quick connect handles pasted ssh commands, port positions and IPv6", () => {
  const expected = { username: "Bob", address: "example.org", port: 2222 }
  assert.deepEqual(quick("ssh Bob@example.org -p 2222"), expected)
  assert.deepEqual(quick("ssh -p 2222 Bob@example.org"), expected)
  assert.deepEqual(quick("Bob@example.org:2222"), expected)
  assert.deepEqual(quick("user@[::1]:22"), { username: "user", address: "::1", port: 22 })
  for (const invalid of [
    "",
    "u@host:0",
    "u@host:65536",
    "u@host -p",
    "ssh u@host command",
    "ssh u@host -i file",
  ])
    assert.equal(quick(invalid), null)
})
test("import ignores patterns, duplicates, jumps and Match sections", () => {
  const input =
    "Host *\n User invalid\nHost example\n HostName Box.Example.org\n User Bob\n Port 2222\nHost jump\n ProxyJump anywhere\nHost bad\n Port NaN\nMatch all\n User other"
  const hosts = parseConfig(input, [])
  assert.equal(hosts.length, 1)
  assert.equal(endpoint(hosts[0]), "[box.example.org]:2222")
  assert.equal(hosts[0].username, "Bob")
  assert.equal(parseConfig(input, hosts).length, 0)
})
test("network uses elapsed time and handles counter resets", () => {
  const a = metric("rx=500\ntx=120\ncpu=NaN", undefined, 1000)
  const b = metric("rx=1012\ntx=100\nos=Linux\nmemory=72", a, 3000)
  assert.equal(a.cpu, undefined)
  assert.equal(b.down, 256)
  assert.equal(b.up, 0)
  assert.equal(b.memory, 72)
  assert.equal(bytes(1048576), "1.0 MB")
})
test("country flags and server logos match the Mac catalog", () => {
  assert.equal(countryFlag("us-sjc-docker"), "🇺🇸")
  assert.equal(countryFlag("uk_london"), "🇬🇧")
  assert.equal(countryFlag("edge-HK-02"), "🇭🇰")
  assert.equal(countryFlag("DB primary"), "")
  assert.equal(countryFlag("server in tokyo"), "")
  assert.equal(osLogo("Ubuntu 24.04.1 LTS"), "ubuntu")
  assert.equal(osLogo("macOS 26.6"), "apple")
})
