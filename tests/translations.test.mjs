import assert from "node:assert/strict"
import { test } from "node:test"
import { auditTranslations, checkTranslations, staticKeys } from "../scripts/check-i18n.mjs"
import { terminalGroups, terminalTitles } from "../src/terminalCatalog.ts"
import { shortcutActions } from "../src/terminalKeyboard.ts"

const catalog = checkTranslations()

test("every static UI key resolves in the shared Chinese dictionary", () => {
  assert.ok(catalog.keys.size > 0)
  assert.deepEqual(catalog.errors, [])
})

test("terminal setting titles, help and shortcut choices resolve when looked up dynamically", () => {
  const labels = new Set(Object.values(terminalTitles))
  for (const group of Object.values(terminalGroups).flat()) {
    labels.add(group.title)
    for (const field of group.fields) {
      labels.add(field.title)
      labels.add(field.help)
      for (const title of Object.values(field.choices ?? {})) labels.add(title)
    }
  }
  for (const action of Object.values(shortcutActions)) {
    labels.add(action.title)
    for (const title of Object.values(action.options ?? {})) labels.add(title)
  }
  assert.deepEqual([...labels].filter((key) => !catalog.translations.has(key)), [])
})

test("a static key can be multiline, escaped, conditional or inside a template expression", () => {
  const code = [
    't( /* label */ "An \\"example\\"", )',
    "t('Don\\'t')",
    't("Load\\u2026")',
    't(`Retry`)',
    'const summary = `${t("Done")} · ${count}`',
    't(state?.name === "active" ? "Stop" : saved ? "Start" : dynamic)',
    't(error || "Failed")',
    't(value ?? "Missing")',
    't(failure || (data ? "Unavailable" : "Checking…"))',
    't(',
    '  "Open",',
    ')',
  ].join("\n")
  assert.deepEqual(staticKeys(code).map(({ key }) => key), [
    'An "example"', "Don't", "Load…", "Retry", "Done", "Stop", "Start", "Failed",
    "Missing", "Unavailable", "Checking…", "Open",
  ])
})

test("comments, dynamic text and unrelated calls are not translation keys", () => {
  const code = [
    '// t("comment")',
    '/* t("block") */',
    "const sample = 't(\"quoted\")'",
    'const example = /t("regex")/',
    'const copy = `t("sample")`',
    't("prefix " + name)',
    't(`Hello ${name}`)',
    't(value ?? "")',
    't(label("argument"))',
    't(item["name"])',
    'object.t("method")',
    'object?.t("optional")',
    'get("unrelated")',
  ].join("\n")
  assert.deepEqual(staticKeys(code), [])
})

test("identical entries can be shared but silent overrides and repeated JSON keys fail", () => {
  const base = { "zh.json": '{"Open":"打开"}' }
  const shared = { ...base, "module.json": '{"Open":"打开"}' }
  assert.deepEqual(auditTranslations(shared, { "view.tsx": 't("Open")' }).errors, [])
  const conflict = { ...base, "other.json": '{"Open":"开放"}' }
  assert.deepEqual(auditTranslations(conflict, {}).errors, ['other.json "Open" conflicts with zh.json'])
  const repeated = { "bad.json": '{"Open":"打开","\\u004fpen":"开启"}' }
  assert.deepEqual(auditTranslations(repeated, {}).errors, ['bad.json repeats "\\u004fpen"'])
})

test("invalid dictionaries and keys inherited from Object cannot enter the shared catalog", () => {
  for (const json of [
    "{", "null", "[]", '{"":"空"}', '{"Name":"  "}', '{"Name":12}', '{"Name":{"zh":"名称"}}',
    '{"__proto__":"原型"}', '{"prototype":"原型"}', '{"constructor":"构造器"}', '{"toString":"字符串"}',
  ]) {
    const result = auditTranslations({ "bad.json": json }, {})
    assert.ok(result.errors.length, json)
    assert.equal(result.translations.size, 0)
  }
})

test("translations preserve named placeholders and their counts in any order", () => {
  const key = "{done} of {total} finished"
  for (const value of ["已完成 {done}", "已完成 {n} / {total}", "{done}/{total} {done}"]) {
    const { errors } = auditTranslations({ "bad.json": JSON.stringify({ [key]: value }) }, {})
    assert.match(errors[0], /placeholders/)
  }
  const good = { "ok.json": JSON.stringify({ [key]: "共 {total} 个，已完成 {done} 个" }) }
  assert.deepEqual(auditTranslations(good, {}).errors, [])
})

test("a missing key is reported once with its first source location", () => {
  const source = 't(ok ?\n "Missing" :\n t("Missing"))\nt("Missing")'
  const { errors } = auditTranslations({}, { "view.tsx": source })
  assert.deepEqual(errors, ['view.tsx:2 missing Chinese translation for "Missing"'])
})
