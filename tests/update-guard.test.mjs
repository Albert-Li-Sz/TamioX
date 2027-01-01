import test from "node:test"
import assert from "node:assert/strict"
import { guardUpdate, terminalTransfers, noteTerminalTransfer } from "../src/updateGuard.ts"

function fixture() {
  const events = []
  const work = { jobs: new Set(), mcp: 0, transfers: 0, batches: 0, connections: [] }
  const hooks = {
    valid: () => true,
    inspect: async (mode, approved) => {
      events.push(mode)
      const calls = Array.from({ length: work.mcp }, (_, i) => "call-" + i)
      if (mode === "force") assert.deepEqual(approved, calls)
      return { mcp: work.mcp, calls, forwards: [], held: mode === "force" || (mode === "hold" && !work.mcp) }
    },
    local: () => ({ ...work, connections: [...work.connections], jobs: new Set(work.jobs) }),
    wait: async () => "cancel",
    confirm: async () => false,
    preflight: async () => {},
    stopping: () => events.push("preparing"),
    pause: async () => {},
    stop: async () => events.push("stop"),
    finish: async () => events.push("finish"),
    timeout: 5000,
  }
  return { events, hooks, work }
}

test("update waits for transfers, queued batch commands and MCP before asking about active connections", async () => {
  const { work, hooks, events } = fixture()
  Object.assign(work, { transfers: 1, batches: 1, mcp: 1, connections: [{ id: "ssh" }, { id: "forward" }] })
  const queue = ["transfers", "batches", "mcp"]
  hooks.wait = async () => {
    const task = queue.shift()
    assert.ok(task)
    work[task] = 0
    events.push(task)
    return "wait"
  }
  hooks.confirm = async (w) => {
    assert.deepEqual(w.connections, work.connections)
    events.push("confirm")
    return true
  }
  assert.equal(await guardUpdate(hooks), true)
  assert.deepEqual(events.filter((v) => v !== "check"), [
    "transfers", "batches", "mcp", "confirm", "preparing", "hold", "finish",
  ])
})

test("cancelling a wait or declining a forced restart never stops work", async () => {
  for (const choice of ["cancel", "force"]) {
    const { work, hooks, events } = fixture()
    work.mcp = 1
    hooks.wait = async () => choice
    assert.equal(await guardUpdate(hooks), false)
    assert.deepEqual(events, ["check"])
  }
})

test("manual update requests cancellation then waits for cleanup", async () => {
  const { work, hooks, events } = fixture()
  Object.assign(work, { transfers: 1, mcp: 1 })
  hooks.wait = async () => "force"
  hooks.confirm = async () => true
  hooks.stop = async () => {
    events.push("stop")
    work.transfers = 0
  }
  hooks.pause = async () => {
    events.push("drained")
    work.mcp = 0
  }
  assert.equal(await guardUpdate(hooks), true)
  assert.deepEqual(events.filter((v) => v !== "check"), ["preparing", "force", "stop", "drained", "finish"])
})

test("new work of the same size during confirmation requires new consent", async () => {
  const { work, hooks, events } = fixture()
  work.batches = 1
  work.jobs.add("original")
  hooks.wait = async () => "force"
  let confirmations = 0
  hooks.confirm = async () => {
    work.jobs = new Set(["replacement"])
    return ++confirmations === 1
  }
  assert.equal(await guardUpdate(hooks), false)
  assert.equal(confirmations, 2)
  assert.ok(!events.includes("stop"))
})

test("changing a plan or failing preparation releases the MCP reservation", async () => {
  for (const changed of [true, false]) {
    const { hooks, events } = fixture()
    hooks.valid = () => !(changed && events.includes("hold"))
    hooks.finish = async () => { throw new Error("unavailable") }
    if (changed) assert.equal(await guardUpdate(hooks), false)
    else await assert.rejects(guardUpdate(hooks), /unavailable/)
    assert.equal(events.at(-1), "release")
  }
})

test("a task starting as the update acquires its lock returns to waiting", async () => {
  const { work, hooks, events } = fixture()
  const inspect = hooks.inspect
  hooks.inspect = async (mode) => {
    if (mode === "hold") work.mcp = 1
    return inspect(mode)
  }
  assert.equal(await guardUpdate(hooks), false)
  assert.deepEqual(events.slice(-3), ["hold", "release", "check"])
  assert.ok(!events.includes("finish"))
})

test("cleanup timeout leaves the application open and releases the reservation", async () => {
  const { work, hooks, events } = fixture()
  work.mcp = 1
  hooks.timeout = 0
  hooks.wait = async () => "force"
  hooks.confirm = async () => true
  await assert.rejects(guardUpdate(hooks), /still stopping/)
  assert.equal(events.at(-1), "release")
  assert.ok(!events.includes("finish"))
})

test("preflight failure cannot cancel a transfer or reserve MCP", async () => {
  const { work, hooks, events } = fixture()
  work.transfers = 1
  hooks.wait = async () => "force"
  hooks.confirm = async () => true
  hooks.preflight = async () => { throw new Error("disk full") }
  await assert.rejects(guardUpdate(hooks), /disk full/)
  assert.deepEqual(events, ["check", "preparing"])
})

test("connections opened during preflight require fresh approval before stopping transfers", async () => {
  const { work, hooks, events } = fixture()
  work.transfers = 1
  hooks.wait = async () => "force"
  hooks.confirm = async (snapshot) => !snapshot.connections.length
  hooks.preflight = async () => { work.connections.push({ id: "new-forward" }) }
  assert.equal(await guardUpdate(hooks), false)
  assert.deepEqual(events, ["check", "preparing", "check", "check"])
})

test("ZMODEM offers remain protected while choosing a file, transferring and reconnecting", () => {
  const event = { token: "one", phase: "choose", upload: true }
  noteTerminalTransfer("session", event)
  const approved = terminalTransfers.get("session")
  assert.equal(approved.direction, "rz")
  noteTerminalTransfer("session", { ...event, phase: "progress" })
  assert.equal(terminalTransfers.get("session").job, approved.job)
  noteTerminalTransfer("session", { ...event, token: "two", upload: false })
  noteTerminalTransfer("session", { ...event, phase: "done" })
  assert.notEqual(terminalTransfers.get("session").job, approved.job)
  assert.equal(terminalTransfers.get("session").direction, "sz")
  noteTerminalTransfer("session")
  assert.equal(terminalTransfers.size, 0)
})
