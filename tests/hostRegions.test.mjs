import assert from "node:assert/strict"
import test from "node:test"
import { addressKey, makeRegionLookup, pendingRegions, regionCode, withRegions } from "../src/hostRegions.ts"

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

test("the same IP is looked up once across profiles, edits and large inventories", async () => {
  const requests = []
  const lookup = makeRegionLookup(async address => { requests.push(address); return "us" })
  const first = { id: "a", address: "8.8.8.8" }
  const second = { id: "b", address: "::ffff:8.8.8.8" }
  assert.deepEqual(await Promise.all([lookup(first.address), lookup(second.address)]), ["US", "US"])
  assert.deepEqual(requests, ["8.8.8.8"])
  const { known, addresses } = pendingRegions({ hosts: [{ ...first, region: "US" }, second] })
  assert.equal(addresses, "")
  assert.equal(withRegions({ hosts: [second] }, known).hosts[0].region, "US")
  for (let i = 0; i < 1050; ++i) await lookup("1.1." + Math.floor(i/256) + "." + i%256)
  assert.equal(await lookup(first.address), "US")
  assert.equal(requests.filter(ip => ip === first.address).length, 1)
  assert.equal(pendingRegions({ hosts: [first, second, { ...second, name: "renamed", port: 2022 }] }).addresses, "8.8.8.8")
  assert.equal(pendingRegions({ hosts: [{ ...first, address: "1.1.1.1" }] }).addresses, "1.1.1.1")
})

test("outages do not cause repeated attempts during catalog refreshes", async () => {
  let calls = 0
  const fetch = async () => {
    if (++calls === 1) throw Error("offline")
    return "ca"
  }
  const lookup = makeRegionLookup(fetch)
  for (const address of ["example.test", "192.0.2.1", "198.51.100.81", "203.0.113.9"]) {
    assert.equal(await lookup(address), "")
  }
  assert.equal(calls, 0)
  assert.equal(await lookup("8.8.8.8"), "")
  assert.equal(await lookup("::ffff:8.8.8.8"), "")
  assert.equal(calls, 1)
  assert.equal(await makeRegionLookup(fetch)("8.8.8.8"), "CA")
})
