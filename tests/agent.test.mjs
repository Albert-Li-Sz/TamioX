import { test } from "node:test"
import assert from "node:assert/strict"
import { groupActivity, mcpConfig, visible } from "../src/agentModel.ts"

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
    ["last", "next", "restart"],
    ["other-client"],
    ["other-device"],
    ["first"],
  ])
  assert.equal(steps[0].id, "first")
})

test("server filtering limits the steps before searching tasks, commands and devices", () => {
  const steps = [
    step("web", 1, { detail: "uptime" }),
    step("db", 2, { hosts: ["db"] }),
    step("both", 3, { hosts: ["web", "db"], task: "Health", device: "desktop" }),
  ]
  assert.deepEqual(ids(steps, "db"), [["both"], ["db"]])
  assert.deepEqual(ids(steps, "db", "uptime"), [])
  assert.deepEqual(ids(steps, "", "UPTIME"), [["db", "web"]])
  assert.deepEqual(ids(steps, "web", "Desktop"), [["both"]])
  assert.deepEqual(ids(steps, "", "test database"), [["both"], ["db", "web"]])
  assert.deepEqual(ids(steps, "web", "review"), [["web"]])
})
