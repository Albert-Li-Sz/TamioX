import { test } from "node:test"
import assert from "node:assert/strict"
import {
  forwardDescription,
  forwardLabel,
  forwardPort,
  forwardSaveKind,
  mergeForwardStatuses,
} from "../src/forwardModel.ts"
import { forwardCommand, validPort } from "../src/editorCommands.ts"
import { rowTarget, ruleForCommand } from "../src/managementModel.ts"

const host = { username: "user", address: "example.invalid", port: 2222 }
const rule = { id: "r", name: "", host: "one", remote: true, listen: 8888, destination: "::1", port: 5432 }
const en = (s) => s

test("editing generated labels uses the current direction and ports in either language", () => {
  for (const name of [
    "Local · 8000 → 80",
    "本地 · 5433 → 5432",
    "远程 · 0 → 5432",
    "Remote · 8000 → 80",
    "8888 → ::1:5432",
    "8888 → [::1]:5432",
    "8890 → previous.example:8880",
    "Example:8888 → ::1:5432",
  ]) {
    const previous = { ...rule, name }
    assert.equal(forwardLabel(previous), "")
    const edited = { ...rule, listen: 9876, port: 443, name: forwardLabel(previous) }
    assert.equal(forwardDescription(edited, undefined, false, en), "Remote · :9876 → [::1]:443")
  }
  assert.equal(forwardLabel({ ...rule, name: "Local · bridge → report" }), "Local · bridge → report")
})

test("delete confirmation identifies the actual listener and honors privacy", () => {
  const dynamic = { ...rule, listen: 0, name: "Reports" }
  assert.equal(forwardDescription(dynamic, undefined, false, en), "Remote · Automatic → [::1]:5432 · Reports")
  assert.equal(forwardDescription(dynamic, 32001, false, en), "Remote · :32001 → [::1]:5432 · Reports")
  assert.equal(forwardDescription(dynamic, 32001, true, en), "Remote · :32001")
  assert.equal(forwardDescription(rule, 32001, true, en), "Remote · :8888")
})

test("only a blank bind port defaults to dynamic allocation", () => {
  assert.equal(forwardPort("", true), 0)
  assert.equal(forwardPort("0", true), 0)
  assert.equal(forwardPort("010", true), 10)
  assert.equal(validPort(forwardPort("")), false)
  assert.equal(validPort(forwardPort("0")), false)
  for (const input of ["0x10", "-2", "+1", "1e2", "1.5", " 1", "65536", "abc"]) {
    assert.equal(validPort(forwardPort(input, true), true), false)
    assert.equal(validPort(forwardPort(input)), false)
  }
})

test("a missing or zero target can only be saved as a draft, never started or copied", () => {
  for (const value of ["", "0", "000"]) {
    const port = forwardPort(value || "0")
    assert.equal(forwardSaveKind(port, false), "forwarddraft")
    assert.equal(forwardSaveKind(port, true), undefined)
    for (const mode of ["shell", "tunnel"]) {
      assert.equal(forwardCommand({ ...rule, port }, host, false, mode), "")
    }
  }
  for (const value of ["abc", "-1", "1.23", "65536", " "]) {
    assert.equal(forwardSaveKind(forwardPort(value), false), undefined)
    assert.equal(forwardSaveKind(forwardPort(value), true), undefined)
  }
  for (const value of ["1", "443", "65535"]) {
    assert.equal(forwardSaveKind(forwardPort(value), false), "forward")
    assert.equal(forwardSaveKind(forwardPort(value), true), "forward")
  }
})

test("SSH shell and tunnel commands both enforce loopback, allocation and proxy approval", () => {
  const dynamic = { ...rule, remote: false, listen: 0 }
  assert.equal(ruleForCommand(dynamic), undefined)
  const resolved = ruleForCommand(dynamic, 32123)
  assert.equal(
    forwardCommand(resolved, host, false, "shell"),
    "ssh -L '127.0.0.1:32123:[::1]:5432' -o ExitOnForwardFailure=yes -p 2222 user@example.invalid",
  )
  assert.match(forwardCommand(resolved, host, false, "tunnel"), / -N /)
  assert.match(forwardCommand(rule, host, false, "shell"), /^ssh -R '/)
  for (const mode of ["shell", "tunnel"]) {
    assert.equal(forwardCommand(dynamic, host, false, mode), "")
    assert.equal(forwardCommand(rule, { ...host, proxy: "proxy %h %p" }, false, mode), "")
    assert.equal(forwardCommand({ ...rule, destination: "-flag" }, host, true, mode), "")
  }
})

test("forward row navigation clamps to visible rows", () => {
  const visible = ["local", "remote", "auto"]
  assert.equal(rowTarget(visible, "local", "ArrowUp"), "local")
  assert.equal(rowTarget(visible, "local", "ArrowDown"), "remote")
  assert.equal(rowTarget(visible, "auto", "ArrowDown"), "auto")
  assert.equal(rowTarget(visible, "auto", "ArrowUp"), "remote")
  assert.equal(rowTarget(visible, "remote", "Home"), "local")
  assert.equal(rowTarget(visible, "remote", "End"), "auto")
  assert.equal(rowTarget(visible, "remote", "Delete"), undefined)
  assert.equal(rowTarget([], "auto", "ArrowUp"), undefined)
})

test("a late startup snapshot cannot resurrect a stop or overwrite a retry", () => {
  const old = { id: "a", state: "running", port: 3030, error: null }
  const reconnecting = { id: "b", state: "reconnecting", port: null, error: "disconnected" }
  const live = mergeForwardStatuses(new Map(), [{ ...old, state: "stopped" }, reconnecting])
  const merged = mergeForwardStatuses(live, [old, { ...old, id: "b" }, { ...old, id: "c" }], new Set(["a", "b"]))
  assert.equal(merged.has("a"), false)
  assert.deepEqual(merged.get("b"), reconnecting)
  assert.equal(merged.get("c").port, 3030)
  const recovered = mergeForwardStatuses(merged, [{ ...old, id: "b", port: 3031 }])
  assert.equal(recovered.get("b").port, 3031)
  assert.equal(recovered.get("b").error, null)
  assert.equal(merged.get("b").port, null)
})
