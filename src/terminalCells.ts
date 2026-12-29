import type { IBufferCell, IBufferLine } from "@xterm/xterm"
import type { TerminalConfig, TerminalTheme } from "./terminalCatalog"

export function cellColor(cell: IBufferCell | undefined, colors: TerminalTheme, foreground = false) {
  if (!cell) return ""
  const fg = foreground !== !!cell.isInverse()
  if (fg ? cell.isFgDefault() : cell.isBgDefault()) {
    if (!fg) return foreground ? colors.background : ""
    if (cell.isBold() && colors.boldColor && colors.boldColor !== "bright") return colors.boldColor
    return colors.foreground
  }
  let color = fg ? cell.getFgColor() : cell.getBgColor()
  if (fg ? cell.isFgRGB() : cell.isBgRGB()) return "#" + color.toString(16).padStart(6, "0")
  if (fg && colors.boldColor && cell.isBold() && color < 8) color += 8
  return colors.palette[color] || ""
}

export function cellPair(
  cell: IBufferCell | undefined,
  colors: TerminalTheme,
  config: TerminalConfig,
  cursor = false,
) {
  const fg = cellColor(cell, colors, true) || colors.foreground
  const bg = cellColor(cell, colors) || colors.background
  function color(key: string, fallback: string) {
    if (config[key] === "cell-background") return bg
    if (config[key] === "cell-foreground") return fg
    return fallback
  }
  return {
    text: cursor ? color("cursor-text", colors.cursorText) : color("selection-foreground", colors.selectionForeground),
    fill: cursor ? color("cursor-color", colors.cursorColor) : color("selection-background", colors.selectionBackground),
    fg,
  }
}

export function mappedFonts(ranges: { family: string; range: string }[]) {
  const rules = ranges.flatMap(({ family, range }) => range.split(", ").map((item) => {
    const [min, max = min] = item.slice(2).split("-")
    return { family, start: parseInt(min, 16), end: parseInt(max, 16) }
  }))
  // Resolve a family name through CSS itself. A family need not be the full
  // name or PostScript name accepted by @font-face's local() source.
  const cache = new Map<number, string>()
  return (code: number) => {
    const cached = cache.get(code)
    if (cached !== undefined) return cached
    let family = ""
    for (let i = rules.length - 1; i >= 0; i--) {
      if (code >= rules[i].start && code <= rules[i].end) {
        family = rules[i].family
        break
      }
    }
    if (cache.size >= 8192) cache.clear()
    cache.set(code, family)
    return family
  }
}

type Run = { value: string; columns: number; family: string; fill?: string; text?: string }

// xterm merges neighboring selected cells even if their original colors
// differ. Read their attributes, but always draw the renderer's text so
// invisible characters stay concealed.
export function splitCellRuns(
  line: IBufferLine,
  start: number,
  value: string,
  selected: boolean,
  colors: TerminalTheme,
  config: TerminalConfig,
  font?: (code: number) => string,
) {
  const runs: Run[] = []
  let offset = 0
  let column = start
  while (offset < value.length && column < line.length) {
    const cell = line.getCell(column)
    if (!cell) break
    const columns = cell.getWidth()
    column += columns || 1
    if (!columns) continue
    const length = cell.isInvisible() ? 1 : cell.getChars().length || 1
    const glyph = value.slice(offset, offset + length)
    offset += length
    if (!font && !selected) continue
    const family = font?.(glyph.codePointAt(0)!) || ""
    const pair = selected ? cellPair(cell, colors, config) : undefined
    const last = runs.at(-1)
    if (!family && last && !last.family && last.text === pair?.text && last.fill === pair?.fill) {
      last.value += glyph
      last.columns += columns
    } else {
      runs.push({ value: glyph, columns, family, text: pair?.text, fill: pair?.fill })
    }
  }
  return { runs: offset === value.length ? runs : [], column }
}
