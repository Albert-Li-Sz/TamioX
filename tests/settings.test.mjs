import test from "node:test"
import assert from "node:assert/strict"
import { createSettingsScroll, matchesSettings, updateSearchKeys, versionLabel } from "../src/settingsModel.ts"
import settings from "../src/i18n/settings.json" with { type: "json" }
import sync from "../src/i18n/sync_ui.json" with { type: "json" }
import updates from "../src/i18n/updates.json" with { type: "json" }

const zh = { ...settings, ...sync, ...updates }
const translate = (key) => zh[key] ?? key

test("settings search matches original keywords, translated notes and conditional actions", () => {
  const general = (title, query) => matchesSettings("General", title, [], query, translate)
  const about = (query) => matchesSettings("About", "Updates", updateSearchKeys(Object.keys(updates)), query, translate)
  assert.ok(general("Appearance", "mode"))
  assert.ok(general("Encrypted sync", "encrypted passphrase"))
  assert.ok(general("Encrypted sync", "口令 同步 立即"))
  assert.ok(general("Encrypted sync", "change… sync"))
  assert.ok(general("Encrypted sync", "sync folder device"))
  assert.ok(about("Every 12 hours"))
  assert.ok(about("12 小时 侧栏"))
  assert.ok(about("预览版 更新通道"))
  assert.ok(about("Skip this version"))
  assert.ok(about("Download update"))
  assert.ok(about("打开安装程序"))
  assert.equal(about("sync passphrase"), false)
  assert.equal(general("Appearance", "mode passphrase"), false)
})

test("settings search combines untranslated and localized words within one group", () => {
  const description = Object.keys(settings).find((key) => key.includes("CPU"))
  assert.ok(description)
  const match = (query) => matchesSettings("Connection", "Monitor", [description], query, translate)
  assert.ok(match(" CPU   磁盘 "))
  assert.ok(match("磁盘 cpu 连接"))
  assert.equal(match("磁盘 cpu 授权"), false)
})

test("sidebar navigation restores the current category, never a different section or a search", () => {
  const restore = createSettingsScroll()
  const first = { scrollTop: 0 }
  const leave = restore(first, "about")
  first.scrollTop = 378
  leave()
  const second = { scrollTop: 0 }
  const leaveAgain = restore(second, "about")
  assert.equal(second.scrollTop, 378)
  leaveAgain()
  const leaveGeneral = restore(second, "general")
  assert.equal(second.scrollTop, 0)
  second.scrollTop = 114
  leaveGeneral()
  const leaveSearch = restore(second, undefined)
  assert.equal(second.scrollTop, 0)
  second.scrollTop = 90
  leaveSearch()
  restore(second, "general")
  assert.equal(second.scrollTop, 0)
})

test("About distinguishes a native build number and a debug build", () => {
  assert.equal(versionLabel("0.3.0", "", false), "0.3.0")
  assert.equal(versionLabel("0.3.0", "0.3.0", false), "0.3.0")
  assert.equal(versionLabel("0.3.0", "42", false), "0.3.0 (42)")
  assert.equal(versionLabel("0.3.0", "42", true), "0.3.0 (42) · Debug")
})
