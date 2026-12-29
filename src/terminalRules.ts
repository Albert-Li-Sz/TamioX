import type { IBuffer, IBufferLine, Terminal } from "@xterm/xterm"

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

export function cellMetrics(
  config: TerminalConfig,
  size: number,
  font: { width: number; ascent: number; descent: number; xHeight: number; capHeight: number },
  dpr: number,
) {
  const height = font.ascent + font.descent
  // One CSS pixel is the smallest useful cell for hit testing and resizing.
  const cellWidth = Math.max(1, font.width + adjustment(config["adjust-cell-width"], font.width))
  const cellHeight = Math.max(1, Math.round((height + adjustment(config["adjust-cell-height"], height)) * dpr) / dpr)
  const baselineShift = adjustment(config["adjust-font-baseline"], font.descent)
  const baseline = font.ascent + (cellHeight - height) / 2 - baselineShift
  // JetBrains Mono stores underline and strike sizes in 1000 units per em
  // in the post and OS/2 tables. WebViews expose only bounding boxes for
  // arbitrary installed faces, so use the measured glyphs for those.
  const bundled = !config["font-family"] || config["font-family"] === "JetBrains Mono"
  const thickness = Math.max(1 / dpr, bundled ? size * 0.05 : size / 14)
  const positions = {
    underline: baseline + (bundled ? size * 0.155 : font.descent / 3),
    strikethrough: baseline - (bundled ? size * 0.32 : (font.xHeight + thickness) / 2),
    overline: Math.max(0, baseline - font.capHeight - 2 * thickness),
  }
  return { cellWidth, cellHeight, baseline, baselineShift, thickness, positions }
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
  // Three 32-bit words per cell are the minimum storage xterm can use.
  // The live budget below also charges the variable parts of each line.
  const rowBytes = 12 * Math.max(2, cols)
  const budget = limit(bytes, 10_000_000, 0, 4_294_967_295)
  return Math.max(0, Math.floor(budget / rowBytes) - rows)
}

type XtermLine = {
  _data: Uint32Array
  _combined: Record<number, string>
  _extendedAttrs: Record<number, unknown>
}

// xterm 6 keeps combined glyphs and two additional attribute words outside
// its cell array. Count the stored payload, excluding JS engine bookkeeping.
export function lineBytes(line: IBufferLine) {
  const data = (line as unknown as { _line?: XtermLine })._line
  if (!data?._data) return line.length * 12
  let bytes = data._data.byteLength
  for (const glyph of Object.values(data._combined)) bytes += glyph.length * 2
  return bytes + Object.keys(data._extendedAttrs).length * 8
}

type TrimSource = { onTrim(listener: (amount: number) => void): { dispose(): void } }

export function terminalScrollback(term: Terminal) {
  let bytes = ""
  let history = 0
  let first = 0
  let extra = 0
  const extras = new Map<number, number>()
  let source: TrimSource | undefined
  let trim: { dispose(): void } | undefined

  function reset() {
    history = first = extra = 0
    extras.clear()
  }

  function measure() {
    const buffer = term.buffer.normal
    const current = (buffer as IBuffer & { _buffer?: { lines: TrimSource } })._buffer?.lines
    if (source !== current) {
      trim?.dispose()
      reset()
      source = current
      trim = current?.onTrim((amount) => {
        for (let i = first; i < Math.min(history, first + amount); i++) {
          extra -= extras.get(i) || 0
          extras.delete(i)
        }
        first += amount
      })
    }
    if (!current || history > first + buffer.baseY) reset()
    const budget = limit(bytes, 10_000_000, 0, 4_294_967_295)
    const fixed = term.cols * 12
    // History is immutable between trims and reflows. Only scan new lines
    // and the editable screen, retaining a sparse count for unusual cells.
    let screen = 0
    for (let line = Math.max(0, history - first); line < buffer.length; line++) {
      const row = buffer.getLine(line)
      if (!row) continue
      const size = lineBytes(row)
      if (line >= buffer.baseY) screen += size
      else if (size > fixed) {
        extras.set(first + line, size - fixed)
        extra += size - fixed
      }
    }
    history = first + buffer.baseY
    let used = screen + extra + fixed * buffer.baseY
    let remove = 0
    while (used > budget && remove < buffer.baseY) {
      used -= fixed + (extras.get(first + remove) || 0)
      remove++
    }
    const capacity = scrollbackLines(bytes, term.cols, term.rows)
    // Trim through xterm so markers and selections move with their lines.
    // Restore the ceiling before the next write, which may replace a large
    // compound line with several smaller lines in the same parser call.
    if (remove) term.options.scrollback = buffer.baseY - remove
    if (term.options.scrollback !== capacity) term.options.scrollback = capacity
  }

  const parsed = term.onWriteParsed(measure)
  return {
    resize(value: string) {
      bytes = value
      reset()
      measure()
    },
    dispose() {
      parsed.dispose()
      trim?.dispose()
    },
  }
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

// Pixel deltas alone do not identify the hardware. Prefer an explicit device
// hint, then wheel detents, and keep the result for the rest of the gesture.
type WheelSample = Pick<WheelEvent, "deltaMode" | "deltaX" | "deltaY" | "timeStamp"> & {
  wheelDeltaY?: number
  webkitMomentumPhase?: number
  hasPreciseScrollingDeltas?: boolean
}

export function wheelClassifier() {
  let last = -Infinity
  let precision = false
  return (event: WheelSample) => {
    const { deltaMode, deltaX, deltaY, timeStamp, wheelDeltaY } = event
    if (event.hasPreciseScrollingDeltas !== undefined) precision = event.hasPreciseScrollingDeltas
    else if (deltaMode !== 0) precision = false
    else if (event.webkitMomentumPhase) precision = true
    else if (timeStamp - last > 150 || timeStamp < last) {
      const detent = wheelDeltaY && wheelDeltaY % 120 === 0 && Math.abs(wheelDeltaY) !== 3 * Math.abs(deltaY)
      precision = !!deltaX || !Number.isInteger(deltaY) || !detent
    }
    last = timeStamp
    return precision
  }
}

export const fallbackFonts = '"JetBrains Mono", "SF Mono", Menlo, Consolas, "DejaVu Sans Mono", monospace'

function safeFontName(name: string) {
  return !!name && !/[\p{Cc}\u2028\u2029"\\;{}]/u.test(name)
}

// xterm places fontFamily in its own generated stylesheet. Only let local
// family names through, including names written in non-Latin alphabets.
function parseFamilies(value: string) {
  const names: string[] = []
  let quote = ""
  let start = 0
  let valid = true
  for (let i = 0; i <= value.length; i++) {
    const char = value[i]
    if (quote && char === quote) quote = ""
    else if (!quote && (char === '"' || char === "'") && !value.slice(start, i).trim()) quote = char
    else if (char === "\n" || (!quote && char === ",") || i === value.length) {
      const name = value.slice(start, i).trim().replace(/^(['"])(.*)\1$/, "$2").trim()
      if (!quote && safeFontName(name)) names.push('"' + name + '"')
      else valid = false
      start = i + 1
      quote = ""
    }
  }
  return { names, valid }
}

export function fontNames(value: string) {
  return value ? parseFamilies(value).names : []
}

export function validFontNames(value: string) {
  return !value.trim() || parseFamilies(value).valid
}

// A local face can be addressed by its full name or by PostScript name.
// Keep the actual CSS family as a fallback for fonts with unusual names.
export function localFaceSources(family: string, face: string) {
  const name = family.slice(1, -1)
  if (!safeFontName(name) || !safeFontName(face)) return ""
  const postScript = name.replace(/ /g, "") + "-" + face.replace(/ /g, "")
  return 'local("' + name + " " + face + '"),local("' + postScript + '")'
}

export function fontRanges(value: string) {
  const result: { family: string; range: string }[] = []
  for (const line of (value || "").split("\n")) {
    const [ranges, name] = line.split("=")
    const names = fontNames(name)
    if (names.length !== 1) continue
    const [family] = names
    const valid: string[] = []
    for (const item of ranges.split(",")) {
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
  for (const item of (value || "").split(/[,\n]/)) {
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
  const normalized = style.replace(/[ _-]/g, "")
  const disabled = normalized === "false"
  const bold = variant.includes("bold") && normalized === "default"
  const italic = /italic|oblique/.test(normalized) || (variant.includes("italic") && normalized === "default")
  let weight = bold ? 700 : 400
  if (/heavy|black/.test(normalized)) weight = 900
  else if (/extrabold|ultrabold/.test(normalized)) weight = 800
  else if (/semibold|demibold/.test(normalized)) weight = 600
  else if (/bold/.test(normalized)) weight = 700
  else if (/medium/.test(normalized)) weight = 500
  else if (/extralight|ultralight/.test(normalized)) weight = 200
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

// Let the variable font rasterizer thicken the bundled face. For a local
// face with unknown axes, keep the chosen face and scale its stroke in em.
export function thickenFace(config: TerminalConfig, family: string[], weight: number, axes: string) {
  if (config["font-thicken"] !== "true") return { weight, stroke: "0px" }
  const amount = limit(config["font-thicken-strength"], 255, 0, 255) / 255
  const bundled = !family.length || family[0] === '"JetBrains Mono"'
  if (bundled && weight <= 700 && !axes.includes('"wght"'))
    return { weight: weight + 10 + 90 * amount, stroke: "0px" }
  return { weight, stroke: (0.1 + 0.5 * amount) / 14 + "em" }
}

export function copyText(text: string, trim: boolean) {
  return trim ? text.replace(/[^\r\n]+/g, (line) => line.trimEnd()) : text.replace(/^[ \t]+(?=\r?$)/gm, "")
}

export function needsPasteConfirmation(text: string, bracketed: boolean, config: TerminalConfig) {
  if (config["clipboard-paste-protection"] === "false") return false
  // Escape characters can end bracketed paste early. The bracketed safety
  // preference only exempts ordinary line breaks and horizontal tabs.
  if (/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f\p{Bidi_Control}]/u.test(text)) return true
  return (
    /[\r\n\t\u2028\u2029]/.test(text) && !(bracketed && config["clipboard-paste-bracketed-safe"] !== "false")
  )
}

export function pastePreview(text: string) {
  const end = text.length > 4096 && /[\ud800-\udbff]/.test(text[4095]) ? 4095 : 4096
  const escaped = text
    .slice(0, end)
    .replace(/\r\n?/g, "\n")
    .replace(
      /[\x00-\x09\x0b-\x1f\x7f-\x9f\u2028\u2029\p{Bidi_Control}]/gu,
      (c) => "\\u" + c.charCodeAt(0).toString(16).padStart(4, "0"),
    )
  return text.length > 4096 ? escaped + "…" : escaped
}

const clipboardBytes = 1_048_576
const clipboardBase64 = Math.ceil(clipboardBytes / 3) * 4
const clipboardSelectors = 16
export const clipboardPayloadLimit = clipboardSelectors + 1 + clipboardBase64

export function decodeClipboardWrite(
  data: string | null,
  rejected?: (reason: "size" | "invalid") => void,
) {
  function reject(reason: "size" | "invalid") {
    rejected?.(reason)
    return undefined
  }
  if (data === null || data.length > clipboardPayloadLimit) return reject("size")
  const separator = data.indexOf(";")
  if (separator < 0 || separator > clipboardSelectors || !/^[cpsq0-7]*$/.test(data.slice(0, separator)))
    return reject("invalid")
  const encoded = data.slice(separator + 1)
  // OSC 52 queries use "?" in place of base64. Never read the clipboard or
  // echo a response, even when the user has allowed writes.
  if (encoded === "?") return
  if (encoded.length > clipboardBase64) return reject("size")
  try {
    const raw = atob(encoded)
    if (raw.length > clipboardBytes) return reject("size")
    if (!raw || raw.includes("\0")) return reject("invalid")
    const bytes = new Uint8Array(raw.length)
    for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i)
    return new TextDecoder("utf-8", { fatal: true }).decode(bytes) || reject("invalid")
  } catch {
    return reject("invalid")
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

export function linkModifier(event: Pick<MouseEvent, "ctrlKey" | "metaKey">, mac: boolean) {
  return mac ? event.metaKey : event.ctrlKey
}
