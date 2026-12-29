import type { Terminal } from "@xterm/xterm"
import type { TerminalConfig } from "./terminalRules"

// xterm 6 does not expose C0 handlers or the choice between mouse reporting
// and selection through its public parser. Keep those dependencies together.
interface XtermCore {
  coreService?: { decPrivateModes: { cursorStyle?: string } }
  registerCsiHandler?(
    id: { prefix: string; final: string },
    callback: (params: { length: number; params: Int32Array }) => boolean,
  ): { dispose(): void }
  _charSizeService?: {
    measure(): void
    _measureStrategy?: { measure(): { width: number; height: number } }
  }
  _renderService?: { handleCharSizeChanged(): void }
  _inputHandler?: {
    _parser?: {
      setExecuteHandler(key: string, listener: () => void): void
      clearExecuteHandler(key: string): void
      registerOscHandler?(
        id: number,
        handler: {
          start(): void
          put(data: Uint32Array, start: number, end: number): void
          end(success: boolean): boolean
        },
      ): { dispose(): void }
    }
  }
  _selectionService?: {
    _activeSelectionMode?: number
    shouldForceSelection(event: MouseEvent): boolean
  }
  coreMouseService?: {
    triggerMouseEvent(event: { shift: boolean }): boolean
  }
}

// A change of the bold or italic family is CSS-only. The DOM renderer needs
// the same invalidation it performs when the regular family changes.
export function remeasureTerminal(term: Terminal) {
  const core = (term as unknown as { _core?: XtermCore })._core
  core?._charSizeService?.measure()
  core?._renderService?.handleCharSizeChanged()
}

// The DOM renderer disallows line heights below one and rounds spacing to
// whole device pixels. Pass adjusted cell dimensions into its measurement
// step so fitting, hit testing and drawing all share the same grid.
export function terminalGrid(term: Terminal) {
  const core = (term as unknown as { _core?: XtermCore })._core
  const strategy = core?._charSizeService?._measureStrategy
  const original = strategy?.measure
  return {
    set(width: number, height: number) {
      if (strategy) strategy.measure = () => ({ width, height })
      remeasureTerminal(term)
    },
    dispose() {
      if (strategy && original) strategy.measure = original
    },
  }
}

// DECSCUSR overrides the configured shape until a reset. Both a hollow
// default and an explicit solid block otherwise look like "block" in the DOM.
export function hollowCursor(term: Terminal, config: TerminalConfig) {
  const core = (term as unknown as { _core?: XtermCore })._core
  return config["cursor-style"] === "block_hollow" && !core?.coreService?.decPrivateModes.cursorStyle
}

export function columnSelection(term: Terminal) {
  const core = (term as unknown as { _core?: XtermCore })._core
  return core?._selectionService?._activeSelectionMode === 3
}

// xterm's public OSC handler silently drops payloads above 10 million characters.
// Bound memory while chunks arrive and report an oversized write at the terminator.
export function registerClipboardWrites(term: Terminal, limit: number, receive: (data: string | null) => void) {
  const parser = (term as unknown as { _core?: XtermCore })._core?._inputHandler?._parser
  if (!parser?.registerOscHandler) {
    return term.parser.registerOscHandler(52, (data) => {
      receive(data.length > limit ? null : data)
      return true
    })
  }
  let payload: string | null = ""
  return parser.registerOscHandler(52, {
    start() {
      payload = ""
    },
    put(data, start, end) {
      if (payload === null) return
      if (payload.length + end - start > limit) {
        payload = null
        return
      }
      for (let i = start; i < end; i += 8192) {
        payload += String.fromCodePoint(...data.subarray(i, Math.min(end, i + 8192)))
        if (payload.length > limit) {
          payload = null
          break
        }
      }
    },
    end(success) {
      if (success) receive(payload)
      payload = ""
      return true
    },
  })
}

export function terminalProtocols(term: Terminal, onTitle?: (title: string) => void) {
  const core = (term as unknown as { _core?: XtermCore })._core
  const c0 = core?._inputHandler?._parser
  const selection = core?._selectionService
  const mouse = core?.coreMouseService
  const forceSelection = selection?.shouldForceSelection
  const report = mouse?.triggerMouseEvent
  let config: TerminalConfig = {}
  let shiftOverride: boolean | undefined
  let mouseOff = false
  let readOnly = false
  let keyboardLocked = false
  let unicodeForced = false
  let shellTitle = ""
  let disconnected = false
  let prompt = false
  let reply = ""
  let replyBudget = 16_384
  let lastReply = 0

  function title() {
    return (config.title || shellTitle).replace(/[\p{Cc}\u2028-\u202e\u2066-\u2069]/gu, "")
  }

  function shiftCaptured() {
    const mode = config["mouse-shift-capture"]
    if (mode === "always" || mode === "never") return mode === "always"
    return shiftOverride ?? mode === "true"
  }

  if (selection && forceSelection) {
    selection.shouldForceSelection = (event) =>
      mouseOff || (event.shiftKey ? !shiftCaptured() : forceSelection.call(selection, event))
  }
  if (mouse && report) {
    mouse.triggerMouseEvent = (event) =>
      !mouseOff && (!event.shift || shiftCaptured()) && report.call(mouse, event)
  }

  c0?.setExecuteHandler("\x05", () => {
    if (!reply || disconnected || readOnly || keyboardLocked) return
    // Bound how much input a stream of one-byte enquiries can generate.
    const now = performance.now()
    replyBudget = Math.min(16_384, replyBudget + (now - lastReply) * 16)
    lastReply = now
    if (reply.length > replyBudget) return
    replyBudget -= reply.length
    term.input(reply, false)
  })

  function refreshInput() {
    term.options.disableStdin = disconnected || readOnly || keyboardLocked
  }
  function refreshUnicode() {
    term.unicode.activeVersion =
      unicodeForced || config["grapheme-width-method"] !== "legacy" ? "15-graphemes" : "15"
  }
  function refreshPrompt() {
    term.options.altClickMovesCursor =
      !disconnected && config["cursor-click-to-move"] !== "false" && prompt && term.buffer.active.type === "normal"
  }
  function reset() {
    keyboardLocked = false
    unicodeForced = false
    shiftOverride = undefined
    prompt = false
    refreshInput()
    refreshUnicode()
    refreshPrompt()
    return false
  }

  const listeners = [
    term.onTitleChange((value) => {
      shellTitle = value.slice(0, 512)
      if (!config.title) onTitle?.(title())
    }),
    term.buffer.onBufferChange(refreshPrompt),
    term.parser.registerEscHandler({ final: "c" }, reset),
    term.parser.registerCsiHandler({ intermediates: "!", final: "p" }, reset),
    term.parser.registerCsiHandler({ prefix: ">", final: "s" }, ([value]) => {
      if (value === 0 || value === 1) shiftOverride = value === 1
      return true
    }),
    term.parser.registerOscHandler(133, (data) => {
      const action = data.split(";", 1)[0]
      if (term.buffer.active.type === "normal" && ["A", "B", "C", "D"].includes(action)) {
        prompt = action === "A" || action === "B"
        refreshPrompt()
      }
      return false
    }),
    ...["h", "l"].flatMap((final) => [
      term.parser.registerCsiHandler({ final }, (params) => {
        if (params.includes(2)) {
          keyboardLocked = final === "h" && config["vt-kam-allowed"] === "true"
          refreshInput()
        }
        // Let xterm process other modes in the same CSI sequence.
        return false
      }),
      term.parser.registerCsiHandler({ prefix: "?", final }, (params) => {
        if (params.includes(2027)) {
          unicodeForced = final === "h"
          refreshUnicode()
        }
        if (params.length === 1 && params[0] === 12 && config["cursor-style-blink"] !== "") return true
        return false
      }),
    ]),
  ]
  // The public parser passes a copy. Neutralize only DEC 12 in the original
  // list so xterm and addons can still process every other mode in order.
  for (const final of ["h", "l"]) {
    const listener = core?.registerCsiHandler?.({ prefix: "?", final }, (modes) => {
      if (config["cursor-style-blink"] !== "") {
        for (let i = 0; i < modes.length; i++) {
          if (modes.params[i] === 12) modes.params[i] = 0
        }
      }
      return false
    })
    if (listener) listeners.push(listener)
  }
  return {
    title,
    update(next: TerminalConfig) {
      config = next
      // An enquiry must never be able to submit commands or inject control keys.
      reply = (config["enquiry-response"] || "")
        .replace(/[\p{Cc}\u2028-\u202e\u2066-\u2069]/gu, "")
        .slice(0, 4096)
        .replace(/[\ud800-\udbff]$/, "")
      if (config["cursor-style-blink"] !== "") term.options.cursorBlink = config["cursor-style-blink"] !== "false"
      if (config["vt-kam-allowed"] !== "true") keyboardLocked = false
      refreshInput()
      refreshUnicode()
      refreshPrompt()
      onTitle?.(title())
    },
    toggleReadonly() {
      readOnly = !readOnly
      refreshInput()
    },
    toggleMouse() {
      mouseOff = !mouseOff
    },
    mouseOff: () => mouseOff,
    disconnect() {
      disconnected = true
      refreshPrompt()
      refreshInput()
    },
    reconnect() {
      disconnected = false
      shellTitle = ""
      reset()
      onTitle?.(title())
    },
    dispose() {
      for (const listener of listeners) listener.dispose()
      c0?.clearExecuteHandler("\x05")
      if (selection && forceSelection) selection.shouldForceSelection = forceSelection
      if (mouse && report) mouse.triggerMouseEvent = report
    },
  }
}
