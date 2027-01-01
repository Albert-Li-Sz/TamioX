import assert from "node:assert/strict"
import { registerHooks } from "node:module"
import { test } from "node:test"

test("Chinese is loaded on demand and a late dictionary cannot override a newer choice", async (ctx) => {
  const api = new URL("../src/api.ts", import.meta.url)
  let loads = 0
  const hooks = registerHooks({
    resolve(specifier, parent, next) {
      if (parent.parentURL === api.href) {
        if (specifier === "./translations") {
          loads++
          return { shortCircuit: true, url: 'data:text/javascript,export default {"Settings":"设置"}' }
        }
        if (specifier.startsWith("./")) return next(specifier + ".ts", parent)
      }
      return next(specifier, parent)
    },
  })
  ctx.after(() => hooks.deregister())
  globalThis.document = { documentElement: {} }
  ctx.after(() => { delete globalThis.document })
  const ui = await import(api)
  await ui.applyLanguage("en")
  assert.equal(loads, 0)
  const first = ui.applyLanguage("zh")
  await ui.applyLanguage("en")
  await first
  assert.equal(ui.t("Settings"), "Settings")
  assert.equal(document.documentElement.lang, "en")
  await ui.applyLanguage("zh")
  assert.equal(ui.t("Settings"), "设置")
  assert.equal(document.documentElement.lang, "zh-CN")
  assert.equal(loads, 1)
})
