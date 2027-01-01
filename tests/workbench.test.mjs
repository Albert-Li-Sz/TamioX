import { test } from "node:test"
import assert from "node:assert/strict"
import { layoutSnapshot, newBook, validBook, restoreSplit } from "../src/workspaceModel.ts"
import { decoded, changes, compareEntries } from "../src/fileReviewModel.ts"
import { diagnosis, routeSummary } from "../src/sshDiagnostics.ts"
import { collect, alarm, networkAlarm } from "../src/historyModel.ts"
import { retryable, runBatch, uncertain } from "../src/batch.ts"

test("layouts keep pane order, active session and positions but not login, clipboard or terminal contents", () => {
  const owner = { host: { id: "node", username: "private-user" }, routes: [
    ...["a", "b"].map(id => ({ id, tool: "terminal", shell: { host: "node", id,
      binding: { pin: "private-pin" }, initial: "private-command", loginOptions: "private-options" } })),
    { id: "f", tool: "files", protocol: "ssh" },
    { id: "m", tool: "monitor" },
    { id: "c", tool: "terminal", shell: { container: { id: "private-container" } } },
  ] }
  const split = { first: "a", second: "b", stacked: true, ratio: 68 }
  const layout = layoutSnapshot([owner], "b", split, { f: { local: "C:\\", remote: "/" }, m: { tab: "Containers" } }, ["b","a","f","m"])
  assert.deepEqual(layout.windows.map(w => w.id), ["b","a","f","m"])
  assert.equal(layout.active, "b")
  assert.equal(layout.windows[2].local, "C:\\")
  assert.equal(layout.windows[3].tab, "Containers")
  assert.doesNotMatch(JSON.stringify(layout), /private-/)
  assert.equal(validBook({ ...newBook(), saved: [layout] }), true)
  assert.equal(validBook({ ...newBook(), version: 2 }), false)
  assert.equal(validBook({ ...newBook(), saved: [{...layout, windows: [{ id: "x", tool: "files", protocol: "ssh" }]}] }), false)
  assert.equal(restoreSplit(split, new Map([["a","t1"]])), undefined)
  assert.deepEqual(restoreSplit({ ...split, ratio: 101 }, new Map([["a","t1"],["b","t2"]])),
    { first: "t1", second: "t2", stacked: true, ratio: 80 })
})

test("local alert settings are validated before use and older workspaces remain readable", () => {
  const base = newBook()
  const settings = { threshold: 95, seconds: 0, cooldown: 5, muted: false }
  assert.ok(validBook(base))
  assert.ok(validBook({ ...base, alerts: { host: settings } }))
  for (const bad of [null, "bad", { ...settings, threshold: 101 }, { ...settings, seconds: -1 }, { ...settings, cooldown: 0 }])
    assert.equal(validBook({ ...base, alerts: { host: bad } }), false)
})

test("file comparison blocks link, device, case and type conflicts", () => {
  const entries = ["a", "A", "CON.txt", "new", "old", "diff"].map(name => ({name, size: 10, modified: 4}))
  const rows = compareEntries([...entries, { name: "link", link: true }],
    [entries[4], { ...entries[5], modified: 8 }], false, true)
  assert.deepEqual(rows.filter(r => r.blocked).map(r => r.entry.name), ["a","A","CON.txt","link"])
  assert.deepEqual(rows.slice(3,6).map(r => r.reason), ["New","Same size and time","Changed"])
  assert.ok(compareEntries([entries[3]], [{...entries[3],dir:true}], true, false)[0].blocked)
  const text = "\uFEFFfirst\r\nold\r\nlast"
  const d = decoded(text)
  assert.equal(d.bom + d.value.replaceAll("\n", d.line), text)
  assert.deepEqual(changes(d.value, d.value.replace("old","new")), { line: 2, removed: ["old"], added: ["new"] })
})

test("SSH diagnostics disclose no raw address, proxy options, keys or secrets", () => {
  for (const reason of ["Could not resolve", "Host key changed.", "Authentication failed", "Connection refused", "Proxy failed", "Unknown"]) {
    assert.doesNotMatch(diagnosis(reason + " private-token\nuser@address:22").join(" "), /private-token|user@address/)
  }
  assert.equal(routeSummary("nc anything -W %h:%p"), -1)
  assert.equal(routeSummary(), 0)
  assert.equal(routeSummary("ssh -F none -o BatchMode=yes -o StrictHostKeyChecking=yes -J a@first:22,b@second:22 -W %h:%p -l c -p 22 -- last"), 3)
})

test("missing samples stay empty, peaks survive and suspended time never triggers an alert", () => {
  assert.deepEqual(collect(collect(undefined, { cpu: 92 }), {cpu: 12, memory: 47}), [92,47,null])
  const rule = { seconds: 6, threshold: 90, cooldown: 1, muted: false }
  const step = (state, n, time) => alarm(state, rule, n, time, 3)
  const a = step({}, 95, 0)
  assert.equal(step(a.state, 95, 60000).event, undefined)
  const b = step(a.state, 95, 6000)
  assert.equal(b.event, "Threshold reached")
  assert.equal(step(b.state, 95, 9000).event, undefined)
  const c = step(b.state, 30, 9000)
  assert.equal(c.event, "Recovered")
  assert.equal(step(step(c.state, 95, 12000).state, 96, 18000).event, undefined)
})

test("pilot and failure pauses do not replay prior work or retry uncertain exits", async () => {
  const requests = Array.from({length: 5}, (_, id) => ({ host: { id: String(id) } }))
  let rows, paused
  const starts = []
  const control = runBatch({ requests, concurrency: 2 }, (r, emit) => {
    starts.push(r.host.id)
    queueMicrotask(() => {
      emit({type:"ready"})
      if (r.host.id !== "2") emit({ type: "status", value: r.host.id === "1" ? "7" : "0" })
      emit({ type: "end", value: "" })
    })
    return () => {}
  }, (result, wait) => { rows = result; paused = wait }, {pilot:true,threshold:1})
  const settle = () => new Promise(r => setImmediate(r))
  await settle()
  assert.deepEqual(starts, ["0"])
  assert.ok(paused)
  control.resume()
  await settle()
  assert.deepEqual(starts, ["0","1","2"])
  assert.ok(paused)
  assert.ok(uncertain(rows[2]))
  assert.deepEqual(retryable(rows), [requests[1]])
  control.resume()
  await settle()
  assert.deepEqual(starts, ["0","1","2","3","4"])
})

test("SSH alerts require transport failures while online and suspend across long gaps", () => {
  const config = { network: true, threshold: 90, seconds: 30, cooldown: 5, muted: false }
  const initial = networkAlarm({}, config, true, true, 1000)
  for (const [online, failure, now] of [[false, true, 31000], [true, null, 31000], [true, true, 91000]]) {
    assert.equal(networkAlarm(initial.state, config, online, failure, now).event, undefined)
  }
  const down = networkAlarm(initial.state, config, true, true, 31000)
  assert.equal(down.event, "Threshold reached")
  assert.equal(networkAlarm(down.state, config, true, true, 33000).event, undefined)
  assert.equal(networkAlarm(down.state, config, true, false, 34000).event, "Recovered")
})
