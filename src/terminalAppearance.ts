import type { IBufferCell, ITerminalOptions, Terminal } from "@xterm/xterm"
import { resolveTheme, terminalOpacity, type TerminalTheme } from "./terminalCatalog"
import { remeasureTerminal } from "./terminalProtocols"
import {
  adjustment,
  fallbackFonts,
  fitPadding,
  fontRanges,
  fontStyle,
  limit,
  openType,
  padding,
  scrollbackLines,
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
  if (context) context.font = size + "px " + family
  const m = context?.measureText("W")
  const width = m?.width || size * 0.6
  const height = (m && m.fontBoundingBoxAscent + m.fontBoundingBoxDescent) || size * 1.2
  const cellHeight = Math.max(height * 0.5, height + adjustment(config["adjust-cell-height"], height))
  // xterm's minimum lineHeight is 1. For tighter rows, measure a smaller
  // base font and draw the requested font size in its DOM renderer.
  const ratio = Math.min(1, cellHeight / height)
  const extra = adjustment(config["adjust-cell-width"], width)
  const dpr = root.ownerDocument.defaultView?.devicePixelRatio || 1
  return {
    fontSize: size * ratio,
    lineHeight: Math.max(1, cellHeight / height),
    letterSpacing: Math.round((Math.max(width * 0.4, width + extra) - width * ratio) * dpr),
    cellHeight,
  }
}

function settings(prefs: TerminalPreferences, root: HTMLElement, cols: number, rows: number) {
  const c = prefs.terminal
  const colors = resolveTheme(c, darkMode(root), prefs.glass)
  const regular = fontStyle(c, "")
  const fontFamily = [...regular.family, fallbackFonts].join(", ")
  const size = limit(prefs.font, limit(c["font-size"], 14, 4, 60), 4, 120)
  const { fontSize, lineHeight, letterSpacing, cellHeight } = metrics(root, fontFamily, size, c)
  const cursor = c["cursor-style"]
  const options: ITerminalOptions = {
    fontFamily,
    fontSize,
    lineHeight,
    letterSpacing,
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
  return { options, colors, size, cellHeight }
}

export function terminalOptions(prefs: TerminalPreferences, root: HTMLElement): ITerminalOptions {
  return {
    allowProposedApi: true,
    allowTransparency: true,
    logLevel: "off",
    altClickMovesCursor: prefs.terminal["cursor-click-to-move"] !== "false",
    ...settings(prefs, root, 80, 24).options,
  }
}

function cellColor(cell: IBufferCell | undefined, colors: TerminalTheme, foreground = false) {
  if (!cell) return ""
  const fg = foreground !== !!cell.isInverse()
  if (fg ? cell.isFgDefault() : cell.isBgDefault()) return fg ? colors.foreground : ""
  const color = fg ? cell.getFgColor() : cell.getBgColor()
  if (fg ? cell.isFgRGB() : cell.isBgRGB()) return "#" + color.toString(16).padStart(6, "0")
  return colors.palette[color] || ""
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
  let fontKey = ""
  let visualKey = ""
  let disposed = false
  const set = (property: string, value: string) => element.style.setProperty("--terminal-" + property, value)
  const px = (amount: number) => amount + "px"

  function refreshEdges() {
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
    const fg = cellColor(cell, colors, true) || colors.foreground
    const bg = cellColor(cell, colors) || colors.background
    function color(key: string, fallback: string) {
      if (config[key] === "cell-background") return bg
      if (config[key] === "cell-foreground") return fg
      return fallback
    }
    node.style.setProperty("--terminal-cursor", color("cursor-color", colors.cursorColor))
    node.style.setProperty("--terminal-cursor-text", color("cursor-text", colors.cursorText))
    node.style.setProperty("--terminal-foreground", fg)
  }

  // xterm combines runs into spans. Only inspect changed runs when an option
  // requires a per-glyph stroke or a translucent ANSI/true-color background.
  const decorate = new MutationObserver((changes) => {
    for (const change of changes) {
      for (const node of change.addedNodes) {
        if (!(node instanceof HTMLSpanElement)) continue
        if (cursorUsesCells && node.classList.contains("xterm-cursor")) cursorColors(node)
        if (
          alpha < 1 &&
          !node.classList.contains("xterm-decoration-top") &&
          !node.classList.contains("xterm-cursor")
        ) {
          const index = /\bxterm-bg-(\d+)/.exec(node.className)
          const bg =
            node.style.backgroundColor || (index && (colors.palette[Number(index[1])] || colors.foreground))
          if (bg)
            node.style.backgroundColor = "color-mix(in srgb, " + bg + " " + alpha * 100 + "%, transparent)"
        }
        if (box && /[\u2500-\u259f]/.test(node.textContent || "")) {
          const parts = (node.textContent || "").split(/([\u2500-\u259f]+)/)
          node.replaceChildren(
            ...parts.map((text, index) => {
              if (!(index % 2)) return text
              const glyph = root.ownerDocument.createElement("i")
              glyph.className = "terminal-box"
              glyph.textContent = text
              return glyph
            }),
          )
        }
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
  const resizeBuffer = term.onResize(({ cols, rows }) => {
    term.options.scrollback = scrollbackLines(config["scrollback-limit"], cols, rows)
    layout()
  })
  function update(prefs: TerminalPreferences) {
    const dark = darkMode(root)
    const visual = JSON.stringify([dark, prefs.font, prefs.glass, prefs.terminal])
    if (visual === visualKey) return
    visualKey = visual
    config = prefs.terminal
    const styled = settings(prefs, root, term.cols, term.rows)
    const { size, cellHeight, options } = styled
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
    box = adjustment(config["adjust-box-thickness"], 1)
    cursorUsesCells = [config["cursor-color"], config["cursor-text"]].some((value) =>
      value?.startsWith("cell-"),
    )
    decorate.disconnect()
    if (alpha < 1 || box || cursorUsesCells) decorate.observe(rows, { childList: true, subtree: true })
    set("box-stroke", px(Math.abs(box)) + (box < 0 ? " " + colors.background : " currentColor"))
    set("font-size", px(size))
    set("features", openType(config["font-feature"]))
    set(
      "stroke",
      config["font-thicken"] === "true"
        ? px(0.1 + limit(config["font-thicken-strength"], 255, 0, 255) / 510)
        : "0px",
    )
    set(
      "line-height",
      px(Math.max(0, cellHeight - 2 * adjustment(config["adjust-font-baseline"], cellHeight))),
    )
    const ranges = fontRanges(config["font-codepoint-map"])
    const rules = ranges
      .map(
        ({ family, range }) =>
          '@font-face{font-family:"' + fontGroup + '";src:local(' + family + ");unicode-range:" + range + "}",
      )
      .join("\n")
    if (rules !== fonts.textContent) fonts.textContent = rules
    for (const variant of ["", "bold", "italic", "bold-italic"] as const) {
      const font = fontStyle(config, variant)
      const key = variant || "regular"
      const family = [
        ranges.length ? '"' + fontGroup + '"' : "",
        ...font.family,
        variant ? options.fontFamily : fallbackFonts,
      ]
      set(key + "-family", family.filter(Boolean).join(", "))
      set(key + "-style", font.style)
      set(key + "-weight", String(font.weight))
      set(key + "-synthesis", font.synthesis)
      set(key + "-axes", font.axes)
    }
    for (const line of ["underline", "overline", "strikethrough"]) {
      const position = adjustment(config["adjust-" + line + "-position"], cellHeight)
      const thickness = Math.max(0, 1 + adjustment(config["adjust-" + line + "-thickness"], 1))
      set(line + "-position", px(position))
      set(line + "-thickness", px(thickness))
      element.classList.toggle("adjust-" + line, !!position || thickness !== 1)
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
    element.classList.toggle("terminal-hollow", hollow)
    element.classList.toggle(
      "terminal-custom-cursor",
      cursorUsesCells || hollow || !!cursorHeight || cursorOpacity < 1 || !!config["adjust-cursor-thickness"],
    )
    term.options = options
    const key = JSON.stringify([size, ...Object.entries(config).filter(([name]) => name.startsWith("font-"))])
    if (key !== fontKey) {
      fontKey = key
      remeasureTerminal(term)
      if (ranges.length) {
        void root.ownerDocument.fonts.ready.then(() => {
          if (disposed || key !== fontKey) return
          remeasureTerminal(term)
          term.refresh(0, term.rows - 1)
        })
      }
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
      fonts.remove()
    },
  }
}
