import type { ITerminalOptions, Terminal } from "@xterm/xterm"
import { resolveTheme, terminalOpacity, type TerminalTheme } from "./terminalCatalog"
import { cellColor, cellPair, mappedFonts, splitCellRuns } from "./terminalCells"
import { columnSelection, hollowCursor, terminalGrid } from "./terminalProtocols"
import {
  adjustment,
  cellMetrics,
  fallbackFonts,
  fitPadding,
  fontRanges,
  fontStyle,
  limit,
  localFaceSources,
  openType,
  padding,
  scrollbackLines,
  terminalScrollback,
  thickenFace,
  type TerminalConfig,
  type TerminalPreferences,
} from "./terminalRules"
import "./terminalRuntime.css"

const ansiNames = [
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
]

function darkMode(root: HTMLElement) {
  const theme = root.ownerDocument.documentElement.dataset.theme
  return theme === "dark" || (theme !== "light" && matchMedia("(prefers-color-scheme: dark)").matches)
}

function metrics(root: HTMLElement, family: string, size: number, config: TerminalConfig) {
  const context = root.ownerDocument.createElement("canvas").getContext("2d")
  const regular = fontStyle(config, "")
  if (context) context.font = regular.style + " " + regular.weight + " " + size + "px " + family
  const m = context?.measureText("0123456789")
  const dpr = root.ownerDocument.defaultView?.devicePixelRatio || 1
  return cellMetrics(config, size, {
    width: m?.width ? m.width / 10 : size * 0.6,
    ascent: m?.fontBoundingBoxAscent || size * 0.95,
    descent: m?.fontBoundingBoxDescent || size * 0.25,
    xHeight: context?.measureText("x").actualBoundingBoxAscent || size * 0.5,
    capHeight: context?.measureText("H").actualBoundingBoxAscent || size * 0.7,
  }, dpr)
}

function settings(prefs: TerminalPreferences, root: HTMLElement, cols: number, rows: number) {
  const c = prefs.terminal
  const colors = resolveTheme(c, darkMode(root), prefs.glass)
  const regular = fontStyle(c, "")
  const fontFamily = [...regular.family, fallbackFonts].join(", ")
  const size = limit(prefs.font, limit(c["font-size"], 14, 4, 144), 4, 144)
  const cursor = c["cursor-style"]
  const options: ITerminalOptions = {
    fontFamily,
    fontSize: size,
    fontWeight: regular.weight,
    fontWeightBold: fontStyle(c, "bold").weight,
    minimumContrastRatio: limit(c["minimum-contrast"], 1, 1, 21),
    drawBoldTextInBrightColors: !!colors.boldColor,
    cursorBlink: c["cursor-style-blink"] === undefined || c["cursor-style-blink"] === "true",
    cursorStyle: cursor === "bar" || cursor === "underline" ? cursor : "block",
    cursorWidth: Math.max(1, Math.round(1 + adjustment(c["adjust-cursor-thickness"], 1))),
    scrollback: scrollbackLines(c["scrollback-limit"], cols, rows),
    theme: {
      background: colors.background,
      foreground: colors.foreground,
      cursor: colors.cursorColor,
      cursorAccent: colors.cursorText,
      selectionBackground: colors.selectionBackground,
      selectionForeground: colors.selectionForeground,
      ...Object.fromEntries(ansiNames.map((name, index) => [name, colors.palette[index]])),
      extendedAnsi: colors.palette.slice(16),
    },
  }
  return { options, colors, size }
}

export function terminalOptions(prefs: TerminalPreferences, root: HTMLElement): ITerminalOptions {
  return {
    allowProposedApi: true,
    allowTransparency: true,
    logLevel: "off",
    altClickMovesCursor: false,
    ...settings(prefs, root, 80, 24).options,
  }
}

// Paint only the margins. Reading edge cells avoids traversing terminal text
// or duplicating the contents of a large scrollback buffer.
function paintEdges(
  term: Terminal,
  colors: TerminalTheme,
  mode: string,
  pads: number[],
  alpha: number,
  width: number,
) {
  const buffer = term.buffer.active
  const [top, right, bottom, left] = pads
  function strip(horizontal: boolean, end: boolean) {
    const length = horizontal ? term.cols : term.rows
    const edge = end ? (horizontal ? term.rows : term.cols) - 1 : 0
    const shades: string[] = []
    for (let i = 0; i < length; i++) {
      const row = buffer.getLine(buffer.viewportY + (horizontal ? edge : i))
      shades.push(cellColor(row?.getCell(horizontal ? i : edge), colors))
    }
    if (!shades.some(Boolean)) return "none"
    const stops: string[] = []
    // Let the first and last cells cover the corners as well.
    const position = (n: number) =>
      horizontal && n > 0 && n < length ? left + (n * width) / length + "px" : (n * 100) / length + "%"
    for (let i = 0; i < length;) {
      let j = i + 1
      while (j < length && shades[j] === shades[i]) j++
      // The less aggressive mode keeps isolated highlighted cells inside the grid.
      const color =
        shades[i] && (mode === "extend-always" || j - i > 1)
          ? shades[i] +
            Math.round(255 * alpha)
              .toString(16)
              .padStart(2, "0")
          : "transparent"
      stops.push(color + " " + position(i) + " " + position(j))
      i = j
    }
    return "linear-gradient(to " + (horizontal ? "right" : "bottom") + ", " + stops.join(",") + ")"
  }
  return [
    top ? strip(true, false) : "none",
    right ? strip(false, true) : "none",
    bottom ? strip(true, true) : "none",
    left ? strip(false, false) : "none",
  ].join(",")
}

let nextFontGroup = 0

export function terminalAppearance(term: Terminal, root: HTMLElement, fit: () => void) {
  const element = term.element!
  const screen = element.querySelector<HTMLElement>(".xterm-screen")!
  const rows = element.querySelector<HTMLElement>(".xterm-rows")!
  const fonts = root.ownerDocument.createElement("style")
  const fontGroup = "TamioRange" + ++nextFontGroup
  const grid = terminalGrid(term)
  const history = terminalScrollback(term)
  element.appendChild(fonts)
  element.classList.add("tamio-terminal")
  let config: TerminalConfig = {}
  let colors: TerminalTheme
  let requested = [0, 0, 0, 0]
  let pad = [0, 0, 0, 0]
  let edges = pad
  let painted = false
  let alpha = 1
  let box = 0
  let cursorUsesCells = false
  let selectionUsesCells = false
  let mappedFont: ReturnType<typeof mappedFonts> | undefined
  let baselineShift = 0
  let fontKey = ""
  let visualKey = ""
  let disposed = false
  const set = (property: string, value: string) => element.style.setProperty("--terminal-" + property, value)
  const px = (amount: number) => amount + "px"

  function refreshEdges() {
    element.classList.toggle("terminal-hollow", hollowCursor(term, config))
    const mode = config["window-padding-color"]
    if (mode === "extend" || mode === "extend-always") {
      element.style.backgroundImage = paintEdges(term, colors, mode, edges, alpha, screen.offsetWidth)
      painted = true
    } else if (painted) {
      element.style.removeProperty("background-image")
      painted = false
    }
  }

  function resizePadding() {
    // Preserve xterm's minimum grid of two columns by one row even when
    // the terminal is resized below the user's preferred padding.
    const width = screen.offsetWidth / term.cols
    const height = screen.offsetHeight / term.rows
    const [top, bottom] = fitPadding(requested[0], requested[2], root.clientHeight - height)
    const [left, right] = fitPadding(
      requested[3],
      requested[1],
      root.clientWidth - 2 * width - (term.options.scrollback ? 14 : 0),
    )
    pad = [top, right, bottom, left]
    element.style.padding = pad.map(px).join(" ")
  }

  function layout() {
    if (!root.clientWidth || !root.clientHeight) return
    const [top, right, bottom, left] = pad
    const spareX = Math.max(
      0,
      root.clientWidth - left - right - screen.offsetWidth - (term.options.scrollback ? 14 : 0),
    )
    const spareY = Math.max(0, root.clientHeight - top - bottom - screen.offsetHeight)
    const balance = config["window-padding-balance"] === "true"
    const x = balance ? Math.floor(spareX / 2) : 0
    const y = balance ? Math.floor(spareY / 2) : 0
    screen.style.left = px(x)
    screen.style.top = px(y)
    edges = [top + y, root.clientWidth - screen.offsetWidth - left - x, bottom + spareY - y, left + x]
    element.style.backgroundSize = [
      "100% " + px(edges[0]),
      px(edges[1]) + " " + px(screen.offsetHeight),
      "100% " + px(edges[2]),
      px(edges[3]) + " " + px(screen.offsetHeight),
    ].join(",")
    element.style.backgroundPosition = [
      "left top",
      "right top " + px(edges[0]),
      "left bottom",
      "left top " + px(edges[0]),
    ].join(",")
    refreshEdges()
  }

  function cursorColors(node: HTMLElement) {
    const buffer = term.buffer.active
    const cell = buffer
      .getLine(buffer.baseY + buffer.cursorY)
      ?.getCell(Math.min(buffer.cursorX, term.cols - 1))
    const { fg, fill, text } = cellPair(cell, colors, config, true)
    node.style.setProperty("--terminal-cursor", fill)
    node.style.setProperty("--terminal-cursor-text", text)
    node.style.setProperty("--terminal-foreground", fg)
  }

  function drawGlyphs(node: HTMLElement, value: string) {
    if (box && /[\u2500-\u257f]/.test(value)) {
      const parts = value.split(/([\u2500-\u257f]+)/)
      node.replaceChildren(...parts.map((text, index) => {
        if (!(index % 2)) return text
        const glyph = root.ownerDocument.createElement("i")
        glyph.className = "terminal-box"
        glyph.textContent = text
        return glyph
      }))
    } else if (node.textContent !== value) node.textContent = value
    if (baselineShift) {
      const shifted = root.ownerDocument.createElement("i")
      shifted.className = "terminal-baseline"
      shifted.append(...node.childNodes)
      node.append(shifted)
    }
  }

  // Only inspect changed rows. Decorations read the same buffer coordinates
  // as xterm, including off-screen history scrolled into the viewport.
  const decorate = new MutationObserver((changes) => {
    const buffer = term.buffer.active
    const selection = selectionUsesCells && term.getSelectionPosition()
    const rectangular = selection && columnSelection(term)
    const rowList = selection || mappedFont ? Array.from(rows.children) : []
    for (const change of changes) {
      const row = change.target as HTMLElement
      if (row.parentElement !== rows) continue
      const y = rowList.indexOf(row) + buffer.viewportY
      const selectedRow = selection && y >= selection.start.y && y <= selection.end.y
      const start = !selection ? 0 : rectangular ? Math.min(selection.start.x, selection.end.x)
        : y === selection.start.y ? selection.start.x : 0
      const end = !selection ? 0 : rectangular ? Math.max(selection.start.x, selection.end.x)
        : y === selection.end.y ? selection.end.x : term.cols
      const line = mappedFont || selectedRow ? buffer.getLine(y) : undefined
      let column = 0
      for (const node of change.addedNodes) {
        if (!(node instanceof HTMLSpanElement) || node.parentElement !== row) continue
        const cursor = node.classList.contains("xterm-cursor")
        const top = node.classList.contains("xterm-decoration-top")
        if (cursorUsesCells && cursor) cursorColors(node)
        if (alpha < 1 || box < 0) {
          const index = /\bxterm-bg-(\d+)/.exec(node.className)
          const bg =
            node.style.backgroundColor || (index && (colors.palette[Number(index[1])] || colors.foreground))
          if (bg && alpha < 1 && !top && !cursor)
            node.style.backgroundColor = "color-mix(in srgb, " + bg + " " + alpha * 100 + "%, transparent)"
          if (bg && box < 0) node.style.setProperty("--terminal-cell-bg", bg)
        }
        if (!line && !box && !baselineShift) continue
        const value = node.textContent || ""
        if (line) {
          const selected = !!selectedRow && top && !cursor && column >= start && column < end
          const result = splitCellRuns(line, column, value, selected, colors, config, mappedFont)
          column = result.column
          if (result.runs.length && (selected || result.runs.some((run) => run.family))) {
            node.replaceChildren(...result.runs.map((run) => {
              const glyph = root.ownerDocument.createElement("i")
              glyph.className = "terminal-cell"
              if (run.fill && run.text) {
                glyph.style.color = run.text
                glyph.style.backgroundColor = run.fill
                glyph.style.setProperty("--terminal-cell-bg", run.fill)
              }
              if (run.family) {
                glyph.style.fontFamily = run.family + ", var(--terminal-regular-family)"
                glyph.style.width = "calc(var(--terminal-cell-width) * " + run.columns + ")"
                glyph.style.letterSpacing = "normal"
              }
              drawGlyphs(glyph, run.value)
              return glyph
            }))
            continue
          }
        }
        drawGlyphs(node, value)
      }
    }
  })
  const resize = new ResizeObserver(() => {
    if (!root.clientWidth || !root.clientHeight) return
    resizePadding()
    fit()
    layout()
  })
  resize.observe(root)
  const refresh = term.onRender(refreshEdges)
  const resizeBuffer = term.onResize(() => {
    history.resize(config["scrollback-limit"])
    layout()
  })
  function update(prefs: TerminalPreferences) {
    const dark = darkMode(root)
    const visual = JSON.stringify([dark, devicePixelRatio, prefs.font, prefs.glass, prefs.terminal])
    if (visual === visualKey) return
    visualKey = visual
    config = prefs.terminal
    const styled = settings(prefs, root, term.cols, term.rows)
    const { size, options } = styled
    colors = styled.colors
    const [left, right] = padding(config["window-padding-x"], 12)
    const [top, bottom] = padding(config["window-padding-y"], 10)
    requested = [top, right, bottom, left]
    const opacity = terminalOpacity(config, dark, prefs.glass)
    element.style.backgroundColor =
      colors.background +
      Math.round(opacity * 255)
        .toString(16)
        .padStart(2, "0")
    alpha = config["background-opacity-cells"] === "true" ? opacity : 1
    cursorUsesCells = [config["cursor-color"], config["cursor-text"]].some((value) =>
      value?.startsWith("cell-"),
    )
    selectionUsesCells = [config["selection-foreground"], config["selection-background"]].some(
      (value) => value?.startsWith("cell-"),
    )
    set("font-size", px(size))
    set("features", openType(config["font-feature"]))
    const ranges = fontRanges(config["font-codepoint-map"])
    mappedFont = ranges.length ? mappedFonts(ranges) : undefined
    const rules = ranges
      .map(
        ({ family, range }) =>
          '@font-face{font-family:"' + fontGroup + '";src:local(' + family + ")," +
            localFaceSources(family, "Regular") + ";unicode-range:" + range + "}",
      )
    const regular = fontStyle(config, "")
    for (const variant of ["", "bold", "italic", "bold-italic"] as const) {
      const font = fontStyle(config, variant)
      const key = variant || "regular"
      const face = config["font-style" + (variant ? "-" + variant : "")]?.trim()
      const family = ranges.length ? ['"' + fontGroup + '"'] : []
      const names = [...font.family, ...(variant ? regular.family : [])]
      const faceStyle = thickenFace(config, names, font.weight, font.axes)
      // Avoid multiplying an unusually long style name by a long fallback list.
      const named = face && !/^(?:default|false|normal)$/i.test(face) && face.length * names.length < 1_000_000
      for (const [index, name] of names.entries()) {
        const sources = named ? localFaceSources(name, face) : ""
        if (sources) {
          const alias = '"' + fontGroup + key + index + '"'
          rules.push("@font-face{font-family:" + alias + ";src:" + sources +
            ";font-weight:" + font.weight + ";font-style:" + font.style + "}")
          family.push(alias)
        }
        family.push(name)
      }
      family.push(fallbackFonts)
      set(key + "-family", family.join(", "))
      if (!variant) options.fontFamily = family.join(", ")
      set(key + "-style", font.style)
      set(key + "-weight", String(faceStyle.weight))
      set(key + "-stroke", faceStyle.stroke)
      set(key + "-synthesis", font.synthesis)
      set(key + "-axes", font.axes)
    }
    const declarations = rules.join("\n")
    if (declarations !== fonts.textContent) fonts.textContent = declarations
    const dimensions = metrics(root, options.fontFamily!, size, config)
    const { cellWidth, cellHeight, baseline, positions } = dimensions
    baselineShift = dimensions.baselineShift
    box = adjustment(config["adjust-box-thickness"], dimensions.thickness)
    decorate.disconnect()
    if (alpha < 1 || box || cursorUsesCells || selectionUsesCells || mappedFont || baselineShift)
      decorate.observe(rows, { childList: true, subtree: true })
    set("box-stroke", px(Math.abs(box)))
    set("cell-bg", colors.background)
    set("cell-width", px(cellWidth))
    set("baseline", px(-baselineShift))
    set("line-height", px(cellHeight))
    element.classList.toggle("terminal-thin-box", box < 0)
    for (const line of ["underline", "overline", "strikethrough"] as const) {
      const base = dimensions.thickness
      const position = adjustment(config["adjust-" + line + "-position"], positions[line])
      const thickness = Math.max(0, base + adjustment(config["adjust-" + line + "-thickness"], base))
      set(line + "-position", px(positions[line] + position - (line === "underline" ? baseline + baselineShift : 0)))
      set(line + "-thickness", px(thickness))
      element.classList.toggle("adjust-" + line, !!position || thickness !== base || !!baselineShift)
    }
    element.classList.toggle("terminal-bold-color", !!colors.boldColor && colors.boldColor !== "bright")
    set("bold-color", colors.boldColor || colors.foreground)
    set("cursor", colors.cursorColor)
    set("cursor-text", colors.cursorText)
    set("foreground", colors.foreground)
    const cursorHeight = adjustment(config["adjust-cursor-height"], cellHeight)
    const cursorOpacity = limit(config["cursor-opacity"], 1, 0, 1)
    const hollow = config["cursor-style"] === "block_hollow"
    set("cursor-height", px(Math.max(1, cellHeight + cursorHeight)))
    set("cursor-width", px(Math.max(0.5, 1 + adjustment(config["adjust-cursor-thickness"], 1))))
    set("cursor-opacity", String(cursorOpacity))
    element.classList.toggle("terminal-hollow", hollowCursor(term, config))
    element.classList.toggle(
      "terminal-custom-cursor",
      cursorUsesCells || hollow || !!cursorHeight || cursorOpacity < 1 || !!config["adjust-cursor-thickness"],
    )
    if (config["cursor-style-blink"] === "" && fontKey) delete options.cursorBlink
    delete options.scrollback
    term.options = options
    history.resize(config["scrollback-limit"])
    grid.set(cellWidth, cellHeight)
    const key = JSON.stringify([size, ...Object.entries(config).filter(([name]) => name.startsWith("font-"))])
    if (key !== fontKey) {
      fontKey = key
      // The bundled variable font may arrive after the initial fit. Refit
      // once it is ready instead of retaining the system fallback's metrics.
      const fontSet = root.ownerDocument.fonts
      void fontSet.ready.then(() => {
        if (disposed || key !== fontKey || visualKey !== visual) return
        visualKey = ""
        update(prefs)
      })
    }
    if (root.clientWidth && root.clientHeight) {
      resizePadding()
      fit()
    }
    layout()
    term.refresh(0, term.rows - 1)
  }
  return {
    update,
    dispose() {
      disposed = true
      resize.disconnect()
      decorate.disconnect()
      refresh.dispose()
      resizeBuffer.dispose()
      grid.dispose()
      history.dispose()
      fonts.remove()
    },
  }
}
