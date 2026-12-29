import { test } from "node:test"
import assert from "node:assert/strict"
import {
  activityPreview,
  completedQuery,
  groupActivity,
  mcpConfig,
  relativeActivityTime,
  taskId,
  taskTime,
  visible,
} from "../src/agentModel.ts"

test("MCP setup quotes shell paths while stdio receives the executable without shell escaping", () => {
  const exe = "/Applications/Dev's $Lab/TamioX.app/Contents/MacOS/tamiox"
  const setup = mcpConfig(exe, "claude")
  const quoted = "'/Applications/Dev'\\''s $Lab/TamioX.app/Contents/MacOS/tamiox'"
  assert.equal(setup.windows, false)
  assert.equal(setup.claude, "claude mcp add tamiox -- " + quoted + " --mcp")
  assert.equal(setup.command, quoted + " --install-skill claude")
  assert.equal(setup.skill, "~/.claude/skills/tamiox/SKILL.md")
  assert.deepEqual(JSON.parse(setup.config), { command: exe, args: ["--mcp"] })
})

test("MCP setup preserves Windows paths for PowerShell, TOML and JSON clients", () => {
  const exe = "C:\\Program Files\\Demo's TamioX\\tamiox.exe"
  const setup = mcpConfig(exe, "codex")
  assert.equal(setup.windows, true)
  assert.equal(setup.claude, "claude mcp add tamiox -- 'C:\\Program Files\\Demo''s TamioX\\tamiox.exe' --mcp")
  assert.equal(setup.command, "& 'C:\\Program Files\\Demo''s TamioX\\tamiox.exe' --install-skill codex")
  assert.equal(setup.skill, "~/.codex/skills/tamiox/SKILL.md")
  assert.deepEqual(setup.codex.split("\n"), [
    "[mcp_servers.tamiox]",
    'command = "C:\\\\Program Files\\\\Demo\'s TamioX\\\\tamiox.exe"',
    'args = ["--mcp"]',
  ])
  assert.deepEqual(JSON.parse(setup.config), { command: exe, args: ["--mcp"] })
  assert.equal(mcpConfig("\\\\server\\apps\\tamiox.exe", "codex").windows, true)
})

test("MCP approvals reveal direction overrides and escapes, preserving command lines and tabs", () => {
  assert.equal(visible("df -h /\n\t#\u202e\u001b[0m\u2066"), "df -h /\n\t#\\u202e\\u001b[0m\\u2066")
})

function step(id, time, values = {}) {
  return {
    id,
    time,
    client: "editor",
    device: "laptop",
    hosts: ["web"],
    task: "Review",
    tool: "run_command",
    detail: "df -h /",
    outcome: "Allowed",
    ...values,
  }
}
const names = new Map([
  ["web", "Web server"],
  ["db", "Test database"],
])
const ids = (steps, host = "", search = "") =>
  groupActivity(steps, host, search, names).map((group) => group.map((step) => step.id))

test("a task continues only for the same device and client within a three-hour gap", () => {
  const gap = 3 * 60 * 60 * 1000
  const steps = [
    step("first", 0),
    step("restart", gap),
    step("other-device", gap + 1, { device: "desktop" }),
    step("other-client", gap + 2, { client: "other" }),
    step("next", 2 * gap - 1, { task: "  REVIEW " }),
    step("last", 3 * gap - 2),
    step("one", 3 * gap, { task: "" }),
    step("two", 3 * gap + 1, { task: "  " }),
  ]
  assert.deepEqual(ids(steps), [
    ["two"],
    ["one"],
    ["other-client"],
    ["other-device"],
    ["restart", "next", "last"],
    ["first"],
  ])
  assert.equal(steps[0].id, "first")
})

test("server filtering and search keep the entire task across servers", () => {
  const steps = [
    step("web", 1, { detail: "uptime" }),
    step("db", 2, { hosts: ["db"] }),
    step("both", 3, { hosts: ["web", "db"], task: "Health", device: "desktop" }),
  ]
  assert.deepEqual(ids(steps, "db"), [["both"], ["web", "db"]])
  assert.deepEqual(ids(steps, "db", "uptime"), [["web", "db"]])
  assert.deepEqual(ids(steps, "", "UPTIME"), [["web", "db"]])
  assert.deepEqual(ids(steps, "web", "Desktop"), [["both"]])
  assert.deepEqual(ids(steps, "", "test database"), [["both"], ["web", "db"]])
  assert.deepEqual(ids(steps, "web", "review"), [["web", "db"]])
  assert.deepEqual(ids(steps, "other"), [])
})

test("the first step anchors the expansion key and task order as new steps arrive", () => {
  const a = step("start", 1)
  const b = step("other", 2, { task: "Another task" })
  const c = step("next", 3, { hosts: ["db"] })
  const keys = (steps) => groupActivity(steps, "", "", names).map(taskId)
  assert.deepEqual(keys([a, b]), ["other", "start"])
  assert.deepEqual(keys([c, b, a]), ["other", "start"])
  const rolled = step("new", 100, { taskId: a.id, taskTime: 1, hosts: ["db"], priorHosts: [["web", "Web"]] })
  assert.deepEqual(keys([b, rolled]), ["other", "start"])
  assert.deepEqual(ids([rolled], "web", "Web server"), [["new"]])
  assert.equal(taskTime([rolled]), 1)
  assert.equal(taskTime([a]), 1)
})

test("intervening steps on other servers bridge the task gap without merging redacted labels", () => {
  const hour = 3600_000
  const steps = [
    step("web", 10),
    step("db", 2 * hour, { hosts: ["db"] }),
    step("web2", 4 * hour),
    step("hidden", 5 * hour, { task: "[redacted]" }),
    step("hidden2", 5 * hour, { task: "[redacted]" }),
  ]
  assert.deepEqual(ids(steps, "web"), [["hidden2"], ["hidden"], ["web", "db", "web2"]])
})

test("only entirely successful read-only tasks are hidden by the history filter", () => {
  const first = step("one", 1, { tool: "list_hosts" })
  const second = step("two", 2, { tool: "get_activity", outcome: "ok" })
  assert.equal(completedQuery([first, second]), true)
  for (const outcome of ["Pending", "Declined", "Timed out", "Cancelled", "Authorization revoked"]) {
    assert.equal(completedQuery([first, { ...second, outcome }]), false)
  }
  assert.equal(completedQuery([first, step("run", 3)]), false)
  assert.equal(completedQuery([first, { ...second, tool: "report" }]), false)
})

test("imported task identifiers keep overlapping activity entries separate", () => {
  const steps = [
    step("a1", 1, { taskId: "a", taskTime: 1 }),
    step("b1", 2, { taskId: "b", taskTime: 2 }),
    step("a2", 3, { taskId: "a", taskTime: 1 }),
  ]
  assert.deepEqual(ids(steps), [["b1"], ["a1", "a2"]])
})

test("the collapsed preview includes multiline commands and the end of a long external report", () => {
  const steps = [
    step("a", 0, { detail: "echo one\necho two" }),
    step("b", 1, { tool: "report", summary: "Done", detail: "界".repeat(17_000) + "\n$ echo last" }),
  ]
  const preview = activityPreview(steps, (s) => s)
  assert.equal(preview, "$ echo one\n$ echo two\nDone\n" + steps[1].detail)
  assert.equal(
    activityPreview([step("c", 0, { task: "" })], (s) => s),
    "df -h /",
  )
})

test("activity dates stay relative beyond the first day in English and Chinese", () => {
  for (const locale of ["en", "zh"]) {
    const relative = new Intl.RelativeTimeFormat(locale, { numeric: "auto" })
    assert.equal(relativeActivityTime(-86400, relative), relative.format(-1, "day"))
    assert.equal(relativeActivityTime(-3 * 86400, relative), relative.format(-3, "day"))
    assert.equal(relativeActivityTime(-14 * 86400, relative), relative.format(-2, "week"))
    assert.equal(relativeActivityTime(-366 * 86400, relative), relative.format(-1, "year"))
  }
})
