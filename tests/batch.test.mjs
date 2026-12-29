import { test } from "node:test"
import assert from "node:assert/strict"
import { BatchOutput, loginNames, reviewBatch, runBatch } from "../src/batch.ts"
import { newHost } from "../src/model.ts"

const snippet = { id: "s", name: "Check", code: "printf ok\n", group: "" }
function hosts(count) {
  return Array.from({ length: count }, (_, index) => ({
    ...newHost(),
    id: String(index),
    name: "test " + index,
    address: "host-" + index + ".test",
  }))
}
const pin = async (host) => "SHA256:example-" + host.id

test("a declined host stops verification and leaves no partial batch", async () => {
  const checked = []
  const review = await reviewBatch(snippet, hosts(4), [], 4, async (host) => {
    checked.push(host.id)
    return host.id === "1" ? undefined : pin(host)
  })
  assert.equal(review, undefined)
  assert.deepEqual(checked, ["0", "1"])
})

test("empty commands, duplicate targets and pending logins never reach verification", async () => {
  const [server] = hosts(1)
  const reject = () => assert.fail("unexpected verification")
  for (const code of ["", "\n \t ", "ok\0more"]) {
    assert.equal(await reviewBatch({ ...snippet, code }, [server], [], 4, reject), undefined)
  }
  for (const targets of [[], [server, server], [{ ...server, auth: "pending" }]]) {
    assert.equal(await reviewBatch(snippet, targets, [], 4, reject), undefined)
  }
})

test("review freezes command, usernames, identities and all targets before the first prompt", async () => {
  const servers = hosts(3)
  const candidate = { ...snippet }
  const identities = [
    { id: "a", username: "guest", automatic: true },
    { id: "b", username: "backup", automatic: false },
    { id: "c", username: "extra", automatic: true },
  ]
  Object.assign(servers[1], { username: "", auth: "auto" })
  Object.assign(servers[2], { username: "", auth: "identity", identity: "b" })
  const plan = await reviewBatch(candidate, servers, identities, 2, async (host) => {
    if (host.id === "0") {
      candidate.code = "changed"
      servers[1].address = "elsewhere.test"
      identities[0].username = "changed"
      servers.pop()
    }
    return pin(host)
  })
  assert.equal(plan.requests.length, 3)
  assert.equal(plan.requests[1].host.address, "host-1.test")
  assert.equal(plan.requests[2].snippet.code, snippet.code)
  assert.equal(plan.requests[1].fingerprint, await pin(servers[1]))
  assert.deepEqual(plan.requests.map(loginNames), ["root", "guest, extra", "backup"])
  assert.throws(() => {
    plan.requests[0].host.address = "changed"
  }, TypeError)
  assert.throws(() => {
    plan.requests[0].snippet.code = "changed"
  }, TypeError)
  assert.throws(() => {
    plan.requests.push({})
  }, TypeError)
})

test("bounded workers keep distinct output and classify exits, transport errors and missing statuses", async () => {
  const plan = await reviewBatch(snippet, hosts(5), [], 2, pin)
  let rows
  const jobs = []
  const stop = runBatch(
    plan,
    ({ host }, onEvent) => {
      assert.equal(host.id, String(jobs.length))
      jobs.push(onEvent)
      return () => assert.fail("completed jobs must not receive Stop")
    },
    (results) => {
      rows = results
    },
  )
  assert.equal(jobs.length, 2)
  assert.equal(rows[2].state, "Queued")
  jobs[1]({ type: "ready" })
  assert.equal(rows[1].state, "Running")
  jobs[1]({ type: "data", value: btoa("error") })
  jobs[0]({ type: "data", value: btoa("ok") })
  jobs[1]({ type: "status", value: "9" })
  jobs[1]({ type: "end", value: "" })
  jobs[1]({ type: "end", value: "late duplicate" })
  await Promise.resolve()
  assert.equal(jobs.length, 3)
  jobs[0]({ type: "status", value: "0" })
  jobs[0]({ type: "end", value: "" })
  jobs[2]({ type: "end", value: "connection lost" })
  await Promise.resolve()
  assert.equal(jobs.length, 5)
  jobs[3]({ type: "end", value: "" })
  jobs[4]({ type: "status", value: "0" })
  jobs[4]({ type: "end", value: "connection failed" })
  assert.deepEqual(
    rows.map((row) => row.state),
    ["Complete", "Failed", "Failed", "Failed", "Failed"],
  )
  assert.equal(rows[0].output.text(), "ok")
  assert.equal(rows[1].output.text(), "error")
  assert.equal(rows[1].exitCode, 9)
  assert.equal(rows[2].error, "connection lost")
  assert.equal(rows[3].error, "No exit status was received.")
  assert.equal(rows[4].error, "connection failed")
  stop()
})

test("Stop reaches each active server once, skips queued jobs and blocks late refills", async () => {
  const plan = await reviewBatch(snippet, hosts(6), [], 4, pin)
  let rows
  const jobs = [],
    aborted = []
  const stop = runBatch(
    plan,
    ({ host }, onEvent) => {
      jobs.push(onEvent)
      return () => aborted.push(host.id)
    },
    (results) => {
      rows = results
    },
  )
  jobs[0]({ type: "status", value: "0" })
  jobs[0]({ type: "end", value: "" })
  stop()
  stop()
  await Promise.resolve()
  assert.equal(jobs.length, 4)
  assert.deepEqual(aborted, ["1", "2", "3"])
  assert.equal(rows[2].state, "Stopping…")
  for (const job of jobs.slice(1)) job({ type: "end", value: "" })
  assert.equal(rows[0].state, "Complete")
  assert.ok(rows.slice(1).every((row) => row.state === "Cancelled" && row.ended !== undefined))
})

test("a failed IPC start frees the worker and does not retry or skip the next server", async () => {
  let rows,
    started = 0
  const plan = await reviewBatch(snippet, hosts(2), [], 1, pin)
  runBatch(
    plan,
    (_request, receive) => {
      if (++started === 1) throw "unavailable"
      receive({ type: "status", value: "0" })
      receive({ type: "end", value: "" })
      return () => {}
    },
    (results) => {
      rows = results
    },
  )
  await Promise.resolve()
  assert.equal(started, 2)
  assert.equal(rows[0].error, "unavailable")
  assert.equal(rows[1].state, "Complete")
})

test("bounded server buffers preserve split UTF-8 and never replay evicted output", () => {
  const output = new BatchOutput()
  const encoded = new TextEncoder().encode("中文\x1b[32mOK\x1b[0m\x1b]52;c;ignored\x07\n")
  for (const byte of encoded) output.append(Uint8Array.of(byte))
  assert.equal(output.text(), "中文OK\n")
  assert.equal(output.read(output.length).length, 0)
  const limit = 1024 * 1024
  const full = Uint8Array.from({ length: limit }, (_, i) => i % 251)
  output.append(full)
  assert.ok(output.truncated)
  assert.deepEqual(output.read(), full)
  const cursor = output.length
  output.append(Uint8Array.of(1, 2, 3))
  assert.deepEqual(output.read(cursor), Uint8Array.of(1, 2, 3))
  const tail = output.read(0)
  assert.deepEqual(tail.subarray(0, limit - 3), full.subarray(3))
  assert.deepEqual(tail.subarray(limit - 3), Uint8Array.of(1, 2, 3))
  const oversized = new Uint8Array(limit + 504)
  oversized.set([7, 8, 9], limit + 501)
  output.append(oversized)
  assert.deepEqual(output.read(), oversized.slice(-limit))
})
