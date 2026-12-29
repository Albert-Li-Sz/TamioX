import type { IMarker, Terminal } from "@xterm/xterm"

interface Action {
  title: string
  initial?: string
  options?: Record<string, string>
}

export const shortcutActions: Record<string, Action> = {
  copy_to_clipboard: { title: "Copy selection" },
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
  clear_screen: { title: "Clear scrollback" },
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
  text: { title: "Send literal text", initial: "" },
  cursor_key: {
    title: "Send cursor key",
    initial: "up",
    options: { left: "Left", right: "Right", up: "Move up", down: "Move down" },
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

export function validArgument(action: string, value: string) {
  if (
    !Object.hasOwn(shortcutActions, action) ||
    value.length > 1024 ||
    /[\x00-\x1f\x7f-\x9f\u2028\u2029]/.test(value)
  )
    return false
  const spec = shortcutActions[action]
  if (spec.options) return Object.hasOwn(spec.options, value)
  if (spec.initial === undefined) return value === ""
  if (action === "text" || action === "search") return value !== ""
  if (action === "csi") return /^[0-?]*[ -/]*[@-~]$/.test(value)
  if (action === "esc") return /^[ -~]{1,64}$/.test(value)
  const n = Number(value)
  if (!/^-?(?:\d+\.?\d*|\.\d+)$/.test(value) || !Number.isFinite(n)) return false
  if (action === "set_font_size") return n >= 4 && n <= 60
  if (action === "increase_font_size" || action === "decrease_font_size") return n > 0 && n <= 60
  if (action === "scroll_to_row") return Number.isSafeInteger(n) && n >= 0 && n < 2147483648
  return n !== 0 && Math.abs(n) <= 1000000 && (action === "scroll_page_fractional" || Number.isInteger(n))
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
  ]
    .join(" ")
    .split(" "),
)
function validKey(key: string) {
  return /^(?:[a-z0-9]|f(?:[1-9]|1\d|2[0-5])|numpad\d|lang[1-5])$/.test(key) || namedKeys.has(key)
}
function keyName(code: string) {
  return code
    .replace(/^Key([A-Z])$/, "$1")
    .replace(/^Digit([0-9])$/, "$1")
    .replace(/([a-z])([A-Z])/g, "$1_$2")
    .toLowerCase()
    .replace(/^(key|digit)_([a-z0-9])$/, "$2")
    .replace(/^(numpad|launch_app|lang)_(\d)$/, "$1$2")
}
export function keyTrigger(e: KeyboardEvent) {
  if (
    e.isComposing ||
    e.getModifierState?.("AltGraph") ||
    /^(Control|Alt|Shift|Meta|CapsLock|Process|Dead|Unidentified)$/.test(e.key)
  )
    return ""
  const key = keyName(e.code || e.key)
  if (!validKey(key)) return ""
  return [e.ctrlKey && "ctrl", e.altKey && "alt", e.shiftKey && "shift", e.metaKey && "super", key]
    .filter(Boolean)
    .join("+")
}
function canonicalStep(raw: string) {
  const plus = raw === "+" || raw.endsWith("++")
  const parts = (plus ? raw.slice(0, -1) + "equal" : raw).split("+")
  const key = keyName((parts.pop() || "").replace(/^physical:/i, ""))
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
  // Prefixes affect dispatch, never shortcut identity. The most recent
  // binding for the same physical sequence replaces any earlier binding.
  const steps = left.split(">").map(canonicalStep)
  if (steps.length > 4 || steps.some((s) => !s)) return
  const trigger = steps.join(">")
  const value = line.slice(split + 1).trimStart()
  const colon = value.indexOf(":")
  const action = (colon === -1 ? value : value.slice(0, colon)).trim()
  const argument = colon === -1 ? "" : value.slice(colon + 1)
  if (!validArgument(action, argument)) return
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
        [...prefixes, trigger].join(":") + "=" + action + (argument ? ":" + argument : ""),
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
  return { find: replaced("super+f", "start_search"), zoom: replaced("super+0", "reset_font_size") }
}

// Window commands must still reach the application while xterm has focus.
export function reservedStep(trigger: string) {
  return (
    trigger === "ctrl+alt+shift+t" ||
    /^(?:super|ctrl\+shift)\+(?:n|t|w|comma|[1-5])$/.test(trigger) ||
    /^(?:shift\+super\+(?:n|t|s)|ctrl\+shift\+s|ctrl\+super\+[fs]|super\+[hqm]|alt\+super\+h)$/.test(trigger)
  )
}

const promptMarkers = new WeakMap<Terminal, IMarker[]>()
export function trackTerminalPrompts(term: Terminal) {
  const markers: IMarker[] = []
  promptMarkers.set(term, markers)
  function record(data: string) {
    if (term.buffer.active.type === "normal" && /^A(;|$)/.test(data)) {
      const line = term.buffer.active.baseY + term.buffer.active.cursorY
      if (line !== markers.at(-1)?.line) {
        const marker = term.registerMarker()
        if (marker) {
          markers.push(marker)
          if (markers.length > 1024) markers.shift()?.dispose()
        }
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
  if (term.buffer.active.type !== "normal") return
  const top = term.buffer.active.viewportY
  const entries = (promptMarkers.get(term) || []).filter(
    (m) => !m.isDisposed && (count > 0 ? m.line > top : m.line < top),
  )
  return entries.at(count > 0 ? count - 1 : count)?.line
}
function adjustSelection(term: Terminal, direction: string) {
  const selection = term.getSelectionPosition()
  if (!selection) return
  const { start, end } = selection
  const total = term.buffer.active.length * term.cols
  const line = end.y * term.cols
  const from = start.y * term.cols + start.x
  const to = line + end.x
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
  const target = Math.min(total, Math.max(0, targets[direction]))
  if (target === from) term.clearSelection()
  else {
    const pos = Math.min(from, target)
    term.select(pos % term.cols, Math.floor(pos / term.cols), Math.abs(target - from))
  }
}

interface Callbacks {
  action?: (name: string) => boolean
  paste: () => Promise<void>
  copy: () => Promise<void>
  pasteSelection?: () => void
  copyTitle?: () => void
  copyLink?: () => void
  canPasteSelection?: () => boolean
  canCopyTitle?: () => boolean
  canCopyLink?: () => boolean
  toggleMouse?: () => void
  toggleReadonly?: () => void
}
function canPerform(term: Terminal, { action, argument }: Binding, hooks: Callbacks) {
  switch (action) {
    case "copy_to_clipboard":
      return !!hooks.copy && term.hasSelection()
    case "adjust_selection":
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
      return false
    default:
      return true
  }
}
function runBinding(term: Terminal, { action, argument }: Binding, hooks: Callbacks) {
  switch (action) {
    case "copy_to_clipboard":
      void hooks.copy()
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
      term.clear()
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
    // Only the three line-editing escapes in the bundled macOS bindings are
    // decoded. Literal shortcut text must never expand into a submitted line.
    case "text": {
      const key =
        argument === "\\x01"
          ? "\x01"
          : argument === "\\x05"
            ? "\x05"
            : argument === "\\x15"
              ? "\x15"
              : argument
      term.input(key, true)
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
      term.input((term.modes.applicationCursorKeysMode ? "\x1bO" : "\x1b[") + arrow[argument], true)
      break
    }
    case "ignore":
    case "end_key_sequence":
      break
    default:
      return hooks.action?.(action + (argument ? ":" + argument : "")) ?? false
  }
  return true
}

interface ShortcutState {
  raw: string
  bindings: Map<string, Binding>
  prefixes: Map<string, Binding[]>
  pending: string
  started: number
}
const state = new WeakMap<Terminal, ShortcutState>()
function shortcutState(term: Terminal, raw: string) {
  const cached = state.get(term)
  if (cached && cached.raw === raw) return cached
  const bindings = effectiveBindings(raw)
  const prefixes = new Map<string, Binding[]>()
  for (const item of bindings.values()) {
    if (item.action === "unbind") continue
    const parts = item.trigger.split(">")
    if (parts.some(reservedStep)) continue
    while (parts.length > 1) {
      parts.pop()
      const key = parts.join(">")
      const matches = prefixes.get(key) ?? []
      matches.push(item)
      prefixes.set(key, matches)
    }
  }
  const current = { raw, bindings, prefixes, pending: "", started: 0 }
  state.set(term, current)
  return current
}
export function handleTerminalKey(
  term: Terminal,
  event: KeyboardEvent,
  prefs: Record<string, string>,
  hooks: Callbacks,
) {
  if (event.type !== "keydown" || event.defaultPrevented) return !event.defaultPrevented
  const step = keyTrigger(event)
  if (!step) return true
  const session = shortcutState(term, prefs.keybind || "")
  if (reservedStep(step)) {
    session.pending = ""
    return false
  }
  const now = Date.now()
  const previous = now - session.started < 1800 ? session.pending : ""
  session.pending = ""
  let trigger = previous ? previous + ">" + step : step
  if (!session.bindings.has(trigger) && !session.prefixes.has(trigger)) trigger = step
  const binding = session.bindings.get(trigger)
  const pending = session.prefixes.get(trigger)
  const cancelled =
    previous && (step === "escape" || session.bindings.get(step)?.action === "end_key_sequence")
  if (cancelled) {
    if (
      session.bindings.get(step)?.action === "end_key_sequence" &&
      session.bindings.get(step)?.prefixes?.includes("unconsumed")
    )
      return true
  } else if (pending) {
    // A shared prefix belongs to all available continuations. It can pass
    // through only if none of them needs the terminal to consume the key.
    const candidates = pending.filter(
      (item) => !item.prefixes?.includes("performable") || canPerform(term, item, hooks),
    )
    if (!candidates.length) return true
    session.pending = trigger
    session.started = now
    if (candidates.every((item) => item.prefixes?.includes("unconsumed"))) return true
  } else {
    if (!binding || binding.action === "unbind") return true
    if (binding.action === "adjust_selection" && !term.hasSelection()) return true
    const conditional = binding.prefixes?.includes("performable")
    if (conditional && !canPerform(term, binding, hooks)) return true
    const performed = runBinding(term, binding, hooks)
    if ((conditional && !performed) || binding.prefixes?.includes("unconsumed")) return true
  }
  event.preventDefault()
  event.stopPropagation()
  return false
}
