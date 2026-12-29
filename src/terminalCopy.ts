import type { Terminal } from "@xterm/xterm"
import { readClipboard, t, writeClipboard } from "./api"
import {
  copyText,
  decodeClipboardWrite,
  needsPasteConfirmation,
  pastePreview,
  type TerminalPreferences,
} from "./terminalRules"

export interface ClipboardHooks {
  confirmPaste?: (reason: string, preview: string) => Promise<boolean>
  confirmClipboardWrite?: () => Promise<boolean>
  onError?: (reason: string) => void
}

// Separate the application's selection buffer from the system clipboard.
// Discard the last selection when its originating terminal closes.
let primary: { owner: symbol; text: string } | undefined

export function terminalClipboard(
  term: Terminal,
  root: HTMLElement,
  prefs: () => TerminalPreferences,
  hooks: ClipboardHooks,
) {
  const owner = Symbol()
  const events = new AbortController()
  const capture = { capture: true, signal: events.signal }
  let pasteId = 0
  let writeId = 0
  let closed = false
  let restoring = false

  function cancelPending(disconnected = true) {
    pasteId++
    writeId++
    closed ||= disconnected
  }

  function selection() {
    return copyText(term.getSelection(), prefs().terminal["clipboard-trim-trailing-spaces"] !== "false")
  }

  async function write(text: string) {
    if (!text) return false
    try {
      await writeClipboard(text)
      return true
    } catch {
      if (!events.signal.aborted) hooks.onError?.(t("Could not write to the clipboard."))
      return false
    }
  }
  async function copy() {
    const text = selection()
    if (
      (await write(text)) &&
      !events.signal.aborted &&
      prefs().terminal["selection-clear-on-copy"] === "true" &&
      text === selection()
    ) {
      term.clearSelection()
    }
  }

  // Native xterm input clears selection synchronously, including during IME
  // commits. Restore the same buffer range only if it still belongs here.
  function keepSelection() {
    if (prefs().terminal["selection-clear-on-typing"] !== "false") return
    const range = term.getSelectionPosition()
    if (!range) return
    const buffer = term.buffer.active
    const width = term.cols
    const { start, end } = range
    queueMicrotask(() => {
      if (closed || buffer !== term.buffer.active || width !== term.cols || term.hasSelection()) return
      if (end.y >= buffer.length) return
      restoring = true
      try {
        term.select(start.x, start.y, (end.y - start.y) * width + end.x - start.x)
      } finally {
        restoring = false
      }
    })
  }

  async function paste(text?: string) {
    if (closed || term.options.disableStdin) return
    const id = ++pasteId
    try {
      const contents = text ?? (await readClipboard())
      if (!contents || id !== pasteId || closed || term.options.disableStdin) return
      if (needsPasteConfirmation(contents, term.modes.bracketedPasteMode, prefs().terminal)) {
        const allowed = await hooks.confirmPaste?.(
          t("This text contains line breaks or control characters that could run commands immediately."),
          pastePreview(contents),
        )
        if (!allowed || id !== pasteId || closed || term.options.disableStdin) return
      }
      keepSelection()
      term.paste(contents)
      term.focus()
    } catch {
      if (!closed && id === pasteId) hooks.onError?.(t("Could not paste from the clipboard."))
    }
  }
  function pasteSelection() {
    if (primary) void paste(primary.text)
  }

  async function remoteWrite(value: string) {
    if (closed) return
    const text = decodeClipboardWrite(value)
    if (!text) return
    const id = ++writeId
    if (!prefs().clipboardWrite) {
      const allowOnce = await hooks.confirmClipboardWrite?.()
      if (!allowOnce || id !== writeId || closed) return
    }
    await write(text)
  }

  root.addEventListener(
    "copy",
    (event) => {
      if (!term.hasSelection()) return
      event.preventDefault()
      event.stopImmediatePropagation()
      if (!event.clipboardData) return void copy()
      event.clipboardData.setData("text/plain", selection())
      if (prefs().terminal["selection-clear-on-copy"] === "true") term.clearSelection()
    },
    capture,
  )
  root.addEventListener(
    "paste",
    (event) => {
      // Intercept before xterm's textarea listener, so menu paste and shortcuts
      // share the same protection even when the browser delivers both events.
      event.preventDefault()
      event.stopImmediatePropagation()
      if (event.clipboardData) void paste(event.clipboardData.getData("text/plain"))
    },
    capture,
  )
  root.addEventListener(
    "mousedown",
    (event) => {
      if (event.button !== 1 || term.modes.mouseTrackingMode !== "none" || !primary) return
      event.preventDefault()
      event.stopImmediatePropagation()
      pasteSelection()
    },
    capture,
  )
  root.addEventListener("beforeinput", keepSelection, capture)
  root.addEventListener("compositionend", keepSelection, capture)
  const listeners = [
    term.onKey(({ domEvent }) => {
      if (domEvent.key === "Escape") term.clearSelection()
      else keepSelection()
    }),
    term.onSelectionChange(() => {
      const mode = prefs().terminal["copy-on-select"]
      if (restoring || mode === "false" || !term.hasSelection()) return
      const text = selection()
      if (!text) return
      primary = { owner, text }
      if (mode === "clipboard") void write(text)
    }),
    term.parser.registerOscHandler(52, (data) => {
      // Resolve an approval asynchronously so a remote notice cannot stall
      // parsing of the rest of the stream, including a newer copy request.
      void remoteWrite(data).catch(() => {})
      return true
    }),
  ]
  return {
    copy,
    write,
    paste,
    pasteSelection,
    canPasteSelection: () => !!primary?.text,
    cancelPending,
    dispose() {
      cancelPending()
      if (primary?.owner === owner) primary = undefined
      events.abort()
      for (const listener of listeners) listener.dispose()
    },
  }
}
