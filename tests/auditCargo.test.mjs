import assert from "node:assert/strict"
import test from "node:test"
import { checkReport } from "../scripts/audit-cargo.mjs"

const finding = {
  advisory: { id: "test", title: "dependency advisory" },
  package: { name: "optional-lib", version: "1.0.0" },
}
const report = { vulnerabilities: { list: [finding], count: 1, found: true }, warnings: {} }
const tree = "app v1.0.0 (/tmp/project)\noptional-lib v1.0.1\n"

test("lock-only findings remain visible and block as soon as that version enters the tree", () => {
  const messages = []
  const log = (line) => messages.push(line)
  assert.equal(checkReport(report, tree, 1, log), 0)
  assert.match(messages[0], /lockfile only.*optional-lib@1\.0\.0.*test/)
  assert.equal(checkReport(report, tree + "optional-lib v1.0.0 (*)\n", 1, log), 1)
})

test("audit errors or an unreadable dependency tree cannot pass as a clean scan", () => {
  for (const [input, status] of [["", 1], ["bad tree", 1], [tree, 2], [tree, 0]]) {
    assert.throws(() => checkReport(report, input, status))
  }
  const clean = { vulnerabilities: { list: [], count: 0, found: false }, warnings: {} }
  assert.equal(checkReport(clean, tree, 0, () => {}), 0)
})
