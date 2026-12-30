import { test } from "node:test"
import assert from "node:assert/strict"
import { forwardCommand, sshCommand, validEndpoint, validPort, validSmbFolder } from "../src/editorCommands.ts"

const host = { username: "operator", address: "node.example", port: 22 }
const rule = { remote: false, listen: 8000, destination: "127.0.0.1", port: 443 }

test("SSH commands omit default ports and private authentication settings", () => {
  assert.equal(
    sshCommand({ ...host, auth: "agent", agentSocket: "/example/agent" }),
    "ssh operator@node.example",
  )
  assert.equal(sshCommand({ ...host, port: 2222, username: "" }), "ssh -p 2222 node.example")
  assert.equal(sshCommand({ ...host, address: "2001:db8::2" }), "ssh operator@2001:db8::2")
  assert.equal(sshCommand({ ...host, username: "DOMAIN\\user" }), "ssh 'DOMAIN\\user@node.example'")
})

test("an imported proxy never becomes a shell command without local approval", () => {
  const proxyHost = { ...host, proxy: "proxy --host %h --port %p" }
  assert.equal(sshCommand(proxyHost), "")
  assert.equal(forwardCommand(rule, proxyHost), "")
  assert.equal(
    sshCommand(proxyHost, true),
    "ssh -o 'ProxyCommand=proxy --host %h --port %p' operator@node.example",
  )
  assert.match(forwardCommand(rule, proxyHost, true), /-o 'ProxyCommand=proxy --host %h --port %p'/)
  assert.equal(sshCommand({ ...host, proxy: "one\ntwo" }, true), "")
})

test("SSH previews refuse option-like, ambiguous, or multiline endpoints", () => {
  for (const address of ["-flag", "one two", "one\ntwo", "one:22", "bad\u202e", "[broken", "one;two"]) {
    assert.equal(sshCommand({ ...host, address }), "")
    assert.equal(forwardCommand({ ...rule, destination: address }, host), "")
  }
  for (const username of ["-flag", "one two", "one\ntwo", "a;other"]) {
    assert.equal(sshCommand({ ...host, username }), "")
  }
  assert.ok(validEndpoint("fe80::1%en0"))
  assert.ok(validEndpoint("主机.example"))
})

test("forward commands use loopback listeners, bracket IPv6 and preserve the SSH port", () => {
  assert.equal(
    forwardCommand(rule, host),
    "ssh -L 127.0.0.1:8000:127.0.0.1:443 -N -o ExitOnForwardFailure=yes operator@node.example",
  )
  assert.equal(
    forwardCommand({ ...rule, remote: true, destination: "2001:db8::1" }, { ...host, port: 2200 }),
    "ssh -R '127.0.0.1:8000:[2001:db8::1]:443' -N -o ExitOnForwardFailure=yes -p 2200 operator@node.example",
  )
})

test("only a remote OpenSSH listener can request allocation with zero", () => {
  assert.equal(forwardCommand({ ...rule, listen: 0 }, host), "")
  assert.match(forwardCommand({ ...rule, remote: true, listen: 0 }, host), /-R 127\.0\.0\.1:0:/)
  assert.equal(forwardCommand({ ...rule, port: 0 }, host), "")
  assert.equal(sshCommand({ ...host, port: 0 }), "")
  assert.ok(validPort(0, true))
  assert.ok(validPort(65535))
  for (const number of [NaN, Infinity, -1, 1.5, 65536]) {
    assert.equal(validPort(number, true), false)
    assert.equal(forwardCommand({ ...rule, remote: true, listen: number }, host), "")
  }
})

test("SMB folders require a share and reject unsafe path separators", () => {
  assert.equal(validSmbFolder("Documents"), true)
  assert.equal(validSmbFolder("/Documents/projects/"), true)
  for (const folder of ["", "/", "  /  ", "Documents\\projects", "Documents/part\\two", "Documents\nprojects"]) {
    assert.equal(validSmbFolder(folder), false)
  }
})
