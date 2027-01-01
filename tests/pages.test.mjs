import { test } from "node:test"
import assert from "node:assert/strict"
import { existsSync, readFileSync } from "node:fs"

const pages = Object.fromEntries(["index", "guide", "download"].map(name =>
  [name + ".html", readFileSync("site/" + name + ".html", "utf8")]))
test("the Pages site works below a project prefix and all internal anchors resolve", () => {
  for (const [file, html] of Object.entries(pages)) {
    for (const [, ref] of html.matchAll(/(?:href|src)="([^"]+)"/g)) {
      if (/^(https:|mailto:)/.test(ref)) continue
      const [part, id] = ref.split("#")
      assert.ok(!ref.startsWith("/") && existsSync("site/" + (part || file)), ref)
      if (id) assert.ok(pages[part || file].includes('id="' + id + '"'), ref)
    }
  }
  for (const id of ["quickstart", "capabilities", "download"])
    assert.ok(pages["index.html"].includes('id="' + id + '"'), id)
})
test("each showcase has two screenshots and a guide section; all installers are static links", () => {
  const scenes = [...pages["index.html"].matchAll(/data-scene="(\w+)"/g)]
  assert.equal(scenes.length, 4)
  for (const [, id] of scenes) {
    for (const lang of ["en","zh"]) assert.ok(existsSync("site/assets/" + id + "-" + lang + ".png"))
    assert.ok(pages["guide.html"].includes('id="' + id + '"'), id)
  }
  for (const suffix of [".msi", ".dmg", ".AppImage", ".deb", "SHA256SUMS"])
    assert.ok(pages["download.html"].includes(suffix + '"'), suffix)
})
