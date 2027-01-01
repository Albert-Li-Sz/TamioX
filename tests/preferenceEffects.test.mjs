import assert from "node:assert/strict"
import { registerHooks } from "node:module"
import test from "node:test"

// The preferences module uses this stand-in for the Tauri bridge. No desktop
// window, real vault or user preferences are accessed.
export const desktop = true
export const t = (value) => value
export let language = "en"
export function applyLanguage() {}
export let call

test("native appearance and the saved preferences stay consistent on failure and sync", async (context) => {
  const module = new URL("../src/preferences.ts", import.meta.url)
  const hooks = registerHooks({
    resolve(specifier, parent, next) {
      if (parent.parentURL === module.href) {
        if (specifier === "./api") return { shortCircuit: true, url: import.meta.url }
        if (specifier === "./preferenceModel") return next(specifier + ".ts", parent)
      }
      return next(specifier, parent)
    },
  })
  context.after(() => hooks.deregister())
  const dataset = {}
  const window = new EventTarget()
  let reducedMotion = false
  for (const [key, value] of Object.entries({
    window,
    matchMedia: () => ({ matches: reducedMotion }),
    document: { documentElement: { dataset }, hidden: true },
    navigator: { platform: "MacIntel" },
    localStorage: { getItem: () => null },
  })) {
    const original = Object.getOwnPropertyDescriptor(globalThis, key)
    Object.defineProperty(globalThis, key, { configurable: true, value })
    context.after(() => {
      if (original) Object.defineProperty(globalThis, key, original)
      else delete globalThis[key]
    })
  }
  const errors = []
  window.addEventListener("preference-error", (event) => errors.push(event.detail))
  const saved = { theme: "light", glass: true }
  const effects = []
  let failure, delayed
  call = async (command, args) => {
    if (command === failure) {
      failure = undefined
      throw new Error(command + " failed")
    }
    if (command === "preferences") return { ...saved }
    if (command === "set_preferences") Object.assign(saved, args.changes)
    if (command === "set_glass") {
      effects.push(args)
      if (delayed) await delayed.promise
    }
  }
  const prefs = await import(module)
  await prefs.loadPreferences()
  await context.test("country flags precede names once and follow privacy preferences", async () => {
    const host = { id: "abcd1234", name: "Tokyo", address: "8.8.8.8", region: "US" }
    assert.equal(prefs.displayName(host, "none"), "🇺🇸 Tokyo")
    assert.equal(prefs.displayName({ ...host, name: "🇺🇸 Tokyo" }, "none"), "🇺🇸 Tokyo")
    assert.equal(prefs.displayName(host, "sensitive"), "Tokyo")
    assert.equal(prefs.displayName(host, "all"), "Server · abcd1")
    prefs.setPreference("regionFlags", false)
    await prefs.flushPreferences()
    assert.equal(prefs.displayName(host, "none"), "Tokyo")
    prefs.setPreference("regionFlags", true)
    await prefs.flushPreferences()
    assert.equal(prefs.displayName(host, "none"), "🇺🇸 Tokyo")
  })
  for (const command of ["set_preferences", "set_glass"]) {
    failure = command
    prefs.setPreference("glass", false)
    await assert.rejects(prefs.flushPreferences(), /failed/)
    assert.equal(prefs.getPreferences().glass, true)
    assert.equal(dataset.glass, "true")
    assert.equal(saved.glass, true)
    assert.deepEqual(effects.at(-1), { enabled: true, theme: "light" })
  }
  assert.equal(errors.length, 2)

  delayed = Promise.withResolvers()
  saved.theme = "dark"
  prefs.receivePreferences({ ...saved })
  prefs.setPreference("monitor", false)
  await prefs.flushPreferences()
  delayed.resolve()
  await new Promise(setImmediate)
  assert.equal(prefs.getPreferences().theme, "dark")
  assert.equal(dataset.theme, saved.theme)
  assert.equal(saved.monitor, false)
  assert.equal(prefs.getPreferences().monitor, false)

  const delays = []
  const transitions = []
  window.setTimeout = (fn, delay) => {
    delays.push(delay)
    fn()
  }
  document.hidden = false
  document.startViewTransition = (change) => {
    transitions.push({ ...dataset })
    const updateCallbackDone = change()
    return { ready: Promise.resolve(), finished: updateCallbackDone, updateCallbackDone }
  }
  prefs.setPreference("theme", "light")
  await prefs.flushPreferences()
  assert.equal(dataset.theme, "light")
  assert.equal(transitions[0].theme, "dark")
  prefs.setPreference("glass", false)
  await prefs.flushPreferences()
  assert.equal(dataset.glass, "false")
  assert.equal(transitions[1].glass, "true")
  reducedMotion = true
  prefs.setPreference("theme", "system")
  await prefs.flushPreferences()
  assert.equal(dataset.theme, "system")
  assert.deepEqual(delays, [240])
  assert.equal(transitions.length, 2)
})
