import type { Terminal } from "@xterm/xterm"
import { insertableSnippet } from "./terminalSession"
import { readClipboard, t, writeClipboard } from "./api"
import { registerClipboardWrites } from "./terminalProtocols"
import { formattedSelection } from "./terminalRichText"
import { macKeyboard, parseBindings } from "./terminalKeyboard"
import {
  clipboardPayloadLimit,
  copyText,
  decodeClipboardWrite,
  needsPasteConfirmation,
  pastePreview,
  type TerminalPreferences,
} from "./terminalRules"

export interface ClipboardHooks {
  confirmPaste?: (reason: string, preview: string) => Promise<boolean>
  confirmClipboardWrite?: () => Promise<boolean>
  cancelClipboardWrite?: () => void
  onError?: (reason: string) => void
}

// The selection clipboard belongs to this window. Keep only text, never
// retain the source terminal or persist the selection to disk.
let primary = ""

export function terminalClipboard(
  term: Terminal,
  root: HTMLElement,
  prefs: () => TerminalPreferences,
  hooks: ClipboardHooks,
  mouseOff: () => boolean = () => false,
) {
  const events = new AbortController()
  const capture = { capture: true, signal: events.signal }
  let pasteId = 0
  let writeId = 0
  let closed = false
  let restoring = false

  function cancelPending(disconnected = true) {
    pasteId++
    if (disconnected) writeId++
    closed ||= disconnected
  }

  function selection() {
    return copyText(term.getSelection(), prefs().terminal["clipboard-trim-trailing-spaces"] !== "false")
  }
  function menuFormat() {
    // AppKit can deliver the Copy menu command without a keyboard event.
    const bindings = parseBindings(prefs().terminal.keybind)
    const modifier = macKeyboard ? "super+" : "ctrl+shift+"
    const action = bindings.get(modifier + "key_c") ?? bindings.get(modifier + "c")
    return action?.action === "copy_to_clipboard" ? action.argument : ""
  }

  async function write(text: string, html?: string) {
    if (!text && !html) return false
    try {
      await writeClipboard(text, html)
      return true
    } catch {
      if (!events.signal.aborted) hooks.onError?.(t("Could not write to the clipboard."))
      return false
    }
  }
  async function copy(format = menuFormat(), data?: DataTransfer) {
    const text = selection()
    const contents = formattedSelection(term, text, format)
    if (!contents) {
      hooks.onError?.(t("Could not format the selection. Try copying plain text."))
      return
    }
    if (data) {
      try {
        if (contents.text || !contents.html) data.setData("text/plain", contents.text)
        if (contents.html) data.setData("text/html", contents.html)
      } catch {
        hooks.onError?.(t("Could not write to the clipboard."))
        return
      }
    } else if (!(await write(contents.text, contents.html))) return
    if (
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

  async function paste(text?: string, insertOnly = false) {
    if (closed || term.options.disableStdin) return
    const id = ++pasteId
    try {
      const contents = text ?? (await readClipboard())
      if (!contents || id !== pasteId || closed || term.options.disableStdin) return
      const bracketed = () => term.modes.bracketedPasteMode && !term.options.ignoreBracketedPasteMode
      const safeToInsert = () => {
        if (!insertOnly || insertableSnippet(contents, bracketed())) return true
        hooks.onError?.(
          t("Cannot insert this snippet safely. Remove control characters or use a shell with bracketed paste for multiple lines."),
        )
        return false
      }
      if (!safeToInsert()) return
      if (needsPasteConfirmation(contents, bracketed(), prefs().terminal)) {
        const allowed = await hooks.confirmPaste?.(
          t(
            "Line breaks or control characters may run commands immediately. You can change paste protection in Settings › Mouse & Clipboard.",
          ),
          pastePreview(contents),
        )
        if (!allowed || id !== pasteId || closed || term.options.disableStdin || !safeToInsert()) return
      }
      keepSelection()
      term.paste(contents)
      term.focus()
    } catch {
      if (!closed && id === pasteId) hooks.onError?.(t("Could not paste from the clipboard."))
    }
  }
  function pasteSelection() {
    if (primary) void paste(primary)
  }

  let nextWarning = 0
  function blockedWrite(reason: "size" | "invalid") {
    // Never allow an earlier request through a notice left over from a failed copy.
    writeId++
    hooks.cancelClipboardWrite?.()
    if (Date.now() < nextWarning) return
    nextWarning = Date.now() + 4000
    hooks.onError?.(
      reason === "size"
        ? t("Copy blocked. OSC 52 text exceeds the 1 MiB limit. Try copying a smaller selection.")
        : t("Copy blocked. OSC 52 requires a valid, non-empty UTF-8 text selection."),
    )
  }
  async function remoteWrite(value: string | null) {
    if (closed) return
    const text = decodeClipboardWrite(value, blockedWrite)
    if (!text) return
    const id = ++writeId
    if (prefs().clipboardWrite) {
      hooks.cancelClipboardWrite?.()
    } else {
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
      void copy(menuFormat(), event.clipboardData ?? undefined)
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
      if (event.button !== 1 || (!mouseOff() && term.modes.mouseTrackingMode !== "none") || !primary) return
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
      primary = text
      if (mode === "clipboard") void write(text)
    }),
    registerClipboardWrites(term, clipboardPayloadLimit, (data) => {
      // Resolve an approval asynchronously so a remote notice cannot stall
      // parsing of the rest of the stream, including a newer copy request.
      void remoteWrite(data).catch(() => {
        if (!closed) hooks.onError?.(t("Could not write to the clipboard."))
      })
    }),
  ]
  return {
    copy,
    write,
    paste,
    pasteSelection,
    canPasteSelection: () => !!primary,
    cancelPending,
    reconnect() {
      closed = false
    },
    dispose() {
      cancelPending()
      events.abort()
      for (const listener of listeners) listener.dispose()
    },
  }
}
