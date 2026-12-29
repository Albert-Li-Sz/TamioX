// Keep preference parsing independent of a terminal instance. It is also used by the live preview.
export type TerminalConfig = Record<string, string>

export interface TerminalPreferences {
  terminal: TerminalConfig
  font: number
  glass?: boolean
  clipboardWrite?: boolean
}

export function limit(value: number | string | undefined, fallback: number, min: number, max: number) {
  const n = typeof value === "string" && !value.trim() ? NaN : Number(value)
  return Number.isFinite(n) ? Math.min(max, Math.max(min, n)) : fallback
}

export function adjustment(value: string | undefined, base: number) {
  const text = value?.trim() ?? ""
  return text.endsWith("%")
    ? (base * limit(text.slice(0, -1), 0, -100, 500)) / 100
    : limit(text, 0, -256, 256)
}

export function padding(value: string, fallback: number) {
  const [a, b] = (value || "").split(",")
  const first = Math.round(limit(a, fallback, 0, 512))
  return [first, Math.round(limit(b, first, 0, 512))]
}

export function fitPadding(start: number, end: number, available: number) {
  const budget = Math.max(0, Math.floor(available))
  if (start + end <= budget) return [start, end]
  const first = Math.round((budget * start) / (start + end))
  return [first, budget - first]
}

export function scrollbackLines(bytes: string, cols: number, rows: number) {
  // xterm stores three 32-bit words per cell. Reserve room for its line metadata
  // and count the visible screen toward the same memory budget as the history.
  const rowBytes = 12 * Math.max(2, cols) + 96
  const budget = limit(bytes, 10_000_000, 0, 4_294_967_295)
  return Math.max(0, Math.floor(budget / rowBytes) - rows)
}

export function scrollMultipliers(value: string) {
  let precision = 1,
    discrete = 3
  for (const entry of (value || "").split(",")) {
    const match = /^(?:(precision|discrete):\s*)?([+-]?(?:\d+\.?\d*|\.\d+))$/.exec(entry.trim())
    if (!match) continue
    const amount = limit(match[2], 1, 0.01, 10000)
    if (match[1] !== "discrete") precision = amount
    if (match[1] !== "precision") discrete = amount
  }
  return { precision, discrete }
}

export const fallbackFonts = '"SF Mono", Menlo, Consolas, "DejaVu Sans Mono", monospace'

// xterm places fontFamily in its own generated stylesheet. Only let local
// family names through, including names written in non-Latin alphabets.
export function fontNames(value: string) {
  return (value || "")
    .split(/[,\n]/)
    .map((part) => part.trim().replace(/^(['"])(.*)\1$/, "$2"))
    .filter((part) => /^[\p{L}\p{M}\p{N} ._'()+-]{1,120}$/u.test(part))
    .slice(0, 24)
    .map((name) => '"' + name + '"')
}

export function fontRanges(value: string) {
  const result: { family: string; range: string }[] = []
  for (const line of (value || "").split("\n").slice(0, 128)) {
    const [ranges, name] = line.split("=")
    const family = fontNames(name)[0]
    if (!family) continue
    const valid: string[] = []
    for (const item of ranges.split(",").slice(0, 128)) {
      const match = /^U\+([\da-f]{1,6})(?:-(?:U\+)?([\da-f]{1,6}))?$/i.exec(item.trim())
      if (!match) continue
      const start = parseInt(match[1], 16),
        end = parseInt(match[2] || match[1], 16)
      if (start <= end && end <= 0x10ffff) valid.push("U+" + match[1] + (match[2] ? "-" + match[2] : ""))
    }
    if (valid.length) result.push({ family, range: valid.join(", ") })
  }
  return result
}

export function openType(value: string, variation = false) {
  const settings: string[] = []
  for (const item of (value || "").split(/[,\n]/).slice(0, 128)) {
    if (variation) {
      const axis = /^([a-z\d]{4})\s*=\s*([+-]?(?:\d+\.?\d*|\.\d+))$/i.exec(item.trim())
      if (axis) settings.push('"' + axis[1] + '" ' + limit(axis[2], 0, -65536, 65536))
    } else {
      const feature = /^([+-]?)([a-z\d]{4})(?:(?:\s*=\s*|\s+)(on|off|\d+))?$/i.exec(item.trim())
      if (!feature) continue
      const enabled = feature[1] !== "-" && feature[3]?.toLowerCase() !== "off"
      settings.push('"' + feature[2] + '" ' + (enabled ? limit(feature[3], 1, 0, 65535) : 0))
    }
  }
  return settings.join(", ") || "normal"
}

export function fontStyle(config: TerminalConfig, variant: "" | "bold" | "italic" | "bold-italic") {
  const suffix = variant ? "-" + variant : ""
  const style = config["font-style" + suffix]?.trim().toLowerCase() || "default"
  const normalized = style.replace(/[ -]/g, "")
  const disabled = normalized === "false"
  const bold = variant.includes("bold") && normalized === "default"
  const italic = normalized.includes("italic") || (variant.includes("italic") && normalized === "default")
  let weight = bold ? 700 : 400
  if (/heavy|black/.test(normalized)) weight = 900
  else if (/extrabold/.test(normalized)) weight = 800
  else if (/semibold|demibold/.test(normalized)) weight = 600
  else if (/bold/.test(normalized)) weight = 700
  else if (/medium/.test(normalized)) weight = 500
  else if (/light/.test(normalized)) weight = 300
  else if (/thin/.test(normalized)) weight = 100
  let synthetic = true
  for (const part of (config["font-synthetic-style"] || "").split(",").map((s) => s.trim())) {
    if (part === "true" || (variant && part === variant)) synthetic = true
    if (part === "false" || (variant && part === "no-" + variant)) synthetic = false
  }
  return {
    family: disabled ? [] : fontNames(config["font-family" + suffix]),
    weight,
    style: italic ? "italic" : "normal",
    synthesis: synthetic && !disabled ? "weight style" : "none",
    axes: openType(config["font-variation" + suffix] || config["font-variation"], true),
  }
}

export function copyText(text: string, trim: boolean) {
  return trim ? text.replace(/[^\r\n]+/g, (line) => line.trimEnd()) : text.replace(/^[ \t]+(?=\r?$)/gm, "")
}

export function needsPasteConfirmation(text: string, bracketed: boolean, config: TerminalConfig) {
  if (config["clipboard-paste-protection"] === "false") return false
  // Escape characters can end bracketed paste early. The bracketed safety
  // preference only exempts ordinary line breaks and horizontal tabs.
  if (/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]/.test(text)) return true
  return (
    /[\r\n\t\u2028\u2029]/.test(text) && !(bracketed && config["clipboard-paste-bracketed-safe"] !== "false")
  )
}

export function pastePreview(text: string) {
  const escaped = text
    .slice(0, 4096)
    .replace(/\r\n?/g, "\n")
    .replace(
      /[\x00-\x09\x0b-\x1f\x7f-\x9f\u202a-\u202e\u2066-\u2069]/g,
      (c) => "\\u" + c.charCodeAt(0).toString(16).padStart(4, "0"),
    )
  return text.length > 4096 ? escaped + "…" : escaped
}

export function decodeClipboardWrite(data: string) {
  const separator = data.indexOf(";")
  if (separator < 0 || separator > 16 || !/^[cpsq0-7]*$/.test(data.slice(0, separator))) return
  const encoded = data.slice(separator + 1)
  // OSC 52 queries use "?" in place of base64. Never read the clipboard or
  // echo a response, even when the user has allowed writes.
  if (encoded === "?" || !encoded || encoded.length > 1_398_104) return
  try {
    const raw = atob(encoded)
    if (raw.length > 1_048_576 || raw.includes("\0")) return
    return new TextDecoder("utf-8", { fatal: true }).decode(Uint8Array.from(raw, (c) => c.charCodeAt(0)))
  } catch {
    return
  }
}

export function httpLink(text: string) {
  if (!/^https?:\/\//i.test(text) || /[\s\x00-\x1f\x7f-\x9f\u202a-\u202e\u2066-\u2069]/.test(text)) return
  try {
    const url = new URL(text)
    if (!url.username && !url.password) return url.href
  } catch {
    return
  }
}
