import assert from "node:assert/strict"
import { test } from "node:test"
import {
  categoriesFor,
  connectionFor,
  connectionsFor,
  defaultProtocolForCategory,
  enabledProtocols,
  protocolLabel,
  protocolsForCategory,
} from "../src/model.ts"
import { desktopRoute, fileRoute, ownersFor, parseProtocolRoute } from "../src/sessionModel.ts"

test("legacy hosts keep SSH while capability lists deduplicate the primary protocol", () => {
  assert.deepEqual(enabledProtocols({ protocol: "ssh" }), ["ssh"])
  assert.deepEqual(enabledProtocols({ protocol: "ftp", protocols: ["ssh", "ftp", "ssh"] }), ["ssh", "ftp"])
  assert.deepEqual(categoriesFor({ protocol: "ssh" }), ["terminal", "files", "monitor"])
})

test("per-protocol endpoints survive default filling and category selection", () => {
  const host = {
    protocol: "ssh",
    protocols: ["ssh", "serial", "vnc", "ftp"],
    connections: [
      { protocol: "serial", device: "/dev/ttyUSB0", baudRate: 115200, port: 0 },
      { protocol: "vnc", port: 5901 },
    ],
  }
  assert.equal(connectionFor(host, "serial").device, "/dev/ttyUSB0")
  assert.equal(connectionFor(host, "ftp").port, 21)
  assert.deepEqual(connectionsFor(host).map((connection) => connection.protocol), ["ssh", "serial", "vnc", "ftp"])
  assert.deepEqual(protocolsForCategory(host, "terminal"), ["ssh", "serial"])
  assert.deepEqual(protocolsForCategory(host, "files"), ["ssh", "ftp"])
  assert.deepEqual(protocolsForCategory(host, "desktop"), ["vnc"])
  assert.equal(defaultProtocolForCategory({ ...host, protocol: "ftp" }, "files"), "ftp")
  assert.equal(protocolLabel("ssh", "files"), "SFTP")
})

test("session routes preserve old SSH IDs and isolate other protocols", () => {
  assert.equal(fileRoute("host"), "files-host")
  assert.equal(fileRoute("host", "ssh"), "files-host")
  assert.equal(fileRoute("host", "ftp"), "files:host:ftp")
  assert.equal(desktopRoute("host", "vnc"), "desktop:host:vnc")
  assert.deepEqual(parseProtocolRoute("files-host", "files"), { host: "host", protocol: "ssh" })
  assert.deepEqual(parseProtocolRoute("files:host:webdav", "files"), { host: "host", protocol: "webdav" })
  assert.deepEqual(parseProtocolRoute("desktop:host:rdp", "desktop"), { host: "host", protocol: "rdp" })
  const owners = ownersFor(
    { hosts: [{ id: "host", name: "Host" }], identities: [], snippets: [], forwards: [], known: {} },
    [],
    ["files-host", "files:host:ftp"],
    [],
    ["desktop:host:vnc"],
  )
  assert.equal(owners.length, 1)
  assert.deepEqual(
    owners[0].routes.map((route) => [route.tool, route.protocol]),
    [["files", "ssh"], ["files", "ftp"], ["desktop", "vnc"]],
  )
})
