import type { IBufferCell, Terminal } from "@xterm/xterm"

// Ordered Unicode combining marks from the Kitty graphics protocol's
// rowcolumn-diacritics.txt. Contiguous runs are written as hex ranges.
const ranges = `
305 30d-30e 310 312 33d-33f 346 34a-34c 350-352 357 35b 363-36f 483-487 592-595 597-599 59c-5a1
5a8-5a9 5ab-5ac 5af 5c4 610-617 657-65b 65d-65e 6d6-6dc 6df-6e2 6e4 6e7-6e8 6eb-6ec 730 732-733
735-736 73a 73d 73f-741 743 745 747 749-74a 7eb-7f1 7f3 816-819 81b-823 825-827 829-82d 951 953-954
f82-f83 f86-f87 135d-135f 17dd 193a 1a17 1a75-1a7c 1b6b 1b6d-1b73 1cd0-1cd2 1cda-1cdb 1ce0 1dc0-1dc1
1dc3-1dc9 1dcb-1dcc 1dd1-1de6 1dfe 20d0-20d1 20d4-20d7 20db-20dc 20e1 20e7 20e9 20f0 2cef-2cf1
2de0-2dff a66f a67c-a67d a6f0-a6f1 a8e0-a8f1 aab0 aab2-aab3 aab7-aab8 aabe-aabf aac1 fe20-fe26
10a0f 10a38 1d185-1d189 1d1aa-1d1ad 1d242-1d244`
const marks = new Map<string, number>()
for (const range of ranges.trim().split(/\s+/)) {
  const [start, end = start] = range.split("-").map((hex) => parseInt(hex, 16))
  for (let n = start; n <= end; n++) marks.set(String.fromCodePoint(n), marks.size)
}

const placeholder = "\u{10eeee}"
export interface CellRun {
  x: number
  y: number
  length: number
  row: number
  column: number
  image: number
  placement: number
}

export function imageCells(term: Terminal) {
  const runs: CellRun[] = []
  const buffer = term.buffer.active
  const cell = buffer.getNullCell() as IBufferCell & { extended?: { underlineColor: number } }
  for (let y = 0; y < term.rows; y++) {
    const line = buffer.getLine(buffer.viewportY + y)
    if (!line || !line.translateToString(true).includes(placeholder)) continue
    let last: CellRun | undefined
    for (let x = 0; x < term.cols; x++) {
      const glyph = line.getCell(x, cell)?.getChars()
      if (!glyph?.startsWith(placeholder) || cell.isFgDefault()) continue
      const mark = [...glyph.slice(2, 8)].map((ch) => marks.get(ch))
      const id = cell.getFgColor()
      const placement = (cell.extended?.underlineColor ?? 0) & 0xffffff
      const prior: CellRun | undefined =
        last && last.x + last.length === x && last.placement === placement && (last.image & 0xffffff) === id
          ? last
          : undefined
      const row: number = mark[0] ?? prior?.row ?? 0
      const next: number = prior?.row === row ? prior.column + prior.length : 0
      const column: number = mark[1] ?? next
      const high: number = mark[2] ?? (prior && column === next && next ? prior.image >>> 24 : 0)
      const image: number = id + high * 0x1000000
      if (prior?.image === image && column === next && prior.row === row) {
        prior.length++
      } else {
        last = { x, y, row, column, image, placement, length: 1 }
        runs.push(last)
      }
    }
  }
  return runs
}

// Suppress the font's missing-glyph box in the DOM renderer only. The
// xterm buffer retains the original text and attributes for subsequent
// renders, copy operations and scrolling.
export function hideImageGlyphs(host: Element, runs: CellRun[]) {
  const rows = host.querySelector(".xterm-rows")?.children
  for (const y of new Set(runs.map((run) => run.y))) {
    const row = rows?.[y]
    if (!row?.textContent?.includes(placeholder)) continue
    const nodes = row.ownerDocument.createTreeWalker(row, NodeFilter.SHOW_TEXT)
    for (let node = nodes.nextNode(); node; node = nodes.nextNode()) {
      const value = node.nodeValue
      if (value?.includes(placeholder)) node.nodeValue = value.replace(/\u{10eeee}\p{M}*/gu, " ")
    }
  }
}
