import { test } from "node:test"
import assert from "node:assert/strict"
import { approvalSeconds, mcpConfig } from "../src/agentModel.ts"

test("MCP approval counts down from the native deadline without renewing the next queued request", () => {
  const deadline = 130_000
  assert.equal(approvalSeconds(deadline, 10_000), 120)
  assert.equal(approvalSeconds(deadline, 129_001), 1)
  assert.equal(approvalSeconds(deadline, 130_000), 0)
  assert.equal(approvalSeconds(deadline, 131_000), 0)
})

test("an uninstalled skill is readable from the selected executable on each platform", () => {
  const unix = mcpConfig("/Applications/Dev's App/tamiox", "antigravity")
  assert.equal(unix.guide, "'/Applications/Dev'\\''s App/tamiox' --print-skill")
  const windows = mcpConfig("C:\\Apps\\Dev's App\\tamiox.exe", "codex")
  assert.equal(windows.guide, "& 'C:\\Apps\\Dev''s App\\tamiox.exe' --print-skill")
  assert.equal(windows.skill, "~/.codex/skills/tamiox/SKILL.md")
  assert.equal(mcpConfig("", "antigravity").skill, "~/.gemini/config/skills/tamiox/SKILL.md")
})
