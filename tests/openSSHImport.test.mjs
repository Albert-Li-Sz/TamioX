import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { createRequire } from "node:module"
import { test } from "node:test"
import { createElement } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import ts from "typescript"

// Exercise the actual review component without a desktop bridge or filesystem picker.
const code = readFileSync(new URL("../src/OpenSSHImport.tsx", import.meta.url), "utf8")
const { outputText } = ts.transpileModule(code, {
  compilerOptions: {
    module: ts.ModuleKind.CommonJS,
    jsx: ts.JsxEmit.ReactJSX,
    target: ts.ScriptTarget.ES2022,
  },
})
const require = createRequire(import.meta.url)
const module = {}
new Function("exports", "require", outputText)(module, (name) =>
  name === "./api" ? { t: (s) => s } : require(name),
)
const { initialChoice, candidateStatus, ready, selections, resolvedChoices, SSHReview, scanError } = module
const server = {
  alias: "生产",
  location: ":1",
  address: "fixture.test",
  username: "ops",
  port: 22,
  proxy: "",
  agentSocket: null,
  existing: null,
  jumpCredentials: false,
  suggestedIdentity: null,
  error: null,
  diagnostics: [],
  missingKeys: [],
  identityFiles: [],
  selectableKeys: [],
  publicKeyPaths: [],
}
const scan = (hosts) => ({ hosts, warnings: [], ignored: [], nativeFiles: [], native: false })

function actions({ call, useState = (value) => [value, () => {}] } = {}) {
  const ui = {}
  new Function("exports", "require", outputText)(ui, (name) => {
    if (name === "react") return { useState }
    if (name === "./api") return { t: (s) => s, choosePath: async () => "/fixture/selected", call }
    return require(name)
  })
  return ui
}

function findElement(node, predicate) {
  if (Array.isArray(node)) return node.map((item) => findElement(item, predicate)).find(Boolean)
  if (!node?.props) return
  return predicate(node) ? node : findElement(node.props.children, predicate)
}

test("choosing an SSH file scans that exact path without a second submit", async () => {
  const { SSHInput, PickFile } = actions()
  const calls = []
  const view = SSHInput({
    input: { path: "~/.ssh/config", text: "", system: true, options: {} },
    useDefault: (path) => calls.push(path),
    error: assert.fail,
  })
  const picker = findElement(view, ({ type, props }) => type === PickFile && !props.folder)
  await PickFile(picker.props).props.onClick()
  assert.deepEqual(calls, ["/fixture/selected"])
})

test("saved path selection only loads metadata and resets file access choices", async () => {
  let sources
  let selected
  const calls = []
  const { SSHInput } = actions({
    call: async (command) => {
      calls.push(command)
      return [{ path: "/fixture/previous", aliases: ["old"], system: false, selectedFolder: true }]
    },
    useState: (value) =>
      value === undefined
        ? [
            sources,
            (v) => {
              sources = v
            },
          ]
        : [value, () => {}],
  })
  const view = () =>
    SSHInput({
      input: {
        path: "/fixture/current",
        text: "",
        system: true,
        options: { inspectKeyPaths: true, includeFolder: "/fixture/extra" },
      },
      setInput: (v) => {
        selected = v
      },
      useDefault: assert.fail,
      error: assert.fail,
    })
  const list = findElement(
    view(),
    ({ type, props }) => type === "button" && props.children === "Check saved SSH configurations for changes",
  )
  await list.props.onClick()
  const picker = findElement(view(), ({ type }) => type === "select")
  picker.props.onChange({ target: { value: "0" } })
  assert.deepEqual(calls, ["openssh_sources"])
  assert.equal(selected.path, "/fixture/previous")
  assert.equal(selected.system, false)
  assert.equal(selected.checkSaved, true)
  assert.deepEqual(selected.options, { selectedFolder: true })
})

test("bulk selection excludes replacements and unsupported entries, then clears every approval", () => {
  const view = actions().SSHReview
  const rows = [
    server,
    { ...server, alias: "old", existing: { ...server, id: "old" } },
    { ...server, alias: "blocked", error: "unsupported" },
  ]
  let choices = rows.map(initialChoice)
  const render = () =>
    view({
      scan: scan(rows),
      choices,
      change: (updated) => {
        choices = updated
      },
    })
  const click = (label) =>
    findElement(render(), ({ type, props }) => type === "button" && props.children === label).props.onClick()
  click("Select new servers")
  assert.deepEqual(
    choices.map((choice) => choice.selected),
    [true, false, false],
  )
  choices[1] = { ...choices[1], selected: true, acknowledged: true, replaceExisting: true }
  click("Clear all")
  assert.ok(choices.every((choice) => !choice.selected && !choice.acknowledged && !choice.replaceExisting))
})

test("OpenSSH preselects only ready new hosts and labels each review status", () => {
  const examples = [
    [server, "Needs credentials"],
    [{ ...server, suggestedIdentity: "one" }, "Ready"],
    [{ ...server, suggestedIdentity: "one", proxy: "nc %h %p" }, "Needs review"],
    [{ ...server, existing: { ...server, id: "existing" } }, "Already saved"],
    [{ ...server, error: "Unsupported configuration" }, "Unsupported"],
    [{ ...server, agentSocket: "" }, "Needs review"],
  ]
  for (const [entry, status] of examples) {
    const choice = initialChoice(entry)
    assert.equal(candidateStatus(entry, choice), status)
    assert.equal(choice.selected, status === "Ready")
  }
  const agent = initialChoice({ ...server, agentSocket: "" })
  assert.equal(agent.credential, "agent")
  assert.equal(ready(server, { ...agent, selected: true }), false)
})

test("OpenSSH drafts, replacements and jump logins require their own approval", () => {
  const item = { ...server, proxy: "jump", jumpCredentials: true, existing: { ...server, id: "old" } }
  const choice = { ...initialChoice(item), selected: true }
  assert.equal(ready(item, choice), false)
  choice.replaceExisting = true
  assert.equal(ready(item, choice), false)
  choice.approveJumpCredentials = true
  assert.equal(ready(item, choice), false)
  const form = { elements: { namedItem: () => null } }
  assert.equal(selections(scan([item]), [choice], form, true)[0].reviewed, false)
  choice.acknowledged = true
  assert.equal(ready(item, choice), true)
  assert.equal(selections(scan([item]), [choice], form, true)[0].reviewed, true)
})

test("OpenSSH retries reuse the active field without putting its value in choice state", () => {
  const field = { value: "synthetic" }
  const form = { elements: { namedItem: (name) => (name === "sshSecret-0" ? field : null) } }
  const choice = { ...initialChoice(server), selected: true, credential: "password" }
  const submit = () => selections(scan([server]), [choice], form, true)
  assert.equal(submit()[0].secret, field.value)
  assert.equal(submit()[0].secret, "synthetic")
  assert.ok(!JSON.stringify(choice).includes("synthetic"))
  choice.selected = false
  assert.deepEqual(submit(), [])
})

test("native resolution retains matching choices and invalidates old approvals", () => {
  const original = scan([server])
  const chosen = { ...initialChoice(server), selected: true, credential: "password", acknowledged: true }
  const [same] = resolvedChoices(original, original, [chosen])
  assert.equal(same.credential, "password")
  assert.equal(same.acknowledged, false)
  for (const update of [
    { address: "changed.test" },
    { port: 2222 },
    { username: "other" },
    { proxy: "different" },
    { identityFiles: ["new"] },
    { agentSocket: "/new" },
  ]) {
    const [updated] = resolvedChoices(original, scan([{ ...server, ...update }]), [chosen])
    assert.notEqual(updated.credential, "password")
    assert.equal(updated.selected, false)
  }
})

test("source checks start unselected and changed routes require individual approval", () => {
  const item = {
    ...server,
    existing: { ...server, id: "old", proxy: "old-jump" },
    previousSource: { native: false, changed: true },
  }
  const next = { ...server, alias: "new", suggestedIdentity: "saved" }
  const result = { ...scan([item, next]), token: "fresh", missingAliases: ["missing-alias"] }
  const choices = module.scanChoices(result, true)
  assert.ok(choices.every((choice) => !choice.selected))
  const replacement = { ...choices[0], credential: "keep", selected: true, replaceExisting: true }
  assert.equal(ready(item, replacement), false)
  assert.equal(ready(item, { ...replacement, acknowledged: true }), true)
  const html = renderToStaticMarkup(
    createElement(SSHReview, {
      scan: result,
      choices,
      catalog: { identities: [], snippets: [] },
      rescan: () => {},
    }),
  )
  for (const text of [
    "old-jump",
    "Direct connection",
    "missing-alias",
    "Rescan configuration files",
    "Configuration files changed since import",
    "Destination or route differs",
  ]) {
    assert.ok(html.includes(text))
  }
  const after = { ...result, hosts: [item, { ...next, address: "different.test" }] }
  assert.ok(resolvedChoices(result, after, choices, true).every((choice) => !choice.selected))
})

test("previous native resolution prompts for new trust or a static scan before credentials", () => {
  const item = { ...server, previousSource: { native: true, changed: null } }
  const result = { ...scan([item]), token: "review", nativeFiles: ["/fixture/config"] }
  const props = { scan: result, choices: [initialChoice(item)], catalog: { identities: [], snippets: [] } }
  const html = renderToStaticMarkup(createElement(SSHReview, props))
  assert.ok(html.includes("Continue with the static scan"))
  assert.ok(!html.includes("sshCandidate"))
  const view = actions().SSHReview(props)
  const trust = findElement(
    view,
    ({ type, props }) => type === "button" && props.children === "Trust and resolve",
  )
  assert.equal(trust.props.disabled, true)
  const resolved = renderToStaticMarkup(
    createElement(SSHReview, {
      ...props,
      scan: { ...result, native: true },
    }),
  )
  assert.ok(resolved.includes("No file history for this older import"))
  assert.ok(!resolved.includes("Trust and resolve"))
})

test("OpenSSH displays every diagnostic, missing file and location without echoing source lines", () => {
  const item = {
    ...server,
    error: "Unsupported policy",
    diagnostics: ["Notice one", "Notice two"],
    missingKeys: [0],
    identityFiles: ["missing-file"],
  }
  const html = renderToStaticMarkup(
    createElement(SSHReview, {
      scan: scan([item]),
      choices: [initialChoice(item)],
      catalog: { identities: [], snippets: [] },
    }),
  )
  for (const text of ["生产", "Unsupported policy", "Notice one", "Notice two", "missing-file", "Line 1"]) {
    assert.ok(html.includes(text))
  }
  const syntax = "Check SSH configuration syntax, quoting and line lengths."
  assert.equal(scanError(syntax + " :7"), syntax + " Line 7")
  assert.equal(scanError(syntax + " fixture:12"), syntax + " fixture:12")
})
