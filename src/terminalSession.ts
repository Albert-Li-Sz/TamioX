import type { Snippet } from "./model"
import type { Terminal } from "@xterm/xterm"

// xterm assembles split OSC messages and strips their BEL or ST terminators.
// A shell hook can emit raw paths, including spaces and literal '%' characters.
export function terminalDirectory(report: string): string | undefined {
  if (report.length > 4096) return
  const raw = /^file:\/\/[^/]*(\/.*)$/iu.exec(report)?.[1]
  if (!raw) return
  let path = raw
  try {
    path = decodeURIComponent(raw)
  } catch {
    // A literal percent in an unescaped filename is valid.
  }
  if (!/\p{Cc}/u.test(path)) return path
}

export function terminalCommand(command: string): string {
  const lines = command.trim().replace(/\r?\n/g, "\r")
  return lines ? lines + "\r" : ""
}

// A reconnect starts a new parser. Carry over recent, visible cells only,
// never the original escape sequences or a full-screen program's alt buffer.
// Bound the synchronous copy even when the user has a very large scrollback.
export function terminalHistory(term: Terminal) {
  const buffer = term.buffer.normal
  const rows = Math.min(term.options.scrollback ?? 0, 2000, Math.floor(262144 / term.cols))
  if (!rows) return ""
  const scratch = buffer.getNullCell()
  const lines: string[] = []
  // Empty space below the last prompt should not consume a small history.
  let bottom = buffer.length
  while (bottom > buffer.baseY && !buffer.getLine(bottom - 1)?.translateToString(true)) bottom--
  for (let y = Math.max(0, bottom - rows); y < bottom; y++) {
    const line = buffer.getLine(y)
    if (!line) continue
    let text = ""
    for (let x = 0; x < term.cols; x++) {
      const cell = line.getCell(x, scratch)
      if (!cell || !cell.getWidth()) continue
      text += cell.isInvisible() ? " ".repeat(cell.getWidth()) : cell.getChars() || " "
    }
    text = text.replace(/[\p{Cc}\u202a-\u202e\u2066-\u2069]/gu, "")
    if (line.isWrapped && lines.length) lines[lines.length - 1] += text
    else lines.push(text)
  }
  const output = lines
    .map((line) => line.trimEnd())
    .join("\r\n")
    .trimEnd()
  return output ? output + "\r\n" : ""
}

export function snippetGroups(snippets: Snippet[], query: string) {
  const needle = query.trim().toLowerCase()
  const groups = new Map<string, Snippet[]>()
  for (const snippet of snippets) {
    const { name, group, code, comment } = snippet
    if (needle && ![name, group, comment, code].some((s) => s?.toLowerCase().includes(needle))) continue
    const list = groups.get(group)
    if (list) list.push(snippet)
    else groups.set(group, [snippet])
  }
  const { compare } = new Intl.Collator(undefined, { numeric: true })
  for (const list of groups.values()) list.sort((a, b) => compare(a.name, b.name))
  return [...groups].sort(([a], [b]) => compare(a, b))
}

export const retryLimit = 3
export const retrySeconds = 10

// Only the SSH worker can distinguish a transport failure from authentication
// refusal or a normal shell exit. Never infer that from localized error text.
export function terminalRetry(remote: boolean, status: string, attempts: number) {
  if (!remote || status !== "network-error") return
  return attempts < retryLimit ? attempts + 1 : "exhausted"
}

export type ClipboardAnswer = (allow: boolean) => void

// The UI only receives an answer function. The bytes supplied by the remote
// program stay with the runtime and are never displayed in the notice.
export function clipboardNotice(show: (answer?: ClipboardAnswer) => void) {
  let current: ClipboardAnswer | undefined
  let quietUntil = 0
  const cancel = () => current?.(false)
  function request(): Promise<boolean> {
    if (Date.now() < quietUntil) return Promise.resolve(false)
    cancel()
    return new Promise<boolean>((resolve) => {
      function answer(allow: boolean) {
        if (current !== answer) return
        current = undefined
        clearTimeout(timer)
        show()
        resolve(allow)
      }
      current = answer
      const timer = setTimeout(cancel, 8000)
      show((allow) => {
        if (current !== answer) return
        if (!allow) quietUntil = Date.now() + 30000
        answer(allow)
      })
    })
  }
  return { request, cancel }
}
