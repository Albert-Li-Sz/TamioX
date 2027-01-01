import { test } from "node:test"
import assert from "node:assert/strict"
import {
  canSignal,
  containerCpu,
  containerPage,
  fullContainerId,
  operationError,
  processLabel,
  projectTargets,
} from "../src/monitorOperations.ts"

test("the process menu keeps unverified start times and protected PIDs read-only", () => {
  const started = "Fri Jan 9 20:43:34 2026"
  for (const pid of [-1, 0, 1, 2.5, 4_194_305]) assert.equal(canSignal({ pid, started }), false)
  assert.equal(canSignal({ pid: 122, started: "" }), false)
  assert.equal(canSignal({ pid: 122, started }), true)
})

test("process labels hide executable paths and script arguments in redacted mode", () => {
  const command = "/usr/bin/python3 /projects/main.py …"
  assert.equal(processLabel(command, false), command)
  assert.equal(processLabel(command, true), "python3 …")
  assert.equal(processLabel("/bin/sh", true), "sh")
})

test("read-only container IDs cannot enable logs, shell, or state changes", () => {
  const id = "abcd0123".repeat(8)
  assert.equal(fullContainerId(id), true)
  for (const invalid of [id.slice(0, 12), id.toUpperCase(), "app", id + " "]) {
    assert.equal(fullContainerId(invalid), false)
  }
})

test("container rings distinguish stopped, missing, zero, and multicore CPU", () => {
  const parse = (cpu, state = "running") => containerCpu({ cpu, state })
  assert.equal(parse("102.35%"), 102.35)
  assert.equal(parse("0.00%"), 0)
  for (const empty of ["0", "NaN%", "--", "", "1%2", undefined]) assert.equal(parse(empty), undefined)
  assert.equal(parse("33%", "exited"), undefined)
})

test("large container lists stay accessible when the last page shrinks", () => {
  const rows = Array.from({ length: 231 }, (_, id) => ({ id }))
  const pages = [0, 1, 2].map((n) => containerPage(rows, n))
  assert.deepEqual(pages.flatMap((p) => p.visible), rows)
  assert.equal(pages[2].visible.length, 31)
  const left = rows.slice(0, 5)
  assert.deepEqual(containerPage(left, 2), { index: 0, pages: 1, visible: left })
})

test("local Docker advice survives redaction without passing remote diagnostics through", () => {
  assert.match(operationError("The current user cannot access Docker.", true), /socket and group/)
  assert.match(operationError("Docker is not installed on this server.", true), /PATH/)
  assert.match(operationError("This server could not list containers.", true), /daemon/)
  assert.equal(operationError("host detail", true), "Could not refresh monitoring data.")
})

test("project actions only offer eligible full IDs in a single selected project", () => {
  const web = { id: "a".repeat(64), project: "shop", service: "web", state: "running" }
  const db = { ...web, id: "b".repeat(64), service: "db", state: "exited" }
  assert.deepEqual(projectTargets([web, db], "start"), [db])
  assert.deepEqual(projectTargets([web, db], "restart"), [web])
  for (const extra of [web, { ...db, project: "other" }, { ...db, id: "c".repeat(12) }]) {
    assert.deepEqual(projectTargets([web, extra], "stop"), [])
  }
})
