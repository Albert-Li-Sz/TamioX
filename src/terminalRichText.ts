import type { IBufferCell, ITheme, Terminal } from "@xterm/xterm"

const ansi = [
  "black",
  "red",
  "green",
  "yellow",
  "blue",
  "magenta",
  "cyan",
  "white",
  "brightBlack",
  "brightRed",
  "brightGreen",
  "brightYellow",
  "brightBlue",
  "brightMagenta",
  "brightCyan",
  "brightWhite",
] as const

function cssColor(value: string | undefined, fallback: string) {
  return value && /^#[\da-f]{6}$/i.test(value) ? value : fallback
}

function cellStyle(cell: IBufferCell, theme: ITheme, vt: boolean) {
  const sgr: number[] = []
  const styles: string[] = []
  const color = (foreground: boolean) => {
    const value = foreground ? cell.getFgColor() : cell.getBgColor()
    const base = foreground ? 38 : 48
    const fallback = foreground
      ? cssColor(theme.foreground, "#ffffff")
      : cssColor(theme.background, "#000000")
    if (foreground ? cell.isFgRGB() : cell.isBgRGB()) {
      sgr.push(base, 2, (value >> 16) & 255, (value >> 8) & 255, value & 255)
      return "#" + (value & 0xffffff).toString(16).padStart(6, "0")
    }
    if (foreground ? cell.isFgPalette() : cell.isBgPalette()) {
      sgr.push(base, 5, value)
      return cssColor(value < 16 ? theme[ansi[value]] : theme.extendedAnsi?.[value - 16], fallback)
    }
    return fallback
  }
  const fg = color(true)
  const bg = color(false)
  const decorations: string[] = []
  if (cell.isBold()) {
    sgr.push(1)
    styles.push("font-weight:bold")
  }
  if (cell.isDim()) {
    sgr.push(2)
    styles.push("opacity:0.5")
  }
  if (cell.isItalic()) {
    sgr.push(3)
    styles.push("font-style:italic")
  }
  if (cell.isUnderline()) {
    sgr.push(4)
    decorations.push("underline")
  }
  if (cell.isBlink()) sgr.push(5)
  if (cell.isInverse()) sgr.push(7)
  if (cell.isInvisible()) {
    sgr.push(8)
    styles.push("visibility:hidden")
  }
  if (cell.isStrikethrough()) {
    sgr.push(9)
    decorations.push("line-through")
  }
  if (cell.isOverline()) {
    sgr.push(53)
    decorations.push("overline")
  }
  if (vt) return "\x1b[" + [0, ...sgr].join(";") + "m"
  if (decorations.length) styles.push("text-decoration:" + decorations.join(" "))
  styles.push("color:" + (cell.isInverse() ? bg : fg), "background-color:" + (cell.isInverse() ? fg : bg))
  return styles.join(";")
}

// Only reproduce visible cells and a fixed set of presentation attributes.
// Never embed OSC links, image payloads or markup supplied by a remote host.
export function formattedSelection(term: Terminal, text: string, format: string) {
  if (!text || !["html", "mixed", "vt"].includes(format)) return { text }
  const range = term.getSelectionPosition()
  if (!range) return
  const { start, end } = range
  const vt = format === "vt"
  const buffer = term.buffer.active
  const theme = term.options.theme || {}
  // xterm 6 exposes only sorted endpoints through the public API. A column
  // selection uses the same pair of columns on every line.
  const core = (term as unknown as { _core?: { _selectionService?: { _activeSelectionMode?: number } } })
    ._core
  const column = core?._selectionService?._activeSelectionMode === 3
  const lines = text.split(/\r?\n/)
  const newline = vt && text.includes("\r\n") ? "\r\n" : "\n"
  let index = 0
  let offset = 0
  let previous = ""
  let result = vt ? "" : '<pre style="white-space:pre;font-family:monospace">'
  const close = vt ? "\x1b[0m" : "</span>"
  for (let y = start.y; y <= end.y; y++) {
    const row = buffer.getLine(y)
    if (!row) return
    if (y > start.y && (column || !row.isWrapped)) {
      if (offset !== lines[index]?.length) return
      index++
      offset = 0
      result += newline
    }
    const from = column ? Math.min(start.x, end.x) : y === start.y ? start.x : 0
    const to = column ? Math.max(start.x, end.x) : y === end.y ? end.x : term.cols
    const line = lines[index]
    if (line === undefined) return
    const length = row.translateToString(true, from, to).length
    const limit = Math.min(line.length, offset + length)
    for (let x = from; x < to && offset < limit; x++) {
      const cell = row.getCell(x)
      if (!cell || !cell.getWidth()) continue
      const chars = (cell.getChars() || " ").replace(/\u00a0/g, " ")
      if (!line.startsWith(chars, offset)) return
      offset += chars.length
      const style = cellStyle(cell, theme, vt)
      if (previous !== style) {
        if (previous && !vt) result += close
        result += vt ? style : '<span style="' + style + '">'
        previous = style
      }
      result += vt
        ? chars.replace(/[\x00-\x1f\x7f-\x9f]/g, "")
        : chars.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;")
    }
    if (offset !== limit) return
  }
  if (index !== lines.length - 1 || offset !== lines[index].length) return
  if (previous) result += close
  if (vt) return { text: result }
  return { text: format === "mixed" ? text : "", html: result + "</pre>" }
}
