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

// Remote output arrives as base64 inside a JSON event. A plain indexed loop
// avoids the per-character callback of Uint8Array.from, which is several times
// slower when a command prints megabytes at once.
export function decodeOutput(encoded: string): Uint8Array {
  const binary = atob(encoded)
  const bytes = new Uint8Array(binary.length)
  for (let index = 0; index < binary.length; index++) bytes[index] = binary.charCodeAt(index)
  return bytes
}

export function terminalCommand(command: string): string {
  const lines = command.trim().replace(/\r?\n/g, "\r")
  return lines ? lines + "\r" : ""
}

// In an ordinary shell a carriage return submits a command, and ESC can end
// a bracketed paste early. Recheck the mode after any confirmation dialog.
export function insertableSnippet(code: string, bracketed: boolean) {
  const text = code.trim()
  if (/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f\u2028\u2029]/u.test(text)) return false
  return bracketed || !/[\r\n\t]/u.test(text)
}

export function initialPtyGrid(cols: number, rows: number) {
  return cols < 8 || rows < 8 ? { cols: 80, rows: 40 } : { cols, rows }
}

// A user's first keystrokes belong only to this attempt. Never send a partial
// paste if a slow handshake exhausts the limit, or retry a discarded command.
export function handshakeInput(capacity = 65536) {
  const encoder = new TextEncoder()
  let queued: number[] = []
  let rejected = false
  return {
    append(text: string, binary = false) {
      if (rejected) return false
      if (text.length <= capacity - queued.length) {
        const bytes = binary ? Uint8Array.from(text, (c) => c.charCodeAt(0)) : encoder.encode(text)
        if (bytes.length <= capacity - queued.length) {
          for (const byte of bytes) queued.push(byte)
          return true
        }
      }
      rejected = true
      queued = []
      return false
    },
    drain() {
      const bytes = queued
      queued = []
      return bytes
    },
  }
}

// Error strings and login labels are untrusted data, never terminal commands.
export function diagnosticText(text: string) {
  return text
    .slice(0, 4096)
    .replace(/[\p{Cc}\u2028\u2029\u202a-\u202e\u2066-\u2069]/gu, " ")
}

// The SSH worker places endpoint, account and fingerprint details on their
// own lines. Keep the refusal and safety warning when details are hidden.
export function terminalError(text: string, redacted: boolean, translate: (label: string) => string) {
  if (redacted && text.includes("\n")) {
    const lines = text.split("\n")
    if (lines[0].startsWith("Host key changed.")) {
      const warning = "An unexpected change may mean someone is intercepting this connection."
      return translate(lines[0]) + (lines.at(-1) === warning ? "\n" + translate(warning) : "")
    }
    if (lines.length === 3 && /@\[[^\]]+\]:\d+$/.test(lines[1])) {
      return translate(lines[0]) + "\n" + translate(lines[2])
    }
  }
  return translate(text)
}

// SearchAddon uses selection as its cursor, including when output changes.
// Give it a private cursor, leaving user selection and both clipboards alone.
export function searchSurface(term: Terminal) {
  let position: ReturnType<Terminal["getSelectionPosition"]>
  let buffer = term.buffer.active
  let width = term.cols
  const surface: Terminal = Object.create(term)
  surface.getSelectionPosition = () => {
    if (buffer !== term.buffer.active || width !== term.cols || (position && position.end.y >= buffer.length))
      position = undefined
    return position
  }
  surface.clearSelection = () => {
    position = undefined
  }
  surface.select = (x, y, length) => {
    buffer = term.buffer.active
    width = term.cols
    const rows = Math.floor((x + length - 1) / width)
    position = { start: { x, y }, end: { x: x + length - rows * width, y: y + rows } }
  }
  return surface
}

// xterm 6's public reset clears scrollback and images but leaves pending
// parser input intact. Reset the parser and decoders only once the old write
// queue has drained. Fall back to a new terminal if these internals change.
interface ReconnectCore {
  _inputHandler: {
    _parser: { reset(): void }
    _utf8Decoder: { clear(): void }
    _stringDecoder: { clear(): void }
    _windowTitle: string
    _iconName: string
    _windowTitleStack: string[]
    _iconNameStack: string[]
    softReset(): void
  }
  coreMouseService: { reset(): void }
}

export function finishTerminalStream(term: Terminal, done: (reusable: boolean) => void) {
  term.write("", () => {
    try {
      const core = (term as unknown as { _core: ReconnectCore })._core
      const input = core._inputHandler
      input._parser.reset()
      input._utf8Decoder.clear()
      input._stringDecoder.clear()
      input._windowTitle = input._iconName = ""
      input._windowTitleStack.length = input._iconNameStack.length = 0
      core.coreMouseService.reset()
      const normal = term.buffer.normal
      const last = normal.cursorY
      const restore = term.buffer.active.type === "alternate" ? "\x1b[?47l" : ""
      // Switching buffers copies the alternate cursor over the saved one.
      // Append below the last visible line, even if the shell moved up.
      let y = term.rows - 1
      while (y > last && !normal.getLine(normal.baseY + y)?.translateToString(true)) y--
      term.write(restore, () => {
        try {
          input.softReset()
        } catch {
          done(false)
          return
        }
        term.write(`\x1b[${y + 1};1H\r\n`, () => done(true))
      })
    } catch {
      done(false)
    }
  })
}

// Compatibility fallback only. Carry over recent, visible cells,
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
  const needle = query.trim().toLocaleLowerCase()
  const groups = new Map<string, Snippet[]>()
  for (const snippet of snippets) {
    const { name, group, code, comment } = snippet
    if (needle && ![name, group, comment, code].some((s) => s?.toLocaleLowerCase().includes(needle))) continue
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

export interface ClipboardPrompt {
  kind: "link" | "paste"
  reason: string
  preview: string
  answer: ClipboardAnswer
}

interface PasteSheet {
  open(id: string, reason: string, preview: string): Promise<boolean>
  close(id: string): void
}

export function clipboardConfirmations(show: (prompt?: ClipboardPrompt) => void, native?: PasteSheet) {
  let pending: ClipboardAnswer | undefined
  const cancel = () => pending?.(false)
  function confirm(kind: ClipboardPrompt["kind"], reason: string, preview: string) {
    cancel()
    return new Promise<boolean>((resolve) => {
      let sheet: string | undefined
      const answer = (approved: boolean) => {
        if (pending !== answer) return
        pending = undefined
        show()
        resolve(approved)
        if (sheet) native?.close(sheet)
      }
      pending = answer
      const fallback = () => {
        sheet = undefined
        if (pending === answer) show({ kind, reason, preview, answer })
      }
      if (kind === "link" || !native) return fallback()
      sheet = crypto.randomUUID()
      // A delayed native response must never authorize a later paste. If
      // AppKit is unavailable the same preview still requires confirmation.
      void native.open(sheet, reason, preview).then((approved) => {
        sheet = undefined
        answer(approved === true)
      }, fallback)
    })
  }
  return { confirm, cancel }
}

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
      const expires = Date.now() + 8000
      function answer(allow: boolean) {
        if (current !== answer) return
        current = undefined
        clearTimeout(timer)
        show()
        // Timers may be delayed while the window is hidden or the Mac sleeps.
        resolve(allow && Date.now() < expires)
      }
      current = answer
      const timer = setTimeout(() => answer(false), 8000)
      show((allow) => {
        if (current !== answer) return
        if (!allow) quietUntil = Date.now() + 30000
        answer(allow)
      })
    })
  }
  return { request, cancel }
}
