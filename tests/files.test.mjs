import { test } from "node:test"
import assert from "node:assert/strict"
import {
  child,
  crumbs,
  emptyHistory,
  fileKind,
  fileTargets,
  listedFolder,
  loginAccounts,
  replacedSession,
  serverChanged,
  sessionRejected,
  terminalFolder,
  validLocation,
  validTransfer,
  sameFolder,
  planTransfers,
  selectRows,
  transferRequests,
  visibleEntries,
  visited,
} from "../src/fileOperations.ts"
import {
  activeTransfer,
  clearable,
  retryable,
  secondsLeft,
  transferArguments,
  transferPhase,
  TransferQueue,
} from "../src/fileQueue.ts"
import { afterReadError, arrivalPane, toggleHiddenShortcut } from "../src/filePaneModel.ts"
import { dropFolder, fileSize, fileTimestamp, nextSelectable, validItemName } from "../src/fileTableModel.ts"

const primary = { id: "a", address: "mock.invalid", port: 22, username: "sample", auth: "agent" }
const known = { "[mock.invalid]:22": "fixture-pin" }
const binding = { ...verified().get("a"), session: "fixture-session", account: primary.username }
const remote = { host: "a", path: "/work", binding }
const local = { host: null, path: "/home" }
function entry(name, fields = {}) {
  return {
    name,
    version: "fixture-source",
    dir: false,
    link: false,
    hidden: false,
    size: 1000,
    modified: 0,
    permissions: "-rw-r--r--",
    ...fields,
  }
}
function request(name, fields = {}) {
  return {
    entry: entry(name),
    from: local,
    to: remote,
    owner: "a",
    moveItem: false,
    collision: "fail",
    reservation: JSON.stringify([remote.host, remote.path, name]),
    ...fields,
  }
}

test("file navigation preserves roots for Unix, drives and network shares", () => {
  for (const [path, paths] of [
    ["/", ["/"]],
    ["/home/a\\b", ["/", "/home", "/home/a\\b"]],
    ["C:\\work\\logs", ["C:\\", "C:\\work", "C:\\work\\logs"]],
    ["\\\\nas\\share\\work", ["\\\\nas\\share\\", "\\\\nas\\share\\work"]],
    ["\\\\?\\C:\\work", ["\\\\?\\C:\\", "\\\\?\\C:\\work"]],
    ["\\\\?\\UNC\\nas\\share\\work", ["\\\\?\\UNC\\nas\\share\\", "\\\\?\\UNC\\nas\\share\\work"]],
  ]) {
    assert.deepEqual(
      crumbs({ host: null, path }).map((c) => c.path),
      paths,
    )
  }
  assert.equal(child({ host: null, path: "C:\\" }, "file"), "C:\\file")
  assert.equal(child({ host: null, path: "C:/" }, "file"), "C:\\file")
  assert.equal(child({ host: null, path: "/folder\\a" }, "file"), "/folder\\a/file")
  assert.equal(child({ host: "s", path: "/" }, "file"), "/file")
  const home = visited(emptyHistory, "/home")
  const next = visited(home, "/home/logs")
  assert.equal(visited(next, "/home/logs"), next)
  const back = visited(next, "/home", -1)
  assert.deepEqual(visited(back, "/home/logs", 1), next)
  assert.deepEqual(visited(back, "/work"), { paths: ["/home", "/work"], index: 1 })
})

test("file sorting keeps folders first, honors native hidden flags and selects ranges by visible order", () => {
  const entries = [
    entry(".env"),
    entry("a10"),
    entry("a2"),
    entry("z", { dir: true }),
    entry("hidden", { hidden: true }),
  ]
  const visible = visibleEntries(entries, "", false, "name", true)
  assert.deepEqual(
    visible.map((e) => e.name),
    ["z", "a2", "a10"],
  )
  assert.deepEqual(
    visibleEntries(entries, "", false, "name", false).map((e) => e.name),
    ["z", "a10", "a2"],
  )
  assert.deepEqual(
    visibleEntries(entries, " A ", true, "size", true).map((e) => e.name),
    ["a10", "a2"],
  )
  assert.equal(visibleEntries(entries, "", true, "modified", false).length, 5)
  const selected = selectRows(visible, new Set(), "z", "a10", false, true)
  assert.deepEqual([...selected], ["z", "a2", "a10"])
  assert.deepEqual([...selectRows(visible, selected, "a2", "a10", true, false)], ["z", "a10"])
  assert.equal(fileKind(entry(".env")), "File")
  assert.equal(fileKind(entry("run.SH")), "Script")
  assert.equal(fileKind(entry("name.png", { link: true })), "Link")
})

test("file conflicts protect pending destinations and only replace confirmed items", () => {
  const folder = entry("docs", { dir: true })
  const sources = [
    { from: local, entry: folder },
    { from: local, entry: entry("a") },
  ]
  const check = planTransfers(sources, remote, [folder], [], false)
  assert.equal(check.merge, true)
  assert.equal(check.replace, true)
  assert.deepEqual(
    transferRequests(check.plan, remote, "a", false, "merge").map((j) => j.collision),
    ["merge", "fail"],
  )
  assert.deepEqual(
    transferRequests(check.plan, remote, "a", false, "skip").map((j) => j.collision),
    ["skip", "fail"],
  )
  assert.equal(planTransfers(sources, remote, [folder], [], true).merge, false)
  assert.equal(planTransfers(sources, local, [folder], [], false).replace, false)
  assert.equal(planTransfers(sources, remote, [folder], [request("docs")], false).replace, false)
  const duplicate = planTransfers([...sources, sources[1]], remote, [], [], false)
  assert.equal(duplicate.conflicts.length, 1)
  assert.equal(duplicate.replace, false)
  assert.equal(planTransfers(sources, remote, [entry("a", { link: true })], [], false).replace, false)
})

function fixture() {
  const started = [],
    stopped = [],
    finished = []
  const queue = new TransferQueue(
    (job, send) => {
      started.push({ job, send })
      return () => stopped.push(job.id)
    },
    (job) => finished.push(job),
  )
  return { queue, started, stopped, finished }
}

test("file queue shares two real slots across sessions, releases them only on completion", () => {
  const { queue, started, stopped, finished } = fixture()
  queue.enqueue([request("a"), request("b", { owner: "b" }), request("c"), request("d", { owner: "c" })])
  assert.equal(started.length, 2)
  assert.equal(queue.hasActive("b"), true)
  queue.cancel(undefined, "a")
  assert.deepEqual(
    queue.snapshot().map((j) => j.state),
    ["cancelling", "running", "cancelled", "queued"],
  )
  assert.equal(stopped.length, 1)
  assert.equal(started.length, 2)
  started[0].send({ type: "end", value: "Cancelled" })
  assert.equal(started.length, 3)
  assert.equal(started[2].job.entry.name, "d")
  assert.equal(queue.hasActive("a"), false)
  queue.clear()
  assert.equal(queue.snapshot().length, 2)
  started[0].send({ type: "end", value: "" })
  assert.equal(finished.length, 1)
  started[1].send({ type: "end", value: "Network error" })
  const failed = queue.snapshot()[0]
  assert.equal(failed.state, "failed")
  queue.enqueue([request("b", { owner: "b" })], failed.id)
  assert.equal(started.length, 4)
  assert.notEqual(started[3].job.id, failed.id)
  queue.cancel()
  assert.equal(stopped.length, 3)
})

test("file queue reports totals, target names and ETA, serializes conflicting names", () => {
  const { queue, started, finished } = fixture()
  queue.enqueue([
    request("file"),
    request("file", { collision: "keepBoth" }),
    request("skip", { collision: "skip" }),
  ])
  assert.equal(started.length, 1)
  assert.equal(queue.snapshot()[2].state, "skipped")
  const { send } = started[0]
  send({ type: "status", value: '{"total":2000,"name":"child","targetName":"file 2"}' })
  send({ type: "progress", value: 500 })
  const job = queue.snapshot()[0]
  assert.equal(job.total, 2000)
  assert.equal(job.currentFile, "child")
  assert.equal(job.targetName, "file 2")
  assert.equal(secondsLeft({ ...job, speed: 100 }), 15)
  assert.equal(secondsLeft({ ...job, speed: 0 }), undefined)
  send({ type: "end", value: "" })
  assert.equal(finished[0].state, "done")
  assert.equal(started.length, 2)
  started[1].send({ type: "end", value: "" })
  assert.equal(queue.hasActive(), false)
  queue.clear()
  assert.deepEqual(queue.snapshot(), [])
})

test("file cancellation preserves real commit and recovery outcomes and retry clears stale fields", () => {
  const { queue, started } = fixture()
  queue.enqueue([request("ok"), request("recover")])
  queue.cancel()
  started[0].send({ type: "end", value: "" })
  started[1].send({ type: "status", value: '{"targetName":"recover 2","name":"partial"}' })
  started[1].send({ type: "end", value: "Recovery required\n/stage" })
  const [ok, failed] = queue.snapshot()
  assert.equal(ok.state, "done")
  assert.equal(failed.state, "failed")
  assert.equal(failed.error, "Recovery required\n/stage")
  const { plan } = planTransfers([failed], remote, [], [], false)
  queue.enqueue(transferRequests(plan, remote, "b", false, "fail"), failed.id)
  const retry = started[2].job
  assert.equal(retry.owner, "b")
  assert.equal(retry.targetName, undefined)
  assert.equal(retry.error, undefined)
  assert.equal(retry.currentFile, undefined)
})

test("file queue releases failed starts and handles synchronous close without promoting cancelled jobs", () => {
  let started = 0
  const queue = new TransferQueue(
    (job, send) => {
      started++
      if (job.entry.name === "bad") throw Error("bad source")
      return () => send({ type: "end", value: "Cancelled" })
    },
    () => {},
  )
  queue.enqueue(["bad", "a", "b", "c", "d"].map((name) => request(name)))
  assert.equal(started, 3)
  queue.cancel()
  assert.equal(started, 3)
  assert.deepEqual(
    queue.snapshot().map((j) => j.state),
    ["failed", "cancelled", "cancelled", "cancelled", "cancelled"],
  )
  assert.equal(queue.hasActive(), false)
})

test("file queue reports one background outcome for a multi-item operation", () => {
  const started = [],
    notices = []
  const queue = new TransferQueue(
    (job, onEvent) => {
      started.push(onEvent)
      return () => onEvent({ type: "end", value: "Cancelled" })
    },
    (_job, success) => {
      if (success !== undefined) notices.push(success)
    },
  )
  queue.enqueue(["one", "two", "three"].map((name) => request(name)))
  started[0]({ type: "end", value: "failed" })
  started[1]({ type: "end", value: "" })
  assert.deepEqual(notices, [])
  started[2]({ type: "end", value: "" })
  assert.deepEqual(notices, [false])
  queue.enqueue([request("x"), request("y")])
  queue.cancel()
  assert.deepEqual(notices, [false])
  queue.enqueue([request("finished")])
  started[5]({ type: "end", value: "" })
  assert.deepEqual(notices, [false, true])
})

test("file quit guard waits for worker cleanup and retains stalled jobs after timeout", async () => {
  const { queue, started, stopped } = fixture()
  queue.enqueue(["one", "two", "three"].map((name) => request(name)))
  const waiting = queue.cancelAndWait(500)
  assert.equal(stopped.length, 2)
  assert.equal(queue.hasActive(), true)
  started[0].send({ type: "end", value: "Cancelled" })
  assert.equal(queue.hasActive(), true)
  started[1].send({ type: "end", value: "Cancelled" })
  assert.equal(await waiting, true)
  assert.equal(await queue.cancelAndWait(1), true)
  queue.enqueue([request("stalled")])
  assert.equal(await queue.cancelAndWait(1), false)
  assert.equal(queue.hasActive(), true)
  started[2].send({ type: "end", value: "Cancelled" })
  assert.equal(queue.hasActive(), false)
})

function verified(hosts = [primary], pins = known, identities = []) {
  return fileTargets(hosts, pins, (h) => "[" + h.address.toLowerCase() + "]:" + h.port, identities)
}
test("file views reject a removed, replaced, untrusted or pending host on either side", () => {
  assert.equal(validLocation(remote, verified()), true)
  assert.equal(validLocation(local, verified([])), true)
  assert.equal(validLocation({ ...remote, binding: undefined }, verified()), false)
  const upload = request("a")
  const download = { ...upload, from: remote, to: local }
  for (const targets of [
    verified([]),
    verified([{ ...primary, id: "b" }]),
    verified([{ ...primary, username: "changed" }]),
    verified([{ ...primary, address: "other.invalid" }], { "[other.invalid]:22": binding.fingerprint }),
    verified([{ ...primary, port: 2222 }], { "[mock.invalid]:2222": binding.fingerprint }),
    verified([{ ...primary, auth: "pending" }]),
    verified([{ ...primary, auth: "identity", identity: "another" }]),
    verified([{ ...primary, proxy: "changed" }]),
    verified([{ ...primary, agentSocket: "other-agent" }]),
    verified([primary], {}),
    verified([primary], { [binding.endpoint]: "other-pin" }),
  ]) {
    assert.equal(validLocation(remote, targets), false)
    assert.equal(validTransfer(upload, targets), false)
    assert.equal(validTransfer(download, targets), false)
  }
  assert.equal(validLocation(remote, verified([{ ...primary, name: "renamed" }])), true)
  const wire = JSON.parse(
    JSON.stringify(verified([{ ...primary, proxy: "changed", agentSocket: "mock" }]).get("a")),
  )
  assert.deepEqual(Object.keys(wire).sort(), ["endpoint", "fingerprint", "host", "username"])
  assert.equal(sameFolder(remote, { ...remote, binding: { ...binding, username: "other" } }), false)
})

test("only the granting pane carries temporary access across SFTP reads", () => {
  const elevated = { ...remote, sudo: "pane-grant" }
  const listing = { path: "/restricted", entries: [], parent: "/", binding }
  assert.equal(listedFolder(elevated, listing).sudo, "pane-grant")
  assert.equal(listedFolder(remote, listing).sudo, undefined)
  assert.equal(validLocation(elevated, verified()), true)
  assert.equal(validLocation({ ...local, sudo: "pane-grant" }, verified()), false)
  assert.equal(validLocation({ ...elevated, binding: verified().get(primary.id) }, verified(), true), false)
  assert.equal(terminalFolder(elevated, { path: "/work", serial: 1, account: primary.username }), undefined)
  assert.throws(() => listedFolder(elevated, { ...listing, binding: { ...binding, session: "different" } }))
})

test("file navigation establishes a backend session only on first read and never retargets it", () => {
  const first = { host: primary.id, path: "", binding: verified().get(primary.id) }
  const listing = { path: "/work", entries: [], parent: "/", binding }
  assert.equal(validLocation(first, verified(), true), true)
  assert.equal(validLocation(first, verified()), false)
  assert.deepEqual(listedFolder(first, listing), remote)
  assert.deepEqual(listedFolder(remote, { ...listing, path: "/nested" }), { ...remote, path: "/nested" })
  for (const b of [
    undefined,
    first.binding,
    { ...binding, session: "replacement" },
    { ...binding, account: undefined },
    { ...binding, account: "   " },
    { ...binding, account: "other" },
    { ...binding, host: "other" },
    { ...binding, fingerprint: "changed" },
  ]) {
    assert.throws(
      () => listedFolder(remote, { ...listing, binding: b }),
      (e) => e === serverChanged,
    )
  }
})

test("catalog refresh validates each active transfer against its own protocol", () => {
  const ftp = { protocol: "ftp", port: 21, username: "ftp-user", auth: "password" }
  const mixed = { ...primary, protocol: "ssh", protocols: ["ssh", "ftp"], connections: [ftp] }
  const pane = verified([{ ...mixed, ...ftp }])
  const destination = {
    host: primary.id, path: "/", protocol: "ftp",
    binding: { ...pane.get(primary.id), session: "ftp-session", account: "ftp-user" },
  }
  const job = request("upload", { to: destination })
  assert.equal(validTransfer(job, verified([mixed])), true)
  assert.equal(validTransfer(job, verified([mixed], {})), true)
  assert.equal(validTransfer(job, verified([primary])), false)
  assert.equal(validTransfer(job, verified([{ ...mixed, connections: [{ ...ftp, port: 2121 }] }])), false)
  assert.equal(validLocation({ ...destination, protocol: "ssh" }, pane), false)
  assert.equal(validLocation({ ...remote, protocol: "ssh" }, verified([mixed])), true)
})

test("file navigation keeps the selected protocol on every listed folder", () => {
  const ftpHost = { ...primary, protocol: "ftp", port: 21, username: "ftp-user" }
  const ftpBase = verified([ftpHost], {}).get("a")
  const ftpBinding = { ...ftpBase, protocol: "ftp", session: "ftp-session", account: "ftp-user" }
  const ftp = { host: "a", path: "/", protocol: "ftp", binding: ftpBinding }
  const listed = listedFolder(ftp, {
    path: "/nested",
    binding: ftpBinding,
  })
  assert.equal(listed.protocol, "ftp")
  assert.equal(listed.path, "/nested")
  const job = transferArguments({
    ...request("upload", { to: listed }),
    id: "job",
    batch: "batch",
    sharedBatch: true,
  })
  assert.equal(job.to.protocol, "ftp")
})

const automatic = [
  { id: "one", username: "alice", automatic: true },
  { id: "two", username: "bob", automatic: true },
]

test("retiring one automatic login clears its folders and transfers without redirecting other users", () => {
  const host = { ...primary, username: "", auth: "auto" }
  const initial = { host: "a", path: "", binding: verified([host], known, automatic).get("a") }
  const dir = { path: "/home/alice", serial: 1, account: "alice" }
  const first = terminalFolder(initial, dir)
  const alice = listedFolder(first, { path: dir.path, binding: { ...first.binding, session: "first" } })
  const bob = listedFolder(initial, {
    path: "/home/bob",
    binding: { ...initial.binding, session: "second", account: "bob" },
  })
  const [one, two] = automatic
  for (const identities of [[two], [{ ...one, automatic: false }, two], [{ ...one, username: "new" }, two]]) {
    const targets = verified([host], known, identities)
    const fresh = { ...initial, binding: targets.get("a") }
    assert.equal(terminalFolder(fresh, dir), undefined)
    assert.equal(validLocation(first, targets, true), false)
    assert.equal(validLocation(alice, targets), false)
    assert.equal(validTransfer(request("upload", { to: alice }), targets), false)
    assert.equal(validTransfer(request("download", { from: alice, to: local }), targets), false)
    assert.equal(validLocation(fresh, targets, true), true)
    assert.equal(validLocation(bob, targets), true)
    assert.equal(terminalFolder(fresh, { ...dir, account: "bob", path: "/home/bob" }).path, "/home/bob")
    assert.throws(() => listedFolder(fresh, { path: dir.path, binding: alice.binding }))
  }
  assert.equal(validLocation(alice, verified([host], known, [two, { ...one, id: "new" }])), true)
  assert.equal(verified([host]).has(host.id), false)
  assert.deepEqual([...loginAccounts({ ...host, username: "shared" }, automatic)], ["shared"])
  assert.deepEqual([...loginAccounts({ ...host, auth: "identity", identity: "two" }, automatic)], ["bob"])
  assert.equal(JSON.stringify(initial.binding).includes("alice"), false)
})

test("terminal directories constrain the first read and never cross SSH accounts", () => {
  const auto = { ...primary, username: "", auth: "auto" }
  const targets = verified([auto], known, automatic)
  const initial = { host: "a", path: "", binding: targets.get("a") }
  const dir = { path: "/srv/shared", serial: 1, account: "alice" }
  const first = terminalFolder(initial, dir)
  assert.equal(first.path, dir.path)
  assert.equal(first.binding.account, "alice")
  assert.equal(first.binding.session, undefined)
  assert.equal(initial.binding.account, undefined)
  assert.equal(validLocation(first, targets, true), true)
  assert.equal(validLocation(first, targets), false)
  const listing = { path: dir.path, binding: { ...first.binding, session: "alice-session" } }
  const current = listedFolder(first, listing)
  assert.equal(current.binding.account, "alice")
  assert.equal(validLocation(current, targets), true)
  assert.equal(terminalFolder(current, dir).binding.session, "alice-session")
  assert.equal(terminalFolder(local, dir), undefined)
  assert.equal(terminalFolder(remote, dir), undefined)
  assert.equal(terminalFolder(remote, { ...dir, account: primary.username }).path, dir.path)
  for (const account of [undefined, "", " ", "bob", "Alice"]) {
    assert.equal(terminalFolder(current, { ...dir, account }), undefined)
    if (!account?.trim()) assert.equal(terminalFolder(initial, { ...dir, account }), undefined)
    assert.throws(
      () => listedFolder(first, { ...listing, binding: { ...listing.binding, account } }),
      (e) => e === serverChanged,
    )
  }
  for (const path of ["relative", "/srv/logs\nfoo", "/srv/\u0000"])
    assert.equal(terminalFolder(initial, { ...dir, path }), undefined)
  assert.equal(sessionRejected("The SSH account changed. Reopen the connection."), true)
  assert.equal(sessionRejected("Folder not found"), false)
})

test("switching automatic accounts retires both sides of old transfers and blocks stale relays", () => {
  const auto = { ...primary, username: "", auth: "auto" }
  const targets = verified([auto], known, automatic)
  const first = { host: "a", path: "", binding: targets.get("a") }
  const bound = (account, session) =>
    listedFolder(first, { path: "/same", binding: { ...first.binding, account, session } })
  const alice = bound("alice", "first")
  const bob = bound("bob", "second")
  assert.equal(sameFolder(alice, bob), false)
  assert.equal(replacedSession(alice, bob), true)
  assert.equal(replacedSession(alice, { ...alice, path: "/next" }), false)
  assert.equal(replacedSession(local, bob), false)
  assert.equal(replacedSession(alice, bound("alice", "new")), true)
  assert.equal(validTransfer(request("move", { from: alice, to: bob }), targets), false)
  assert.equal(
    validTransfer(request("move", { from: alice, to: { ...alice, path: "/next" } }), targets),
    true,
  )
  assert.equal(validLocation({ ...alice, binding: { ...alice.binding, account: undefined } }, targets), false)
  const { queue, started, stopped } = fixture()
  queue.enqueue([
    request("up", { to: alice }),
    request("down", { from: alice, to: local }),
    request("held", { to: alice }),
    request("new", { to: bob }),
  ])
  queue.invalidate((job) => replacedSession(job.from, bob) || replacedSession(job.to, bob))
  assert.equal(stopped.length, 2)
  started[0].send({ type: "end", value: "Cancelled" })
  started[1].send({ type: "end", value: "Cancelled" })
  assert.equal(started.length, 3)
  assert.equal(started[2].job.entry.name, "new")
  assert.equal(started[2].job.to.binding.account, "bob")
  started[2].send({ type: "end", value: "" })
})

test("file queue revocation removes retry history, stops both directions and never promotes stale queued work", () => {
  const { queue, started, stopped } = fixture()
  const replacement = { ...remote, host: "b", binding: { ...binding, host: "b" } }
  const now = verified([{ ...primary, id: "b" }])
  queue.enqueue([
    request("earlier"),
    request("up"),
    request("down", { from: remote, to: local }),
    request("relay", { from: replacement, to: remote }),
    request("current", { to: replacement }),
  ])
  started[0].send({ type: "end", value: "failed" })
  queue.invalidate((job) => !validTransfer(job, now))
  assert.equal(stopped.length, 2)
  assert.equal(started.length, 3)
  assert.equal(queue.snapshot().filter((job) => !job.invalidated).length, 1)
  assert.equal(
    queue.snapshot().some((job) => job.entry.name === "earlier"),
    false,
  )
  started[1].send({ type: "end", value: "Cancelled" })
  started[2].send({ type: "end", value: "Cancelled" })
  assert.equal(started.length, 4)
  assert.equal(started[3].job.entry.name, "current")
  started[3].send({ type: "end", value: "" })
  assert.equal(queue.hasActive(), false)
})

test("file pane arrival follows the matching server and accepts shifted Period keyboards", () => {
  assert.equal(arrivalPane("a", [remote, local]), 0)
  assert.equal(arrivalPane("a", [remote, remote]), 1)
  assert.equal(arrivalPane("a", [remote, {}]), 0)
  assert.equal(arrivalPane("b", [remote, local]), undefined)
  for (const key of [".", ">"]) {
    assert.equal(toggleHiddenShortcut({ key, ctrlKey: true, shiftKey: true }), true)
    assert.equal(toggleHiddenShortcut({ key, metaKey: true, shiftKey: true }), true)
    assert.ok(!toggleHiddenShortcut({ key, metaKey: true }))
  }
  assert.equal(toggleHiddenShortcut({ key: "。", code: "Period", shiftKey: true, metaKey: true }), true)
})

test("failed first reads allow terminal navigation without granting operations on stale listings", () => {
  const initial = { host: primary.id, path: "/denied", binding: verified().get(primary.id) }
  const failed = afterReadError(undefined, initial, false)
  assert.equal(failed.listing, undefined)
  const next = { path: "/work", serial: 2, account: primary.username }
  assert.equal(terminalFolder(failed.folder, next).path, "/work")
  assert.equal(terminalFolder(failed.folder, { ...next, account: "other" }), undefined)
  const listing = { entries: [entry("old")], binding, path: remote.path, parent: "/" }
  const loaded = { listing, folder: remote }
  assert.equal(afterReadError(loaded, { ...remote, path: "/denied" }, false), loaded)
  assert.deepEqual(afterReadError(loaded, remote, false), { folder: remote })
  assert.deepEqual(afterReadError(loaded, remote, true), { folder: remote })
})

test("unavailable rows stay visible and are skipped by keyboard, range selection and transfer", () => {
  const special = entry("pipe", { unavailable: "Special file" })
  const items = [entry("a"), special, entry("z")]
  assert.deepEqual(visibleEntries(items, "", false, "name", true), items)
  assert.deepEqual([...selectRows(items, new Set(), "z", "a", false, true)], ["a", "z"])
  assert.equal(selectRows(items, new Set(), "pipe", undefined, false, false).size, 0)
  assert.equal(nextSelectable(items, false, 1, 1), 2)
  assert.equal(nextSelectable(items, true, 2, -1), 1)
  assert.equal(nextSelectable([special], false, 0, 1), -1)
  assert.equal(nextSelectable([special], true, 1, -1), 0)
  const { plan } = planTransfers([{ entry: special, from: local }], remote, [], [], false)
  assert.throws(() => transferRequests(plan, remote, "a", false, "fail"), /Special file/)
  assert.equal(
    planTransfers([{ entry: entry("pipe"), from: local }], remote, [special], [], false).replace,
    false,
  )
})

test("file table displays decimal sizes, timestamps before 1970 and stable ties", () => {
  assert.equal(fileSize(999), "999 B")
  assert.equal(fileSize(1_000_000), "1.0 MB")
  assert.equal(fileSize(250_900_000), "251 MB")
  assert.equal(fileSize(1e15), "1.0 PB")
  assert.equal(fileTimestamp(0).valueOf(), 0)
  assert.equal(fileTimestamp(-42).valueOf(), -42000)
  assert.equal(fileTimestamp(null), undefined)
  assert.equal(fileTimestamp(Infinity), undefined)
  const dirs = [entry("z", { dir: true, size: 40 }), entry("a", { dir: true, size: 2 })]
  for (const sort of ["size", "modified", "kind"])
    for (const ascending of [true, false])
      assert.deepEqual(visibleEntries(dirs, "", true, sort, ascending), dirs)
})

test("file naming follows local and remote platform constraints", () => {
  for (const name of [".", "..", "   ", "x/y", "x\0y"]) assert.equal(validItemName(name, false, false), false)
  assert.equal(validItemName("a\\b", true, false), true)
  assert.equal(validItemName("a\\b", false, true), false)
  for (const name of ["CON.txt", "Lpt2", "test:stream", "logs?"]) {
    assert.equal(validItemName(name, true, true), false)
    assert.equal(validItemName(name, false, true), true)
  }
})

test("file drop zones accept only the empty list, breadcrumbs and directory rows", () => {
  const zone = (name, fbFolder) => ({
    closest: (selector) =>
      selector.includes("." + name) || (fbFolder && selector.includes("[data-fb-folder]"))
        ? { dataset: { fbFolder }, classList: { contains: (value) => value === name } }
        : null,
  })
  assert.equal(dropFolder(zone("fb-row"), remote), undefined)
  assert.equal(dropFolder(zone("fb-columns"), remote), undefined)
  assert.equal(dropFolder(zone("fb-head"), remote), undefined)
  assert.equal(dropFolder(zone("fb-scroll"), remote), remote)
  assert.deepEqual(dropFolder(zone("fb-row", "/"), remote), { ...remote, path: "/" })
  assert.deepEqual(dropFolder(zone("fb-crumbs", "/work/sub"), remote), { ...remote, path: "/work/sub" })
})

test("transfer IPC pins the reviewed source and target, including case-insensitive volumes", () => {
  const source = { from: remote, entry: entry("Résumé.txt") }
  const existing = entry("RE\u0301SUME\u0301.TXT", { version: "old-copy" })
  const plan = (to, sensitive) => planTransfers([source], to, [existing], [], false, sensitive)
  assert.equal(plan(local, true).conflicts.length, 0)
  assert.equal(plan(remote, false).conflicts.length, 0)
  const folded = plan(local, false)
  assert.equal(folded.replace, true)
  const [job] = transferRequests(folded.plan, local, "a", false, "replace")
  const wire = transferArguments({ ...job, batch: "fixture-batch", sharedBatch: true, error: "history" })
  assert.deepEqual(wire.confirmation, { source: "fixture-source", target: "old-copy" })
  assert.equal(wire.batch, "fixture-batch")
  assert.ok(!("error" in wire))
  assert.equal(transferArguments({ ...job, sharedBatch: false }).batch, undefined)
  const [fresh] = transferRequests(plan(local, true).plan, local, "a", false, "replace")
  assert.equal(fresh.collision, "fail")
  assert.equal(fresh.confirmation.target, null)
  const windows = { host: null, path: "D:\\folder" }
  assert.equal(plan(windows, undefined).conflicts.length, 1)
  const alias = { ...source, entry: entry(existing.name) }
  const pair = planTransfers([source, alias], local, [], [], false, false)
  const pairJobs = transferRequests(pair.plan, local, "a", false, ["fail", "keepBoth"])
  assert.equal(pairJobs[0].reservation, pairJobs[1].reservation)
  const { queue, started } = fixture()
  queue.enqueue(pairJobs)
  assert.equal(started.length, 1)
  started[0].send({ type: "end", value: "" })
  assert.equal(started.length, 2)
})

test("remote folder conflicts and explicit link skipping protect the target tree", () => {
  const folder = entry("docs", { dir: true })
  const file = entry("docs")
  const check = (from, source, to, move = false) =>
    planTransfers([{ from, entry: source }], to, [folder], [], move)
  const other = { ...remote, path: "/other" }
  assert.equal(check(local, file, remote).replace, false)
  assert.equal(check(remote, file, local).replace, false)
  assert.equal(check(remote, folder, other, true).replace, false)
  const both = check(local, folder, remote)
  assert.equal(both.merge, true)
  assert.equal(both.plan[0].replaceTree, false)
  assert.equal(transferRequests(both.plan, remote, "a", false, "replace")[0].skipLinks, false)
  const target = { host: null, path: "/archive" }
  const { plan } = check(local, folder, target)
  assert.equal(plan[0].replaceTree, true)
  const [safe] = transferRequests(plan, target, "a", false, "merge", false, true)
  assert.equal(safe.skipLinks, true)
  assert.equal(safe.collision, "merge")
  assert.equal(transferRequests(plan, target, "a", false, "replace", false, true)[0].collision, "fail")
  const link = check(local, entry("docs", { link: true }), remote)
  assert.throws(
    () => transferRequests(link.plan, remote, "a", false, "keepBoth", false, true),
    /Symbolic links/,
  )
})

test("batch cancellation and retry only affect unfinished members of the chosen batch", () => {
  const { queue, started, stopped } = fixture()
  queue.enqueue(["a", "b", "c", "d"].map((name) => request(name)))
  queue.enqueue([request("other")])
  started[0].send({ type: "end", value: "" })
  const { batch } = started[0].job
  queue.cancelBatch(batch)
  assert.equal(stopped.length, 2)
  assert.equal(queue.snapshot().filter(activeTransfer).length, 3)
  for (const { send } of started.slice(1, 3)) send({ type: "end", value: "Cancelled" })
  const cancelled = queue.snapshot().filter(retryable)
  assert.deepEqual(
    cancelled.map((job) => job.entry.name),
    ["b", "c", "d"],
  )
  const jobs = transferRequests(
    planTransfers(cancelled, remote, [], [], false).plan,
    remote,
    "b",
    false,
    "fail",
  )
  queue.enqueue(
    jobs,
    cancelled.map((job) => job.id),
  )
  assert.equal(queue.snapshot().length, 5)
  assert.equal(queue.snapshot().filter((job) => job.batch === batch).length, 1)
  assert.equal(queue.snapshot().filter((job) => job.owner === "b").length, 3)
})

test("clearing or retrying a failed row does not turn a batch notification into success", () => {
  for (const mode of ["clear", "retry"]) {
    const notices = [],
      workers = []
    const queue = new TransferQueue(
      (job, send) => {
        workers.push(send)
        return () => {}
      },
      (_, outcome) => {
        if (outcome !== undefined) notices.push(outcome)
      },
    )
    queue.enqueue([request("a"), request("b")])
    workers[0]({ type: "end", value: "read failed" })
    queue.clear()
    const [failed] = queue.snapshot()
    assert.equal(failed.state, "failed")
    if (mode === "clear") queue.clear(failed.id)
    else queue.enqueue([request("a")], failed.id)
    workers[1]({ type: "end", value: "" })
    assert.deepEqual(notices, [false])
    if (mode === "retry") {
      workers[2]({ type: "end", value: "" })
      assert.deepEqual(notices, [false, true])
    }
  }
})

test("transfer phases distinguish directory scans from moves and committed cleanup warnings", () => {
  const { queue, started } = fixture()
  const dir = entry("folder", { dir: true })
  queue.enqueue([
    request("folder", { entry: dir }),
    request("move", { entry: { ...dir, name: "move" }, moveItem: true }),
  ])
  assert.deepEqual(queue.snapshot().map(transferPhase), ["scanning", "moving"])
  const { send } = started[0]
  send({ type: "status", value: '{"total":1000}' })
  assert.equal(transferPhase(queue.snapshot()[0]), "copying")
  const warning = "Transfer complete. Previous items may remain in this folder.\n/stage"
  send({ type: "status", value: JSON.stringify({ warning }) })
  send({ type: "end", value: "" })
  const [done] = queue.snapshot()
  assert.equal(done.state, "done")
  assert.equal(clearable(done), false)
  assert.equal(retryable(done), false)
  queue.clear()
  assert.equal(queue.snapshot()[0], done)
  assert.deepEqual(queue.takeNotices(done.id), [warning])
  assert.equal(queue.hasNotices(), false)
})

test("revoked workers retain recovery paths independently of session history", () => {
  const { queue, started } = fixture()
  queue.enqueue([request("a"), request("b")])
  queue.invalidate(() => true)
  const path = "Transfer interrupted. Recover previous items from this folder.\n/stage"
  const warning = "Transfer complete. Previous items may remain in this folder.\n/stage2"
  started[0].send({ type: "end", value: path })
  started[1].send({ type: "status", value: JSON.stringify({ warning }) })
  started[1].send({ type: "end", value: "" })
  assert.equal(queue.hasActive(), false)
  assert.deepEqual(queue.snapshot(), [])
  assert.equal(queue.hasNotices(), true)
  assert.deepEqual(queue.takeNotices(), [path, warning])
  assert.equal(queue.hasNotices(), false)
})

test("closing every file view leaves a background queue running until another view subscribes", () => {
  const { queue, started, stopped } = fixture()
  let paints = 0
  const closeView = queue.subscribe(() => paints++)
  queue.enqueue(["one", "two", "three"].map((name) => request(name)))
  closeView()
  const previous = paints
  started[0].send({ type: "end", value: "" })
  assert.equal(started.length, 3)
  assert.equal(paints, previous)
  started[1].send({ type: "end", value: "read failed" })
  assert.equal(queue.hasActive(), true)
  const another = queue.subscribe(() => paints++)
  started[2].send({ type: "end", value: "" })
  assert.equal(queue.hasActive(), false)
  assert.equal(stopped.length, 0)
  assert.ok(paints > previous)
  assert.deepEqual(
    queue.snapshot().map((job) => job.state),
    ["done", "failed", "done"],
  )
  another()
})
