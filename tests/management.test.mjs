import { test } from "node:test"
import assert from "node:assert/strict"
import {
  hostPort,
  matchesHost,
  relativeTime,
  rowTarget,
  ruleForCommand,
  selectedRange,
  serverColumns,
  serverRate,
  toggleVisible,
  uptime,
} from "../src/managementModel.ts"

test("range selection uses displayed order and tolerates a removed anchor", () => {
  const order = ["b", "a", "d", "c"]
  assert.deepEqual(selectedRange(order, "d", "b"), ["b", "a", "d"])
  assert.deepEqual(selectedRange(order, "a", "c"), ["a", "d", "c"])
  assert.deepEqual(selectedRange(order, "gone", "d"), ["d"])
  assert.deepEqual(selectedRange(order, "b", "gone"), [])
})

test("picker select all preserves hidden choices without mutating the previous selection", () => {
  const selected = new Set(["previous", "a"])
  const visible = [{ id: "a" }, { id: "b" }]
  const all = toggleVisible(selected, visible)
  assert.deepEqual([...all], ["previous", "a", "b"])
  assert.deepEqual([...selected], ["previous", "a"])
  assert.deepEqual([...toggleVisible(all, visible)], ["previous"])
  assert.deepEqual([...toggleVisible(all, [])], [...all])
})

test("server search matches a whole phrase within one field, including each tag, banner and proxy", () => {
  const host = {
    name: "Worker 2",
    address: "host.example",
    group: "Ops",
    username: "test",
    port: 2222,
    tags: "nightly, west region, old",
    comment: "Audit",
    banner: "SSH-2.0-OpenSSH_9.3",
    proxy: "example-proxy --host %h",
  }
  for (const query of ["", "  WORKER 2 ", "host.EXAMPLE", "Ops", "2222", "west region", "audit",
    "OpenSSH_9.3", "EXAMPLE-proxy --host"]) {
    assert.ok(matchesHost(host, query), query)
  }
  for (const query of ["worker ops", "host.EXAMPLE audit", "west region, old", "worker 1", "test"]) {
    assert.ok(!matchesHost(host, query), query)
  }
})

test("row navigation clamps to displayed order and Shift can contract a range", () => {
  const hosts = ["z", "a", "b"]
  const next = rowTarget(hosts, "z", "ArrowDown")
  assert.equal(next, "a")
  assert.deepEqual(selectedRange(hosts, "z", rowTarget(hosts, next, "End")), hosts)
  assert.deepEqual(selectedRange(hosts, "z", rowTarget(hosts, "b", "ArrowUp")), ["z", "a"])
  assert.equal(rowTarget(hosts, "b", "Home"), "z")
  assert.equal(rowTarget(hosts, "z", "ArrowUp"), "z")
  assert.equal(rowTarget(hosts, "b", "ArrowDown"), "b")
  assert.equal(rowTarget(hosts, "missing", "End"), undefined)
  assert.equal(rowTarget(hosts, "z", "Delete"), undefined)
})

test("server table fits optional columns independently after reserving space for row actions", () => {
  assert.deepEqual(serverColumns(643), {
    cpu: false, memory: false, disk: false, network: false, identity: false, last: false,
  })
  assert.equal(serverColumns(644).cpu, true)
  assert.equal(serverColumns(714).memory, true)
  assert.equal(serverColumns(784).disk, true)
  assert.equal(serverColumns(894).last, true)
  assert.deepEqual(serverColumns(920), {
    cpu: true, memory: true, disk: true, network: false, identity: true, last: false,
  })
  assert.equal(serverColumns(934).network, true)
  assert.equal(serverColumns(934).identity, false)
  assert.equal(serverColumns(1064).identity, true)
  assert.equal(serverColumns(1174).last, true)
})

test("server speed uses decimal units and rounds after scaling", () => {
  assert.equal(serverRate(), "—")
  assert.equal(serverRate(-1), "0 B/s")
  assert.equal(serverRate(999.9), "1000 B/s")
  assert.equal(serverRate(1000), "1.0 KB/s")
  assert.equal(serverRate(1249.9), "1.2 KB/s")
  assert.equal(serverRate(100_500), "101 KB/s")
  assert.equal(serverRate(1_500_000), "1.5 MB/s")
  assert.equal(serverRate(1e15), "1.0 PB/s")
})

test("forward copies dynamic local ports only after binding, preserving saved rules", () => {
  const rule = { listen: 0, remote: false }
  assert.equal(ruleForCommand(rule), undefined)
  assert.equal(ruleForCommand(rule, 4711).listen, 4711)
  assert.equal(rule.listen, 0)
  assert.equal(ruleForCommand({ ...rule, remote: true }, 4711).listen, 0)
  assert.equal(ruleForCommand({ ...rule, listen: 8888 }, 4711).listen, 8888)
  assert.equal(hostPort("::1", 22), "[::1]:22")
  assert.equal(hostPort("[::1]", 22), "[::1]:22")
  assert.equal(hostPort("example.test", 443), "example.test:443")
})

test("last use distinguishes unset, recent and relative times in both languages", () => {
  const now = Date.UTC(2026, 2, 7, 12)
  const en = new Intl.RelativeTimeFormat("en", { numeric: "auto" })
  const zh = new Intl.RelativeTimeFormat("zh", { numeric: "auto" })
  assert.equal(relativeTime(0, now, en), "Never")
  assert.equal(relativeTime(undefined, now, en), "Never")
  assert.equal(relativeTime(Number.NaN, now, en), "Never")
  assert.equal(relativeTime(now - 59_000, now, en), "Now")
  assert.equal(relativeTime(now - 60_000, now, en), "1 minute ago")
  assert.equal(relativeTime(now - 86_400_000, now, en), "yesterday")
  assert.equal(relativeTime(now - 86_400_000, now, zh), "昨天")
  assert.equal(uptime(90060, "en"), "1d 1h")
})

test("server selection starts at groups, including ungrouped, and never mixes groups", async () => {
  const { serverGroups } = await import("../src/managementModel.ts")
  const servers = [{ id:"a",group:"" },{ id:"b",group:"East" },{ id:"c",group:"East" }]
  const groups = serverGroups(servers)
  assert.deepEqual(groups.get(""), [servers[0]])
  assert.deepEqual(groups.get("East"), servers.slice(1))
  assert.equal(groups.get("missing"), undefined)
})
