import test from "node:test"
import assert from "node:assert/strict"
import { createPreferenceQueue, preferencesFrom, defaults } from "../src/preferenceModel.ts"

test("monitoring uses three seconds by default and keeps custom whole-second intervals", () => {
  assert.equal(defaults.interval, 3)
  for (const interval of [3, 4, 7, 60, 120, 3600]) {
    assert.equal(preferencesFrom({ interval }).interval, interval)
  }
  for (const interval of [0, 1, 2, 7.5, 3601, "7"]) {
    assert.equal(preferencesFrom({ interval }).interval, defaults.interval)
  }
})

test("migrates the old font, respects terminal updates and resets", () => {
  const saved = preferencesFrom({ font: 18, language: "zh", theme: "dark", timeout: 3 })
  assert.equal(saved.terminal["font-size"], "18")
  const changed = preferencesFrom({ terminal: { "font-size": "17.5" } }, saved)
  assert.equal(changed.font, 17.5)
  assert.equal(changed.timeout, 3)
  assert.equal(preferencesFrom({ terminal: {} }, changed).font, 14)
  assert.deepEqual(defaults.terminal, {})
})
test("country flag lookups are on by default and accept only booleans", () => {
  assert.equal(defaults.regionFlags, true)
  assert.equal(preferencesFrom({ regionFlags: false }).regionFlags, false)
  assert.equal(preferencesFrom({ regionFlags: "false" }).regionFlags, true)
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

test("a failed save rolls back the whole preference batch and reaches quit once", async () => {
  const failure = new Error("write failed")
  const errors = [], seen = [], saves = []
  const queue = createPreferenceQueue(defaults, async (changes) => {
    saves.push(changes)
    throw failure
  }, (prefs) => seen.push(prefs), (error) => errors.push(error))
  const loaded = { ...defaults, theme: "light" }
  queue.replace(loaded)
  queue.write({ theme: "dark" })
  queue.write({ monitor: false })
  assert.equal(seen.at(-1).theme, "dark")
  await queue.settled()
  assert.deepEqual(saves, [{ theme: "dark", monitor: false }])
  assert.deepEqual(seen.at(-1), loaded)
  assert.deepEqual(errors, [failure])
  await assert.rejects(queue.flush(), failure)
  await queue.flush()
})

test("a failed in-flight save preserves newer edits and the previous saved baseline", async () => {
  const pending = Promise.withResolvers()
  const saves = []
  let visible
  const queue = createPreferenceQueue(defaults, async (changes, next, previous) => {
    saves.push({ changes, next, previous })
    if (saves.length === 2) await pending.promise
  }, (prefs) => { visible = prefs }, () => {})
  queue.write({ language: "zh" })
  await queue.flush()
  queue.write({ theme: "dark", glass: false })
  const quit = queue.flush()
  await Promise.resolve()
  queue.write({ theme: "light" })
  queue.write({ timeout: 12 })
  pending.reject(new Error("effect failed"))
  await assert.rejects(quit, /effect failed/)
  assert.equal(queue.busy(), false)
  assert.deepEqual(saves[2].changes, { theme: "light", timeout: 12 })
  assert.deepEqual(saves[2].previous, { ...defaults, language: "zh" })
  assert.deepEqual(saves[2].next, visible)
  assert.deepEqual(visible, { ...defaults, language: "zh", theme: "light", timeout: 12 })
})

test("a rejected terminal update restores its font and settings together", async () => {
  let visible
  const queue = createPreferenceQueue(defaults, async () => {
    throw new Error("too large")
  }, (prefs) => { visible = prefs }, () => {})
  queue.write({ font: 20, terminal: { "font-size": "20" } })
  await assert.rejects(queue.flush(), /too large/)
  assert.deepEqual(visible, defaults)
})
