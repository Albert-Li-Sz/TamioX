import type { IMarker, Terminal } from "@xterm/xterm"

interface Action {
  title: string
  initial?: string
  options?: Record<string, string>
}

export const shortcutActions: Record<string, Action> = {
  copy_to_clipboard: {
    title: "Copy selection",
    initial: "plain",
    options: { "": "Default", plain: "Plain text", vt: "VT sequences", html: "HTML", mixed: "Text and HTML" },
  },
  paste_from_clipboard: { title: "Paste from clipboard" },
  paste_from_selection: { title: "Paste last selection" },
  copy_url_to_clipboard: { title: "Copy hovered URL" },
  copy_title_to_clipboard: { title: "Copy session title" },
  select_all: { title: "Select all text" },
  adjust_selection: {
    title: "Adjust selection",
    initial: "right",
    options: {
      left: "Left",
      right: "Right",
      up: "Move up",
      down: "Move down",
      page_up: "Page up",
      page_down: "Page down",
      home: "Top of buffer",
      end: "Bottom of buffer",
      beginning_of_line: "Start of line",
      end_of_line: "End of line",
    },
  },
  clear_screen: { title: "Clear screen and scrollback" },
  reset: { title: "Reset terminal state" },
  scroll_to_top: { title: "Scroll to top" },
  scroll_to_bottom: { title: "Scroll to bottom" },
  scroll_to_selection: { title: "Scroll to selection" },
  scroll_to_row: { title: "Scroll to row", initial: "0" },
  scroll_page_up: { title: "Scroll up a page" },
  scroll_page_down: { title: "Scroll down a page" },
  scroll_page_fractional: { title: "Scroll by pages", initial: "0.5" },
  scroll_page_lines: { title: "Scroll by lines", initial: "1" },
  jump_to_prompt: { title: "Jump between shell prompts", initial: "-1" },
  increase_font_size: { title: "Increase font size", initial: "1" },
  decrease_font_size: { title: "Decrease font size", initial: "1" },
  reset_font_size: { title: "Reset font size" },
  set_font_size: { title: "Set font size", initial: "14" },
  start_search: { title: "Find in terminal" },
  search: { title: "Find specific text", initial: "" },
  search_selection: { title: "Find selection" },
  navigate_search: {
    title: "Navigate matches",
    initial: "next",
    options: { next: "Next match", previous: "Previous match" },
  },
  end_search: { title: "Close search" },
  toggle_snippets: { title: "Toggle snippets" },
  toggle_readonly: { title: "Toggle read-only mode" },
  toggle_mouse_reporting: { title: "Toggle mouse reporting" },
  text: { title: "Send text with escapes", initial: "" },
  cursor_key: {
    title: "Send cursor key",
    initial: "up",
    options: {
      "": "Use the pressed arrow key",
      left: "Left",
      right: "Right",
      up: "Move up",
      down: "Move down",
    },
  },
  csi: { title: "Send CSI sequence", initial: "A" },
  esc: { title: "Send Escape sequence", initial: "b" },
  ignore: { title: "Ignore key" },
  end_key_sequence: { title: "Cancel key sequence" },
  unbind: { title: "Remove default shortcut" },
}
export interface Binding {
  trigger: string
  action: string
  argument: string
  prefixes?: BindingPrefix[]
}
export type BindingPrefix = "performable" | "unconsumed"

// Ghostty interprets hexadecimal escapes as bytes, so a UTF-8 character
// can span several of them. The PTY bridge accepts only valid UTF-8.
export function shortcutText(value: string) {
  if (!value.includes("\\")) return value
  const escapes: Record<string, string> = { n: "\n", r: "\r", t: "\t", "\\": "\\", '"': '"', "'": "'" }
  const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true })
  let result = ""
  try {
    for (let i = 0; i < value.length; i++) {
      if (value[i] !== "\\") {
        result += value[i]
        continue
      }
      const c = value[++i]
      if (Object.hasOwn(escapes, c)) result += escapes[c]
      else if (c === "x") {
        const bytes = []
        for (;;) {
          const pair = value.slice(i + 1, i + 3)
          if (!/^[\da-f]{2}$/i.test(pair)) return
          bytes.push(parseInt(pair, 16))
          i += 2
          if (!value.startsWith("\\x", i + 1)) break
          i += 2
        }
        result += decoder.decode(Uint8Array.from(bytes))
      } else if (c === "u" && value[i + 1] === "{") {
        const hex = /^\{([\da-f]{1,6})\}/i.exec(value.slice(i + 1))
        if (!hex) return
        const point = parseInt(hex[1], 16)
        if (point > 0x10ffff || (point >= 0xd800 && point <= 0xdfff)) return
        result += String.fromCodePoint(point)
        i += hex[0].length
      } else {
        // Old shortcuts may contain a path with an unescaped backslash.
        result += "\\" + (c || "")
      }
    }
  } catch {
    return
  }
  return result
}

export function validArgument(action: string, value: string) {
  if (
    !Object.hasOwn(shortcutActions, action) ||
    value.length > 131072 ||
    /[\x00-\x1f\x7f-\x9f\u2028\u2029]/.test(value)
  )
    return false
  const spec = shortcutActions[action]
  if (spec.options) return Object.hasOwn(spec.options, value)
  if (spec.initial === undefined) return value === ""
  if (action === "text") return value !== "" && shortcutText(value) !== undefined
  if (action === "search") return true
  if (action === "csi") return /^[0-?]*[ -/]*[@-~]$/.test(value)
  if (action === "esc") return value !== ""
  const n = Number(value)
  if (!/^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(value) || !Number.isFinite(n)) return false
  if (action === "set_font_size") return n >= 4 && n <= 60
  if (action === "increase_font_size" || action === "decrease_font_size") return n > 0
  if (action === "scroll_to_row") return Number.isSafeInteger(n) && n >= 0
  if (action === "scroll_page_fractional") return Math.abs(n) <= Number.MAX_SAFE_INTEGER
  return Number.isSafeInteger(n)
}

const modifiers = ["ctrl", "alt", "shift", "super"]
// WebView key codes are predictable, but the text editor can also receive
// hand-written names. Reject typos before they become unreachable bindings.
const namedKeys = new Set(
  [
    "backquote backslash bracket_left bracket_right comma equal intl_backslash intl_ro intl_yen minus period quote semicolon slash",
    "backspace context_menu enter space tab convert kana_mode non_convert delete end help home insert page_down page_up",
    "arrow_down arrow_left arrow_right arrow_up num_lock escape fn fn_lock print_screen scroll_lock pause",
    "browser_back browser_favorites browser_forward browser_home browser_refresh browser_search browser_stop",
    "eject launch_app1 launch_app2 launch_mail media_play_pause media_select media_stop media_track_next media_track_previous",
    "power sleep audio_volume_down audio_volume_mute audio_volume_up wake_up copy cut paste undo redo open find select again props",
    "numpad_add numpad_backspace numpad_clear numpad_clear_entry numpad_comma numpad_decimal numpad_divide numpad_enter numpad_equal",
    "numpad_memory_add numpad_memory_clear numpad_memory_recall numpad_memory_store numpad_memory_subtract numpad_multiply",
    "numpad_paren_left numpad_paren_right numpad_subtract numpad_separator numpad_hash numpad_star",
    "numpad_up numpad_down numpad_right numpad_left numpad_begin numpad_home numpad_end numpad_insert numpad_delete numpad_page_up numpad_page_down",
  ]
    .join(" ")
    .split(" "),
)
function validKey(key: string) {
  return (
    /^(?:[^\p{C}\s>=+]|key_[a-z]|digit_\d|f(?:[1-9]|1\d|2[0-5])|numpad\d|lang[1-5])$/u.test(key) ||
    namedKeys.has(key)
  )
}
function keyName(code: string) {
  return code
    .replace(/^Key([A-Z])$/, "key_$1")
    .replace(/^Digit([0-9])$/, "digit_$1")
    .replace(/([a-z])([A-Z])/g, "$1_$2")
    .toLowerCase()
    .replace(/^(numpad|launch_app|lang)_(\d)$/, "$1$2")
}
const keypad: Record<string, string> = {
  ArrowUp: "up",
  ArrowDown: "down",
  ArrowLeft: "left",
  ArrowRight: "right",
  Clear: "begin",
  Begin: "begin",
  Home: "home",
  End: "end",
  Insert: "insert",
  Delete: "delete",
  PageUp: "page_up",
  PageDown: "page_down",
}
export function keyTrigger(e: KeyboardEvent, physical = false) {
  if (
    e.isComposing ||
    e.getModifierState?.("AltGraph") ||
    /^(Control|Alt|Shift|Meta|CapsLock|Process|Dead|Unidentified)$/.test(e.key)
  )
    return ""
  let key = keyName(e.code || e.key)
  if (!physical) {
    if (e.code?.startsWith("Numpad") || e.location === 3) {
      if (Object.hasOwn(keypad, e.key)) key = "numpad_" + keypad[e.key]
    } else if (e.key === " ") key = "space"
    else if (validKey(e.key.toLowerCase()) && [...e.key].length === 1) key = e.key.toLowerCase()
    else if (/^Digit\d$/.test(e.key)) key = e.key.slice(-1)
  }
  if (!validKey(key)) return ""
  return [e.ctrlKey && "ctrl", e.altKey && "alt", e.shiftKey && "shift", e.metaKey && "super", key]
    .filter(Boolean)
    .join("+")
}
function canonicalStep(raw: string) {
  const plus = raw === "+" || raw.endsWith("++")
  const parts = (plus ? raw.slice(0, -1) + "equal" : raw).split("+")
  const rawKey = parts.pop() || ""
  let key = keyName(rawKey.replace(/^physical:/i, ""))
  if (/^physical:/i.test(rawKey)) {
    if (/^[a-z]$/.test(key)) key = "key_" + key
    else if (/^\d$/.test(key)) key = "digit_" + key
    else if ([...key].length === 1) return ""
  }
  if (!validKey(key) || parts.length > 4) return ""
  const mods = new Set(
    parts.map((p) =>
      p
        .toLowerCase()
        .replace(/^(cmd|meta|command)$/, "super")
        .replace(/^(opt|option)$/, "alt")
        .replace(/^control$/, "ctrl"),
    ),
  )
  if (mods.size !== parts.length || [...mods].some((mod) => !modifiers.includes(mod))) return ""
  if (plus) mods.add("shift")
  return [...modifiers.filter((mod) => mods.has(mod)), key].join("+")
}

export function parseBinding(raw: string): Binding | undefined {
  const line = raw.replace(/^\s*keybind\s*=\s*/, "")
  const split = line.indexOf("=")
  if (split <= 0) return
  let left = line.slice(0, split).replace(/\s/g, "")
  const prefixes: BindingPrefix[] = []
  while (left.startsWith("performable:") || left.startsWith("unconsumed:")) {
    const prefix = left.startsWith("performable:") ? "performable" : "unconsumed"
    if (!prefixes.includes(prefix)) prefixes.push(prefix)
    left = left.slice(prefix.length + 1)
  }
  // Keep physical KeyA / key_a distinct from the character a.
  const steps = left.split(">").map(canonicalStep)
  if (steps.some((s) => !s)) return
  const trigger = steps.join(">")
  const value = line.slice(split + 1).trimStart()
  const colon = value.indexOf(":")
  const action = (colon === -1 ? value : value.slice(0, colon)).trim()
  const argument = colon === -1 ? "" : value.slice(colon + 1)
  if ((action === "search" && colon < 0) || !validArgument(action, argument)) return
  return { trigger, action, argument, ...(prefixes.length ? { prefixes } : {}) }
}

export function parseBindings(raw = "") {
  const parsed = new Map<string, Binding>()
  for (const line of raw.split(/\r?\n/)) {
    const binding = parseBinding(line)
    if (binding) parsed.set(binding.trigger, binding)
  }
  return parsed
}

export function serializeBindings(items: Iterable<Binding>) {
  return [...items]
    .map(
      ({ trigger, action, argument, prefixes = [] }) =>
        [...prefixes, trigger].join(":") +
        "=" +
        action +
        (argument || action === "search" ? ":" + argument : ""),
    )
    .join("\n")
}

// A recording only replaces its own triggers. Leave any other hand-written
// lines, including aliases and the order of their prefixes, untouched.
export function editBindings(raw: string, changes: Map<string, Binding | undefined>) {
  const pending = new Map(changes)
  const output: string[] = []
  for (const line of raw.split(/\r?\n/)) {
    const key = parseBinding(line)?.trigger
    if (!key || !changes.has(key)) {
      if (raw) output.push(line)
      continue
    }
    const replacement = pending.get(key)
    if (replacement) output.push(serializeBindings([replacement]))
    pending.delete(key)
  }
  for (const binding of pending.values()) if (binding) output.push(serializeBindings([binding]))
  const result = output.join("\n")
  return result.trim() ? result : ""
}
export const macKeyboard = typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform)
const keyLabels: Record<string, string> = {
  super: macKeyboard ? "⌘" : "Meta",
  ctrl: macKeyboard ? "⌃" : "Ctrl",
  alt: macKeyboard ? "⌥" : "Alt",
  shift: macKeyboard ? "⇧" : "Shift",
  equal: "=",
  minus: "−",
  comma: ",",
  period: ".",
  slash: "/",
  backslash: "\\",
  backquote: "`",
  bracket_left: "[",
  bracket_right: "]",
  semicolon: ";",
  quote: "'",
  arrow_up: "↑",
  arrow_down: "↓",
  arrow_right: "→",
  arrow_left: "←",
  escape: "Esc",
}
export function triggerLabel(trigger: string) {
  return trigger
    .split(">")
    .map((step) =>
      step
        .split("+")
        .map((code) => keyLabels[code] || code.replace(/_/g, " ").toUpperCase())
        .join(macKeyboard ? "" : "+"),
    )
    .join(" → ")
}

export function defaultBindings(mac = macKeyboard) {
  const modifier = mac ? "super+" : "ctrl+shift+"
  const zoom = mac ? "super+" : "ctrl+"
  return parseBindings(
    [
      ...(mac ? [] : ["performable:ctrl+c=copy_to_clipboard"]),
      modifier + "c=copy_to_clipboard",
      modifier + "v=paste_from_clipboard",
      modifier + "a=select_all",
      modifier + "f=start_search",
      (mac ? "alt+super+s" : "ctrl+alt+s") + "=toggle_snippets",
      zoom + "equal=increase_font_size:1",
      zoom + "shift+equal=increase_font_size:1",
      zoom + "minus=decrease_font_size:1",
      zoom + "0=reset_font_size",
      modifier + "k=clear_screen",
      modifier + "home=scroll_to_top",
      modifier + "end=scroll_to_bottom",
      modifier + "page_up=scroll_page_up",
      modifier + "page_down=scroll_page_down",
      modifier + "arrow_up=jump_to_prompt:-1",
      modifier + "arrow_down=jump_to_prompt:1",
      ...["up", "down", "left", "right"].map((key) => "shift+arrow_" + key + "=adjust_selection:" + key),
      ...["home", "end", "page_up", "page_down"].map((key) => "shift+" + key + "=adjust_selection:" + key),
      ...(mac
        ? [
            "shift+super+v=paste_from_selection",
            "shift+super+arrow_up=jump_to_prompt:-1",
            "shift+super+arrow_down=jump_to_prompt:1",
            "alt+arrow_left=esc:b",
            "alt+arrow_right=esc:f",
            "super+arrow_left=text:\\x01",
            "super+arrow_right=text:\\x05",
            "super+backspace=text:\\x15",
          ]
        : [
            typeof navigator !== "undefined" && /Win/.test(navigator.platform)
              ? "shift+insert=paste_from_clipboard"
              : "shift+insert=paste_from_selection",
          ]),
    ].join("\n"),
  )
}
export function effectiveBindings(raw: string) {
  return new Map([...defaultBindings(), ...parseBindings(raw)])
}

// Cocoa handles menu accelerators before the WebView receives a key event.
// Keep the menu command available, but release a key overridden by the user.
export function reservedNativeBindings(terminal: Record<string, string>): { find: boolean; zoom: boolean } {
  const overrides = parseBindings(terminal.keybind)
  function replaced(trigger: string, action: string) {
    const direct = overrides.get(trigger)
    if (direct && (direct.action !== action || direct.prefixes?.length)) return true
    for (const binding of overrides.values()) {
      if (binding.action !== "unbind" && binding.trigger.startsWith(trigger + ">")) return true
    }
    return false
  }
  return {
    find: replaced("super+f", "start_search") || replaced("super+key_f", "start_search"),
    zoom: replaced("super+0", "reset_font_size") || replaced("super+digit_0", "reset_font_size"),
  }
}

// Window commands must still reach the application while xterm has focus.
export function reservedStep(trigger: string) {
  return reservedStepForPlatform(trigger, macKeyboard)
}

export function reservedStepForPlatform(trigger: string, mac: boolean) {
  trigger = trigger.replace(/\+(?:key|digit)_([a-z0-9])$/, "+$1").replace(/\+,$/, "+comma")
  if (mac && (trigger.startsWith("ctrl+shift+") || trigger === "ctrl+alt+shift+t")) return false
  return (
    trigger === "ctrl+alt+shift+t" ||
    /^(?:super|ctrl\+shift)\+(?:n|t|w|comma|[1-5])$/.test(trigger) ||
    /^(?:shift\+super\+(?:n|t|s)|ctrl\+shift\+s|ctrl\+super\+[fs]|super\+[hqm]|alt\+super\+h)$/.test(trigger)
  )
}

const promptMarkers = new WeakMap<Terminal, Set<IMarker>>()
export function trackTerminalPrompts(term: Terminal) {
  const markers = new Set<IMarker>()
  let highest: IMarker | undefined
  promptMarkers.set(term, markers)
  function record(data: string) {
    if (term.buffer.active.type === "normal" && /^A(;|$)/.test(data)) {
      const line = term.buffer.active.baseY + term.buffer.active.cursorY
      // OSC 133 and OSC 633 can both describe the same prompt. Retain
      // one marker per line until xterm trims the line from scrollback.
      if (highest?.line === line) return false
      if (highest && (highest.isDisposed || line <= highest.line)) {
        for (const m of markers) if (m.line === line) return false
      }
      const marker = term.registerMarker()
      if (marker) {
        markers.add(marker)
        marker.onDispose?.(() => markers.delete(marker))
        if (!highest || highest.isDisposed || line > highest.line) highest = marker
      }
    }
    return false
  }
  const subscriptions = [133, 633].map((id) => term.parser.registerOscHandler(id, record))
  return {
    dispose() {
      subscriptions.forEach((s) => s.dispose())
      markers.forEach((m) => m.dispose())
      promptMarkers.delete(term)
    },
  }
}
function promptLine(term: Terminal, count: number) {
  if (!count || term.buffer.active.type !== "normal") return
  const top = term.buffer.active.viewportY
  const entries = [...(promptMarkers.get(term) || [])]
    .filter((m) => !m.isDisposed && (count > 0 ? m.line > top : m.line < top))
    .sort((a, b) => a.line - b.line)
  return entries.at(count > 0 ? count - 1 : count)?.line
}
interface SelectionAnchor {
  buffer: Terminal["buffer"]["active"]
  cols: number
  fixed: number
  moving: number
}
const anchors = new WeakMap<Terminal, SelectionAnchor>()

function currentAnchor(term: Terminal) {
  const saved = anchors.get(term)
  if (saved?.buffer !== term.buffer?.active || saved?.cols !== term.cols) return
  return saved
}
function hasAnchor(term: Terminal) {
  if (term.hasSelection()) return true
  const anchor = currentAnchor(term)
  return !!anchor && anchor.fixed === anchor.moving
}
function adjustSelection(term: Terminal, direction: string) {
  const buffer = term.buffer.active
  let anchor = currentAnchor(term)
  const selection = term.getSelectionPosition()
  if (selection) {
    const start = selection.start.y * term.cols + selection.start.x
    const end = selection.end.y * term.cols + selection.end.x
    if (
      !anchor ||
      Math.min(anchor.fixed, anchor.moving) !== start ||
      Math.max(anchor.fixed, anchor.moving) !== end
    ) {
      // The public xterm selection range is sorted. Only the initial mouse
      // selection needs the original drag direction from xterm's model.
      const core = (
        term as unknown as {
          _core?: { _selectionService?: { _model?: { areSelectionValuesReversed?(): boolean } } }
        }
      )._core
      const reverse = core?._selectionService?._model?.areSelectionValuesReversed?.()
      anchor = { buffer, cols: term.cols, fixed: reverse ? end : start, moving: reverse ? start : end }
    }
  }
  if (!anchor) return
  const { fixed: from, moving: to } = anchor
  const total = term.buffer.active.length * term.cols
  const line = Math.floor((to > from ? to - 1 : to) / term.cols) * term.cols
  const targets: Record<string, number> = {
    left: to - 1,
    right: to + 1,
    up: to - term.cols,
    down: to + term.cols,
    home: 0,
    end: total,
    page_up: to - term.rows * term.cols,
    page_down: to + term.rows * term.cols,
    beginning_of_line: line,
    end_of_line: line + term.cols,
  }
  let target = Math.min(total, Math.max(0, targets[direction]))
  // A double-width character has one trailing cell with zero width.
  if (
    target % term.cols &&
    buffer
      .getLine(Math.floor(target / term.cols))
      ?.getCell(target % term.cols)
      ?.getWidth() === 0
  ) {
    target += target < to ? -1 : 1
  }
  if (target === from) term.clearSelection()
  else {
    const pos = Math.min(from, target)
    term.select(pos % term.cols, Math.floor(pos / term.cols), Math.abs(target - from))
  }
  anchor.moving = target
  anchors.set(term, anchor)
}

interface Callbacks {
  action?: (name: string) => boolean
  paste: () => Promise<void>
  copy: (format?: string) => Promise<void>
  pasteText?: (text: string) => Promise<void>
  pasteSelection?: () => void
  copyTitle?: () => void
  copyLink?: () => void
  canPasteSelection?: () => boolean
  canCopyTitle?: () => boolean
  canCopyLink?: () => boolean
  toggleMouse?: () => void
  toggleReadonly?: () => void
}
function canPerform(term: Terminal, { trigger, action, argument }: Binding, hooks: Callbacks) {
  switch (action) {
    case "copy_to_clipboard":
      return !!hooks.copy && term.hasSelection()
    case "adjust_selection":
      return hasAnchor(term)
    case "scroll_to_selection":
    case "search_selection":
      return term.hasSelection()
    case "copy_title_to_clipboard":
      return !!hooks.copyTitle && (hooks.canCopyTitle?.() ?? true)
    case "copy_url_to_clipboard":
      return !!hooks.copyLink && (hooks.canCopyLink?.() ?? true)
    case "paste_from_selection":
      return !term.options?.disableStdin && !!hooks.pasteSelection && (hooks.canPasteSelection?.() ?? true)
    // Do not read the system clipboard merely to decide whether a shortcut
    // can start a paste. The runtime handles approval after dispatch.
    case "paste_from_clipboard":
      return !term.options?.disableStdin && !!hooks.paste
    case "text":
    case "esc":
    case "csi":
    case "cursor_key":
      return !term.options?.disableStdin
    case "jump_to_prompt":
      return promptLine(term, Number(argument)) !== undefined
    case "clear_screen":
      return term.buffer.active.type === "normal"
    case "scroll_to_top":
    case "scroll_page_up":
      return term.buffer.active.viewportY > 0
    case "scroll_to_bottom":
    case "scroll_page_down":
      return term.buffer.active.viewportY < term.buffer.active.baseY
    case "scroll_to_row":
      return term.buffer.active.viewportY !== Math.min(Number(argument), term.buffer.active.baseY)
    case "scroll_page_lines":
    case "scroll_page_fractional": {
      const lines =
        action === "scroll_page_lines" ? Number(argument) : Math.round(Number(argument) * term.rows)
      return lines > 0
        ? term.buffer.active.viewportY < term.buffer.active.baseY
        : lines < 0 && term.buffer.active.viewportY > 0
    }
    case "toggle_readonly":
      return !!hooks.toggleReadonly
    case "toggle_mouse_reporting":
      return !!hooks.toggleMouse
    case "end_key_sequence":
      return trigger.includes(">") || !!state.get(term)?.pending
    default:
      return true
  }
}
function runBinding(term: Terminal, { action, argument }: Binding, hooks: Callbacks, key: string) {
  switch (action) {
    case "copy_to_clipboard":
      void hooks.copy(argument)
      break
    case "paste_from_clipboard":
      void hooks.paste()
      break
    case "paste_from_selection":
      hooks.pasteSelection?.()
      break
    case "copy_title_to_clipboard":
      hooks.copyTitle?.()
      break
    case "copy_url_to_clipboard":
      hooks.copyLink?.()
      break
    case "toggle_mouse_reporting":
      hooks.toggleMouse?.()
      break
    case "toggle_readonly":
      hooks.toggleReadonly?.()
      break
    case "select_all":
      term.selectAll()
      break
    case "adjust_selection":
      adjustSelection(term, argument)
      break
    case "clear_screen":
      if (term.buffer.active.type !== "normal") return false
      // xterm.clear() leaves the current row intact, including on row zero.
      // Erase display and scrollback locally without submitting shell input.
      term.clearSelection()
      term.write("\x1b[H\x1b[2J\x1b[3J")
      break
    case "reset":
      term.reset()
      break
    case "scroll_to_top":
      term.scrollToTop()
      break
    case "scroll_to_bottom":
      term.scrollToBottom()
      break
    case "scroll_to_selection": {
      const row = term.getSelectionPosition()?.start.y
      if (row !== undefined) term.scrollToLine(row)
      break
    }
    case "scroll_to_row":
      term.scrollToLine(Number(argument))
      break
    case "scroll_page_up":
      term.scrollPages(-1)
      break
    case "scroll_page_down":
      term.scrollPages(1)
      break
    case "scroll_page_fractional":
      term.scrollLines(Math.round(Number(argument) * term.rows))
      break
    case "scroll_page_lines":
      term.scrollLines(Number(argument))
      break
    case "jump_to_prompt": {
      const line = promptLine(term, Number(argument))
      if (line !== undefined) term.scrollToLine(line)
      break
    }
    case "text": {
      const text = shortcutText(argument)
      if (!text) return false
      // Existing literal shortcuts can contain paths with \\n or \\r. Use
      // the paste confirmation path before a decoded line can run.
      if (/[\r\n\u2028\u2029]/.test(text) && hooks.pasteText) void hooks.pasteText(text)
      else term.input(text, true)
      break
    }
    case "csi":
      term.input("\x1b[" + argument, true)
      break
    case "esc":
      term.input("\x1b" + argument, true)
      break
    case "cursor_key": {
      const arrow: Record<string, string> = { up: "A", down: "B", right: "C", left: "D" }
      const direction = argument || key.replace(/^Arrow/, "").toLowerCase()
      if (!Object.hasOwn(arrow, direction)) return false
      term.input((term.modes.applicationCursorKeysMode ? "\x1bO" : "\x1b[") + arrow[direction], true)
      break
    }
    case "ignore":
    case "end_key_sequence":
      break
    default:
      return hooks.action?.(action + (argument || action === "search" ? ":" + argument : "")) ?? false
  }
  return true
}

interface KeyNode {
  next: Map<string, KeyNode>
  binding?: Binding
  continuations: Binding[]
}
interface ShortcutState {
  raw: string
  root: KeyNode
  pending?: KeyNode
  held: string[]
  timer?: ReturnType<typeof setTimeout>
  finish?: () => void
}
const state = new WeakMap<Terminal, ShortcutState>()

function clearPending(session: ShortcutState) {
  clearTimeout(session.timer)
  session.timer = undefined
  session.finish = undefined
  session.pending = undefined
  session.held = []
}

// Do not replay an incomplete sequence into a different session or after
// the user has left the terminal to focus another control.
export function cancelTerminalKeys(term: Terminal) {
  const session = state.get(term)
  if (session) clearPending(session)
  anchors.delete(term)
}
function keyNode(): KeyNode {
  return { next: new Map(), continuations: [] }
}
function shortcutState(term: Terminal, raw: string) {
  const cached = state.get(term)
  if (cached && cached.raw === raw) return cached
  if (cached) clearPending(cached)
  // Shared trie nodes avoid building every prefix string of long sequences.
  const root = keyNode()
  for (const binding of effectiveBindings(raw).values()) {
    const steps = binding.trigger.split(">")
    if (steps.some(reservedStep)) continue
    let node = root
    for (const step of steps) {
      if (binding.action !== "unbind") node.continuations.push(binding)
      let child = node.next.get(step)
      if (!child) node.next.set(step, (child = keyNode()))
      node = child
    }
    node.binding = binding
  }
  const current: ShortcutState = { raw, root, held: [] }
  state.set(term, current)
  return current
}

function lookup(node: KeyNode, step: string, physical: string, event: KeyboardEvent) {
  // A hardware-specific override must be able to replace a character
  // default. Keypad navigation names take priority over Num Lock digits.
  if (physical !== step && !step.includes("numpad_") && node.next.has(physical))
    return node.next.get(physical)
  const direct = node.next.get(step) || node.next.get(physical)
  if (direct) return direct
  // Shift changes the printed symbol on digit keys. Option can also change
  // the printed letter of a default shortcut on macOS.
  if ((event.shiftKey && !/^\p{L}$/u.test(event.key)) || (macKeyboard && event.altKey))
    return node.next.get(physical.replace(/\+(?:digit|key)_([a-z0-9])$/, "+$1"))
}

// Record the PTY representation when the prefix is pressed. Application
// cursor mode may change before the next key, and a replayed DOM event could
// accidentally invoke an unrelated window command.
function prefixInput(term: Terminal, event: KeyboardEvent) {
  if (term.options?.disableStdin || event.metaKey) return ""
  const { key, altKey, ctrlKey, shiftKey } = event
  const alt = altKey ? "\x1b" : ""
  const mods = 1 + Number(!!shiftKey) + 2 * Number(!!altKey) + 4 * Number(!!ctrlKey)
  const modifier = mods > 1 ? ";" + mods : ""
  const cursor: Record<string, string> = {
    ArrowUp: "A",
    ArrowDown: "B",
    ArrowLeft: "D",
    ArrowRight: "C",
    Home: "H",
    End: "F",
    F1: "P",
    F2: "Q",
    F3: "R",
    F4: "S",
  }
  if (Object.hasOwn(cursor, key)) {
    const mode = modifier
      ? "[1" + modifier
      : key.startsWith("F") || term.modes?.applicationCursorKeysMode
        ? "O"
        : "["
    return "\x1b" + mode + cursor[key]
  }
  const named: Record<string, number> = {
    Insert: 2,
    Delete: 3,
    PageUp: 5,
    PageDown: 6,
    F5: 15,
    F6: 17,
    F7: 18,
    F8: 19,
    F9: 20,
    F10: 21,
    F11: 23,
    F12: 24,
  }
  if (Object.hasOwn(named, key)) return "\x1b[" + named[key] + modifier + "~"
  if (key === "Tab") return shiftKey ? "\x1b[Z" : "\t"
  if (key === "Escape") return alt + "\x1b"
  if (key === "Enter") return alt + "\r"
  if (key === "Backspace") return alt + (ctrlKey ? "\b" : "\x7f")
  if (ctrlKey) {
    if (/^Key[A-Z]$/.test(event.code)) return alt + String.fromCharCode(event.code.charCodeAt(3) - 64)
    if (key === " " || key === "@") return alt + "\x00"
    if (/^[3-7]$/.test(key)) return alt + String.fromCharCode(24 + Number(key))
    if (key === "8") return alt + "\x7f"
    if (/^[\x5b-\x5f]$/.test(key)) return alt + String.fromCharCode(key.charCodeAt(0) - 64)
    return ""
  }
  if ([...key].length !== 1) return ""
  return macKeyboard && !term.options?.macOptionIsMeta ? key : alt + key
}

// A copy may clear its selection before key repeat. Never turn the same press into SIGINT.
const copying = new WeakSet<Terminal>()

export function handleTerminalKey(
  term: Terminal,
  event: KeyboardEvent,
  prefs: Record<string, string>,
  hooks: Callbacks,
) {
  if (event.type !== "keydown" || event.defaultPrevented) return !event.defaultPrevented
  const step = keyTrigger(event)
  if (!step) return true
  const physical = keyTrigger(event, true)
  const session = shortcutState(term, prefs.keybind || "")
  const consume = () => {
    event.preventDefault()
    event.stopPropagation()
    return false
  }
  const flush = () => {
    const held = session.held.join("")
    session.held = []
    if (held && !term.options?.disableStdin) term.input(held, true)
  }
  const replay = () => {
    flush()
    clearPending(session)
  }
  if (reservedStep(step) || reservedStep(physical)) {
    replay()
    anchors.delete(term)
    return false
  }
  if (!event.repeat) copying.delete(term)
  else if (step === "ctrl+c" && copying.has(term)) return consume()
  const root = lookup(session.root, step, physical, event)
  let node = session.pending && lookup(session.pending, step, physical, event)
  if (session.pending && !node) {
    // An explicitly bound Escape *inside* the sequence has priority.
    if (step === "escape" || root?.binding?.action === "end_key_sequence") {
      replay()
      return root?.binding?.action === "end_key_sequence" && root.binding.prefixes?.includes("unconsumed")
        ? true
        : consume()
    }
    if (session.finish) session.finish()
    else replay()
  }
  node ??= root
  if (!node) {
    anchors.delete(term)
    return true
  }
  const canRun = (item: Binding) =>
    item.action !== "unbind" &&
    (item.action !== "adjust_selection" || hasAnchor(term)) &&
    (!item.prefixes?.includes("performable") || canPerform(term, item, hooks))
  const binding = node.binding
  const candidates = node.continuations.filter(canRun)
  const ready = binding && canRun(binding)
  if (candidates.length) {
    clearTimeout(session.timer)
    session.finish = undefined
    session.pending = node
    if (ready) candidates.push(binding)
    const through = candidates.every((item) => item.prefixes?.includes("unconsumed"))
    if (through) flush()
    else session.held.push(prefixInput(term, event))
    if (ready) {
      // Old hand-written settings may contain both a complete shortcut and
      // a longer sequence. Only an ambiguous shortcut needs a timeout.
      session.finish = () => {
        if (binding.action === "end_key_sequence" || !canRun(binding)) return replay()
        const passthrough = binding.prefixes?.includes("unconsumed")
        if (passthrough) replay()
        else clearPending(session)
        runBinding(term, binding, hooks, event.key)
      }
      session.timer = setTimeout(session.finish, 1000)
    }
    return through || consume()
  }
  if (!ready) {
    replay()
    anchors.delete(term)
    return true
  }
  if (binding.action !== "adjust_selection") anchors.delete(term)
  const through = binding.prefixes?.includes("unconsumed")
  if (binding.action === "end_key_sequence" || through) replay()
  else clearPending(session)
  const performed = runBinding(term, binding, hooks, event.key)
  if (performed && !through && step === "ctrl+c" && binding.action === "copy_to_clipboard") copying.add(term)
  if (
    through ||
    (!performed && (binding.prefixes?.includes("performable") || binding.action === "cursor_key"))
  )
    return true
  return consume()
}
