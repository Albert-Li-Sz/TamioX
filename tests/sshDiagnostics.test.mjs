import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import { isLoginFailure, translateSshDiagnostic } from "../src/sshDiagnostics.ts"

const labels = JSON.parse(readFileSync(new URL("../src/i18n/sshcore.json", import.meta.url), "utf8"))

test("SSH warnings show both exact fingerprints and localize the interception warning", () => {
  const old = "ssh-rsa · SHA256:" + "A".repeat(43)
  const current = "ssh-ed25519 · SHA256:" + "B".repeat(43)
  const message = [
    "Host key changed. Connection refused. Verify the new fingerprint before removing the saved key in Settings.",
    "[::1]:2200",
    "Saved fingerprint · " + old,
    "Received fingerprint · " + current,
    "An unexpected change may mean someone is intercepting this connection.",
  ].join("\n")
  const translated = translateSshDiagnostic(message, labels)
  assert.match(translated, /连接已拒绝/)
  assert.match(translated, /拦截/)
  assert.deepEqual(translated.split("\n").slice(1, 4), [
    "[::1]:2200",
    "已保存的指纹 · " + old,
    "本次收到的指纹 · " + current,
  ])
  assert.equal(isLoginFailure(message), false)
  assert.equal(translateSshDiagnostic(message, {}), message)
})

test("editor authentication diagnostics localize the advice and preserve the account and endpoint", () => {
  const account = "user@example.test@[2001:db8::3]:2201"
  for (const [reason, advice] of [
    ["Key authentication failed", "Check the username and key passphrase. Install the matching public key in this account’s authorized_keys file."],
    ["Password authentication failed", "Check the username and password and confirm the server allows password login."],
    ["Automatic authentication failed.", "Check the last account tried and the identities enabled for automatic login."],
    ["Authentication failed", "Check the username. If this account requires credentials, select a password, SSH key or agent."],
    ["SSH agent authentication failed", "Check the username and confirm the selected agent key is authorized for this account."],
  ]) {
    const message = [reason, account, advice].join("\n")
    assert.equal(isLoginFailure(message), true)
    const translated = translateSshDiagnostic(message, labels)
    assert.equal(isLoginFailure(translated), true)
    const [first, target, last] = translated.split("\n")
    assert.match(first, /认证失败/)
    assert.equal(target, account)
    assert.match(last, /请核对/)
  }
})

test("other errors and multiline command output stay intact", () => {
  for (const message of ["SSH handshake failed", "Authentication failed\n[::1]:22\nDetails", "Saved fingerprint · A\nReceived fingerprint · B"]) {
    assert.equal(isLoginFailure(message), false)
    assert.equal(translateSshDiagnostic(message, labels), message)
  }
})

test("no-credential feedback keeps the server's allowed authentication methods visible", () => {
  const methods = "Authentication failed · publickey, keyboard-interactive"
  const text = methods + "\nuser@[host.test]:22\nCheck the username. If this account requires credentials, select a password, SSH key or agent."
  assert.equal(translateSshDiagnostic(methods, labels), "认证失败，服务器允许的认证方式 · publickey, keyboard-interactive")
  assert.match(translateSshDiagnostic(text, labels), /^认证失败，服务器允许的认证方式 · publickey, keyboard-interactive\nuser@/)
})
