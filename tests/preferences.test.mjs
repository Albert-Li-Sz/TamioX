import test from "node:test"
import assert from "node:assert/strict"
import { preferencesFrom, defaults } from "../src/preferenceModel.ts"

test("migrates the old font, respects terminal updates and resets", () => {
  const saved = preferencesFrom({ font: 18, language: "zh", theme: "dark", timeout: 3 })
  assert.equal(saved.terminal["font-size"], "18")
  const changed = preferencesFrom({ terminal: { "font-size": "17.5" } }, saved)
  assert.equal(changed.font, 17.5)
  assert.equal(changed.timeout, 3)
  assert.equal(preferencesFrom({ terminal: {} }, changed).font, 14)
  assert.deepEqual(defaults.terminal, {})
})
test("rejects out of range and ill-typed options", () => {
  const prefs = preferencesFrom({
    terminal: JSON.parse('{"__proto__":"x","font-size":"NaN"}'),
    monitor: "no",
    interval: 0,
    clipboardWrite: "true",
    timeout: 999,
  })
  assert.deepEqual(prefs, defaults)
  assert.deepEqual(preferencesFrom(null), defaults)
})
