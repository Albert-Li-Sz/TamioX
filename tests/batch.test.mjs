import { test } from "node:test"
import assert from "node:assert/strict"
import { BatchOutput, loginNames, reviewBatch, runBatch, watchBatchOutput } from "../src/batch.ts"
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

test("stopping a slow server frees its slot and preserves the remaining queue", async () => {
  const plan = await reviewBatch(snippet, hosts(3), [], 1, pin)
  let rows
  const events = []
  const aborted = []
  const stop = runBatch(
    plan,
    ({ host }, receive) => {
      events.push(receive)
      return () => aborted.push(host.id)
    },
    (next) => (rows = next),
  )
  stop("0")
  stop("0")
  events[0]({ type: "ready" })
  assert.equal(rows[0].state, "Stopping…")
  assert.equal(rows[0].executed, true)
  events[0]({ type: "end", value: "" })
  await Promise.resolve()
  assert.deepEqual(rows.map((r) => r.state), ["Cancelled", "Connecting…", "Queued"])
  stop("1")
  stop()
  events[1]({ type: "end", value: "connection failed" })
  assert.deepEqual(aborted, ["0", "1"])
  assert.equal(rows[1].state, "Failed")
  assert.equal(rows[1].error, "connection failed")
  assert.equal(rows[2].state, "Cancelled")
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

test("batch retention counts whole Unicode characters across packets and wrapped buffers", () => {
  const output = new BatchOutput()
  const encode = (s) => new TextEncoder().encode(s)
  const limit = 1024 * 1024
  const full = "中".repeat(limit)
  output.append(encode(full))
  assert.equal(output.truncated, false)
  assert.equal(output.text(), full)
  const cursor = output.length
  const next = "🙂e\u0301👩‍💻\r\n"
  for (const byte of encode(next)) output.append(Uint8Array.of(byte))
  assert.equal(output.truncated, true)
  assert.equal(output.text(), full.slice(4) + next)
  assert.deepEqual(output.read(cursor), encode(next))
  output.append(encode(full + "好"))
  assert.equal(output.text(), full.slice(1) + "好")
  assert.deepEqual(output.read(cursor), output.read())
})

test("short packets do not drop complete UTF-8 when the character limit is reached", () => {
  const output = new BatchOutput()
  const complete = "a".repeat(1024 * 1024)
  output.append(new TextEncoder().encode(complete))
  output.append(Uint8Array.of(0xe4, 0xb8))
  assert.equal(output.truncated, false)
  assert.equal(output.text(), complete)
  output.append(Uint8Array.of(0xad))
  assert.equal(output.truncated, true)
  assert.equal(output.text(), complete.slice(1) + "中")
})

test("visited batch terminals keep independent live cursors, status lines and raw copy buffers", () => {
  function pane() {
    const output = new BatchOutput()
    const writes = []
    const queue = []
    const watcher = watchBatchOutput(output, (chunk, done) => {
      writes.push(typeof chunk === "string" ? chunk : new TextDecoder().decode(chunk))
      queue.push(done)
    })
    return {
      output, writes, watcher,
      flush: () => {
        while (queue.length) queue.shift()()
      },
    }
  }
  const a = pane()
  const b = pane()
  const bytes = (s) => new TextEncoder().encode(s)
  a.watcher.update("begin", "")
  a.output.append(bytes("a"))
  b.watcher.update("begin", "")
  b.output.append(bytes("b"))
  b.flush()
  a.flush()
  a.output.append(bytes("c"))
  a.watcher.update("begin", "done")
  a.watcher.update("begin", "done")
  a.flush()
  assert.deepEqual(a.writes, ["begin\r\n", "a", "c", "\r\ndone\r\n"])
  assert.deepEqual(b.writes, ["begin\r\n", "b"])
  assert.equal(a.output.text(), "ac")
  b.watcher.dispose()
  b.output.append(bytes("ignored after close"))
  assert.equal(b.writes.length, 2)
  a.watcher.dispose()
})

test("the secondary byte ceiling still evicts complete emoji clusters", () => {
  const output = new BatchOutput()
  const emoji = "👨‍👩‍👧‍👧"
  const encoded = new TextEncoder().encode(emoji)
  const count = Math.floor((8 * 1024 * 1024) / encoded.length)
  output.append(new TextEncoder().encode(emoji.repeat(count + 50)))
  assert.equal(output.truncated, true)
  assert.equal(output.read().length, encoded.length * count)
  assert.ok(output.text() === emoji.repeat(count))
})
