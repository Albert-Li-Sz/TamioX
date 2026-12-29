import test from "node:test"
import assert from "node:assert/strict"
import { backupChoices, backupScope } from "../src/backupModel.ts"

const preview = {
  newVault: true,
  conflicts: [{ id: "first" }, { id: "second" }],
  known: { "[one.test]:22": "first-pin", "[two.test]:22": "second-pin" },
  settings: 3,
  activity: 5,
  startup: 1,
}

test("backup exports and restores sensitive categories only by consent", () => {
  const form = new FormData()
  assert.deepEqual(backupScope(form), { settings: false, known: false, activity: false, audit: false })
  const choices = backupChoices(preview, form)
  assert.deepEqual(choices, {
    confirmed: false, newVault: true, replace: [], trust: {},
    settings: false, activity: false, audit: false, startup: false,
  })
  form.set("known", "on")
  form.set("settings", "on")
  assert.deepEqual(backupScope(form), { settings: true, known: true, activity: false, audit: false })
  assert.deepEqual(backupChoices(preview, form).trust, {})
})

test("restore approves only the exact displayed fingerprints and chosen conflict IDs", () => {
  const form = new FormData()
  form.append("trust", "[other.test]:22")
  form.append("trust", "[two.test]:22")
  form.append("replace", "first")
  form.append("replace", "unknown")
  form.set("confirmed", "on")
  form.set("settings", "on")
  form.set("activity", "on")
  form.set("startup", "on")
  assert.deepEqual(backupChoices({ ...preview, settings: 0, newVault: false }, form), {
    confirmed: true, newVault: false, replace: ["first"],
    trust: { "[two.test]:22": "second-pin" },
    settings: false, activity: true, audit: false, startup: true,
  })
})

test("MCP audit backups need independent export and restore consent", () => {
  const form = new FormData()
  const withAudit = { ...preview, audit: { count: 2 } }
  form.set("activity", "on")
  assert.equal(backupScope(form).audit, false)
  assert.equal(backupChoices(withAudit, form).audit, false)
  form.delete("activity")
  form.set("audit", "on")
  assert.equal(backupScope(form).audit, true)
  assert.equal(backupScope(form).activity, false)
  assert.equal(backupChoices(withAudit, form).audit, true)
  assert.equal(backupChoices(withAudit, form).activity, false)
  assert.equal(backupChoices(preview, form).audit, false)
  assert.equal(backupChoices({ ...preview, audit: { count: 0 } }, form).audit, false)
})
