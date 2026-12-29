import { useEffect, useRef, useState, type KeyboardEvent } from "react"
import { normalizeColor, paletteOverrides, type TerminalSetting } from "./terminalCatalog"
import { parseBinding, reservedStep, type Binding } from "./terminalKeyboard"
import { fontNames, fontRanges, openType, validFontNames } from "./terminalRules"

export const maxTerminalBytes = 4_294_967_295

export function validSettingNumber(text: string, min: number, max: number, integer = false) {
  if (!/^[+-]?(?:\d+\.?\d*|\.\d+)$/.test(text)) return false
  const n = Number(text)
  return n >= min && n <= max && (!integer || Number.isInteger(n))
}

export function settingIssue({ control, key }: Pick<TerminalSetting, "control" | "key">, text: string) {
  // The preference model counts UTF-16 units and the vault counts UTF-8 bytes.
  if (text.length > 131072 || new TextEncoder().encode(text).length > 256 * 1024)
    return "This value is too large to save."
  if (key === "enquiry-response" && text.length > 4096) return "The ENQ response exceeds 4096 characters."
  const raw = text.trim()
  if (!raw) return ""
  switch (control) {
    case "color":
      return normalizeColor(raw) ? "" : "Enter a six-digit hex color or an X11 name. Clear to reset."
    case "offset":
      if (
        raw.endsWith("%")
          ? validSettingNumber(raw.slice(0, -1), -100, 500)
          : validSettingNumber(raw, -256, 256)
      )
        return ""
      return "Enter −256 to 256 pixels or −100% to 500%."
    case "font":
      return validFontNames(raw) ? "" : "Check the font names and quote any name containing a comma."
    case "features":
    case "axes":
      for (const item of raw.split(/[,\n]/)) {
        if (openType(item, control === "axes") === "normal")
          return control === "axes"
            ? "Use a four-letter axis and a value, such as wght=600."
            : "Enter a feature such as +zero or -liga."
      }
      return ""
    case "ranges":
      for (const line of raw.split("\n")) {
        if (!line.trim()) continue
        const [ranges, name, extra] = line.split("=")
        if (
          !name ||
          extra !== undefined ||
          !validFontNames(name) ||
          fontNames(name).length !== 1 ||
          fontRanges(line)[0]?.range.split(",").length !== ranges.split(",").length
        )
          return "Check the Unicode ranges and supply one font name per line."
      }
      return ""
    case "padding": {
      const sides = raw.split(",")
      return sides.length <= 2 && sides.every((item) => validSettingNumber(item.trim(), 0, 512, true))
        ? ""
        : "Enter one or two whole numbers from 0 to 512."
    }
    case "scroll":
      for (const item of raw.split(",")) {
        if (!validSettingNumber(item.trim().replace(/^(precision|discrete):\s*/, ""), 0.01, 10000))
          return "Use a number from 0.01 to 10000, optionally prefixed with precision: or discrete:."
      }
      return ""
    case "synthesis":
      return raw
        .split(",")
        .every((item) => /^(?:true|false|(?:no-)?(?:bold|italic|bold-italic))$/.test(item.trim()))
        ? ""
        : "Use true, false, bold, italic or bold-italic. Prefix a style with no- to disable it."
    case "palette":
      return raw.split(/[,\n]/).every((item) => paletteOverrides(item).size === 1)
        ? ""
        : "Enter an index from 0 to 255 and a color, such as 1=red."
    case "style":
      return /[\p{Cc}\u2028\u2029"\\;{}]/u.test(text) ? "Enter a local font style name." : ""
    default:
      return /[\p{Cc}\p{Bidi_Control}\u2028\u2029]/u.test(text)
        ? "Remove control characters from this value."
        : ""
  }
}

// An incomplete draft stays editable after blur. A change from undo, reset or
// another device supersedes it, including any delayed save of the old value.
export function useSettingDraft(
  value: string,
  validate: (raw: string) => string,
  change: (raw: string) => void,
) {
  const [draft, setDraft] = useState(value)
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  const issue = validate(draft)
  useEffect(() => {
    setDraft(value)
    return () => clearTimeout(timer.current)
  }, [value])
  return {
    issue,
    input: {
      value: draft,
      "aria-invalid": !!issue,
      onChange(event: { currentTarget: HTMLInputElement | HTMLTextAreaElement }) {
        const raw = event.currentTarget.value
        clearTimeout(timer.current)
        setDraft(raw)
        if (raw !== value && !validate(raw)) timer.current = setTimeout(() => change(raw), 400)
      },
      onBlur() {
        clearTimeout(timer.current)
        if (!issue && value !== draft) change(draft)
      },
      onKeyDown(event: KeyboardEvent<HTMLInputElement | HTMLTextAreaElement>) {
        if (event.nativeEvent.isComposing) return
        if (event.key === "Escape" && draft !== value) {
          event.stopPropagation()
          event.preventDefault()
          clearTimeout(timer.current)
          setDraft(value)
        }
        if (event.key === "Enter" && event.currentTarget.tagName === "INPUT") event.currentTarget.blur()
      },
    },
  }
}

function overlapping(a: string, b: string) {
  return a === b || a.startsWith(b + ">") || b.startsWith(a + ">")
}

// Deleting a default shortcut creates an unbind. A custom unbind has no
// default to restore, so it must still offer the usual delete action.
export function shortcutRow(binding: Binding, fallback: Binding | undefined, overridden: boolean) {
  const disabled = binding.action === "unbind"
  return {
    disabled,
    displayed: disabled && fallback ? fallback : binding,
    canDelete: !disabled || !fallback,
    canRestore: overridden && !!fallback,
  }
}

export function recordingConflict(trigger: string, original: string, bindings: Map<string, Binding>) {
  for (const [step, binding] of bindings) {
    if (step !== original && binding.action !== "unbind" && overlapping(step, trigger)) return binding
  }
}

type ShortcutIssue = { line: number; reserved?: boolean; conflict?: Binding }

export function shortcutListIssue(text: string, defaults: Map<string, Binding>): ShortcutIssue | undefined {
  const custom = new Map<string, number>()
  const bindings = new Map(defaults)
  for (const [index, raw] of text.split(/\r?\n/).entries()) {
    if (!raw.trim()) continue
    const line = index + 1
    const binding = parseBinding(raw)
    if (!binding) return { line }
    const { trigger } = binding
    if (trigger.split(">").some(reservedStep)) return { line, reserved: true }
    if (custom.has(trigger)) return { line, conflict: bindings.get(trigger) }
    custom.set(trigger, line)
    bindings.set(trigger, binding)
  }
  // Sort with a step delimiter so "f1>..." is adjacent to "f1" even
  // when "f10" is present. Apply all overrides before checking prefixes.
  const active = [...bindings.values()]
    .filter((binding) => binding.action !== "unbind")
    .map(({ trigger }) => trigger + ">")
    .sort()
  for (let i = 1; i < active.length; i++) {
    if (!active[i].startsWith(active[i - 1])) continue
    const a = active[i - 1].slice(0, -1)
    const b = active[i].slice(0, -1)
    const first = custom.get(a) ?? 0
    const second = custom.get(b) ?? 0
    return { line: Math.max(first, second), conflict: bindings.get(first > second ? b : a) }
  }
}
