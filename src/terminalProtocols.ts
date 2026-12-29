import type { Terminal } from "@xterm/xterm"
import type { TerminalConfig } from "./terminalRules"

// xterm 6 does not expose C0 handlers or the choice between mouse reporting
// and selection through its public parser. Keep those dependencies together.
interface XtermCore {
  _renderService?: { handleCharSizeChanged(): void }
  _inputHandler?: {
    _parser?: {
      setExecuteHandler(key: string, listener: () => void): void
      clearExecuteHandler(key: string): void
    }
  }
  _selectionService?: {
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
  core?._renderService?.handleCharSizeChanged()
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
  let prompt: boolean | undefined

  function title() {
    return (config.title || shellTitle).replace(/[\p{Cc}\u202a-\u202e\u2066-\u2069]/gu, "").slice(0, 512)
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
    // An enquiry must not be able to submit commands or inject control keys.
    const reply = config["enquiry-response"]?.replace(/\p{Cc}/gu, "").slice(0, 256)
    if (reply && !disconnected) term.input(reply, false)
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
      config["cursor-click-to-move"] !== "false" && prompt !== false && term.buffer.active.type === "normal"
  }
  function reset() {
    keyboardLocked = false
    unicodeForced = false
    shiftOverride = undefined
    prompt = undefined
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
    ...[133, 633].map((id) =>
      term.parser.registerOscHandler(id, (data) => {
        const action = data.split(";", 1)[0]
        if (["A", "B", "C", "D"].includes(action)) {
          prompt = action === "A" || action === "B"
          refreshPrompt()
        }
        return false
      }),
    ),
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
        if (params.length === 1 && params[0] === 12 && config["cursor-style-blink"]) return true
        return false
      }),
    ]),
  ]
  return {
    title,
    update(next: TerminalConfig) {
      config = next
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
      refreshInput()
    },
    dispose() {
      for (const listener of listeners) listener.dispose()
      c0?.clearExecuteHandler("\x05")
      if (selection && forceSelection) selection.shouldForceSelection = forceSelection
      if (mouse && report) mouse.triggerMouseEvent = report
    },
  }
}
