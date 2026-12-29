import { test } from "node:test"
import assert from "node:assert/strict"
import {
  hostPort,
  matchesHost,
  relativeTime,
  ruleForCommand,
  selectedRange,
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

test("server search combines tags, names and endpoints without searching local commands", () => {
  const host = {
    name: "Worker 2",
    address: "host.example",
    group: "Ops",
    username: "test",
    port: 2222,
    tags: "nightly",
    comment: "Audit",
    proxy: "never-match",
  }
  assert.ok(matchesHost(host, "  worker   ops 2222 NIGHTLY"))
  assert.ok(matchesHost(host, "host.EXAMPLE audit"))
  assert.ok(!matchesHost(host, "worker 1"))
  assert.ok(!matchesHost(host, "never-match"))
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
