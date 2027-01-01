import assert from "node:assert/strict"
import test from "node:test"
import { addressKey, makeRegionLookup, regionCode, withRegions } from "../src/hostRegions.ts"

test("region lookup accepts only literal IP addresses and valid country codes", () => {
  assert.equal(addressKey(" 8.8.8.8 "), "8.8.8.8")
  assert.equal(addressKey("[2606:4700:4700::ABCD]"), "2606:4700:4700::abcd")
  for (const value of ["", "example.test", "US-East", "ssh://demo", "3.4.5.999", "127.0.0.1:22", "/dev/tty0"]) {
    assert.equal(addressKey(value), "")
  }
  assert.equal(addressKey("::ffff:8.8.8.8"), "8.8.8.8")
  for (const address of ["127.0.0.1", "10.1.2.3", "192.168.1.20", "::ffff:10.0.0.1", "fd00::42", "fe80::1", "::1"]) {
    assert.equal(addressKey(address), "")
    const host = { address, region: "US" }
    assert.equal(withRegions({ hosts: [host] }, new Map()).hosts[0].region, "")
  }
  assert.equal(regionCode(" sg "), "SG")
  for (const value of ["", "LO", "LAN", "ZZ", "US-East", "gateway HK", "unknown"]) {
    assert.equal(regionCode(value), "")
  }
})

test("an empty saved region uses the matching IP lookup without changing the source or following a reused host ID", () => {
  const host = { id: "a", name: "JP server", address: "8.8.8.8", region: "" }
  const codes = new Map([[host.address, "US"]])
  const catalog = { hosts: [host] }
  assert.equal(withRegions(catalog, codes).hosts[0].region, "US")
  assert.equal(host.region, "")
  const moved = { hosts: [{ ...host, address: "1.1.1.1" }] }
  assert.equal(withRegions(moved, codes), moved)
  const known = { hosts: [{ ...host, region: "SG" }] }
  assert.equal(withRegions(known, codes), known)
})

test("servers sharing an IP reuse requests, cache successful lookups and recover from outages", async () => {
  const requests = []
  const lookup = makeRegionLookup(async address => {
    requests.push(address)
    if (requests.length === 1) throw new Error("offline")
    return "us"
  })
  assert.equal(await lookup("example.test"), "")
  const ip = "8.8.8.8"
  assert.deepEqual(await Promise.all([lookup(ip), lookup(ip)]), ["", ""])
  assert.equal(requests.length, 1)
  assert.equal(await lookup(ip), "US")
  assert.equal(await lookup(ip), "US")
  assert.deepEqual(requests, [ip, ip])
})

test("empty answers are retried and a long-running client expires cached flags", async () => {
  let now = 0
  const answers = ["", "us", "ca"]
  const lookup = makeRegionLookup(async () => answers.shift(), () => now)
  assert.equal(await lookup("8.8.8.8"), "")
  assert.equal(await lookup("8.8.8.8"), "US")
  now += 30 * 86400 * 1000
  assert.equal(await lookup("8.8.8.8"), "CA")
})
