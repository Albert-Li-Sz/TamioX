// Adapted from Tamio's pinned Ghostty Config data. See src/licenses/terminal.
import themes from "./terminalThemes.json" with { type: "json" }

export const terminalTitles = {
  text: "Text",
  colors: "Colors",
  cursor: "Cursor",
  window: "Window",
  input: "Mouse & Clipboard",
  keyboard: "Keyboard",
  advanced: "Advanced",
}
export type TerminalSection = keyof typeof terminalTitles
export type TerminalConfig = Record<string, string>
export interface TerminalSetting {
  key: string
  title: string
  help: string
  control:
    | "text"
    | "number"
    | "switch"
    | "choice"
    | "color"
    | "theme"
    | "palette"
    | "font"
    | "offset"
    | "axes"
    | "features"
    | "ranges"
    | "padding"
    | "scroll"
    | "keybind"
    | "memory"
    | "synthesis"
  initial: string
  choices?: Record<string, string>
  range?: [min: number, max: number, step: number]
}
interface Group {
  title: string
  fields: TerminalSetting[]
}

function field(
  key: string,
  title: string,
  help: string,
  control: TerminalSetting["control"],
  initial = "",
): TerminalSetting {
  return { key, title, help, control, initial }
}
function choice(
  key: string,
  title: string,
  help: string,
  initial: string,
  choices: Record<string, string>,
): TerminalSetting {
  return { ...field(key, title, help, "choice", initial), choices }
}
function slider(
  key: string,
  title: string,
  help: string,
  initial: string,
  min: number,
  max: number,
  step: number,
): TerminalSetting {
  return { ...field(key, title, help, "number", initial), range: [min, max, step] }
}
const styles = {
  default: "Automatic",
  normal: "Regular",
  light: "Light weight",
  medium: "Medium",
  semibold: "Semibold",
  bold: "Bold",
  heavy: "Heavy",
  italic: "Italic",
  false: "Disable style",
}
const variationHelp = "Variable font axes, for example wght=600, wdth=90."
const fallbackHelp = "Enter installed font names, separated by commas in order of preference."
const offsetHelp = "Adjust by pixels or a percentage. Negative values decrease the size."
const positionHelp = "Adjust by pixels or a percentage. Positive values move the line down."
export const terminalGroups: Record<TerminalSection, Group[]> = {
  text: [
    {
      title: "Font",
      fields: [
        field("font-family", "Font family", fallbackHelp, "font"),
        choice(
          "font-style",
          "Regular text style",
          "Choose a weight or style for regular text.",
          "default",
          styles,
        ),
        slider(
          "font-size",
          "Font size",
          "The starting size for each terminal. Zoom shortcuts affect one session.",
          "14",
          4,
          60,
          0.5,
        ),
        field("font-thicken", "Thicken strokes", "Draw text with a heavier stroke.", "switch", "false"),
        slider(
          "font-thicken-strength",
          "Thickening amount",
          "Controls stroke weight when thickening is on.",
          "255",
          0,
          255,
          1,
        ),
      ],
    },
    {
      title: "Bold and Italic",
      fields: [
        field("font-family-bold", "Bold font", fallbackHelp, "font"),
        choice("font-style-bold", "Bold style", "Choose the style for bold text.", "default", styles),
        field("font-family-italic", "Italic font", fallbackHelp, "font"),
        choice("font-style-italic", "Italic style", "Choose the style for italic text.", "default", styles),
        field("font-family-bold-italic", "Bold italic font", fallbackHelp, "font"),
        choice(
          "font-style-bold-italic",
          "Bold italic style",
          "Choose the style for bold italic text.",
          "default",
          styles,
        ),
        field(
          "font-synthetic-style",
          "Synthetic styles",
          "Allow the renderer to synthesize missing font styles.",
          "synthesis",
        ),
      ],
    },
    {
      title: "Features and Variations",
      fields: [
        field(
          "font-feature",
          "OpenType features",
          "Enable or disable features supported by the font, for example +zero, -liga.",
          "features",
        ),
        field("font-variation", "Variation axes", variationHelp, "axes"),
        field("font-variation-bold", "Bold variation axes", variationHelp, "axes"),
        field("font-variation-italic", "Italic variation axes", variationHelp, "axes"),
        field("font-variation-bold-italic", "Bold italic variation axes", variationHelp, "axes"),
      ],
    },
    {
      title: "Glyphs",
      fields: [
        field(
          "font-codepoint-map",
          "Font for character ranges",
          "Use a local font for specific Unicode characters. Enter one mapping per line.",
          "ranges",
        ),
        choice(
          "grapheme-width-method",
          "Grapheme width",
          "Use legacy widths if characters and the cursor fall out of alignment.",
          "unicode",
          { unicode: "Unicode", legacy: "Legacy" },
        ),
      ],
    },
    {
      title: "Cell Metrics",
      fields: [
        field("adjust-cell-width", "Cell width", offsetHelp, "offset"),
        field("adjust-cell-height", "Cell height", offsetHelp, "offset"),
        field(
          "adjust-font-baseline",
          "Font baseline",
          "Adjust by pixels or a percentage. Positive values move text up.",
          "offset",
        ),
        field("adjust-underline-position", "Underline position", positionHelp, "offset"),
        field("adjust-underline-thickness", "Underline thickness", offsetHelp, "offset"),
        field("adjust-strikethrough-position", "Strikethrough position", positionHelp, "offset"),
        field("adjust-strikethrough-thickness", "Strikethrough thickness", offsetHelp, "offset"),
        field("adjust-overline-position", "Overline position", positionHelp, "offset"),
        field("adjust-overline-thickness", "Overline thickness", offsetHelp, "offset"),
        field("adjust-box-thickness", "Box drawing thickness", offsetHelp, "offset"),
      ],
    },
  ],
  colors: [
    {
      title: "Theme",
      fields: [
        field(
          "theme",
          "Color theme",
          "Individual color and palette overrides take priority over the theme.",
          "theme",
        ),
      ],
    },
    {
      title: "Text and Background",
      fields: [
        field("foreground", "Foreground", "Default text color.", "color", "#ffffff"),
        field("background", "Background", "Terminal background color.", "color", "#282c34"),
        field(
          "bold-color",
          "Bold text color",
          "Choose a color or use the bright ANSI palette for bold text.",
          "color",
        ),
        slider(
          "minimum-contrast",
          "Minimum contrast",
          "Increase the ratio to make low-contrast text easier to read.",
          "1",
          1,
          21,
          0.1,
        ),
      ],
    },
    {
      title: "Selection",
      fields: [
        field("selection-foreground", "Selected text", "Text color inside a selection.", "color"),
        field(
          "selection-background",
          "Selection background",
          "Highlight color behind selected text.",
          "color",
        ),
      ],
    },
    {
      title: "Palette",
      fields: [
        field(
          "palette",
          "ANSI colors",
          "Select a swatch to edit its color or restore the theme value.",
          "palette",
        ),
      ],
    },
  ],
  cursor: [
    {
      title: "Shape",
      fields: [
        choice("cursor-style", "Cursor style", "Programs can change the shape during a session.", "block", {
          block: "Block",
          bar: "Bar",
          underline: "Underline",
          block_hollow: "Hollow block",
        }),
        choice("cursor-style-blink", "Blinking", "Programs can request a different blinking style.", "true", {
          true: "Blink",
          false: "Steady",
          "": "Program decides",
        }),
        field(
          "adjust-cursor-thickness",
          "Bar thickness",
          "Adjust the bar and hollow cursor by pixels or a percentage.",
          "offset",
        ),
        field("adjust-cursor-height", "Cursor height", offsetHelp, "offset"),
      ],
    },
    {
      title: "Color",
      fields: [
        field("cursor-color", "Cursor fill", "Color of the cursor itself.", "color"),
        field("cursor-text", "Text under the cursor", "Text color inside the block cursor.", "color"),
        slider("cursor-opacity", "Cursor opacity", "At zero the cursor is invisible.", "1", 0, 1, 0.05),
      ],
    },
  ],
  window: [
    {
      title: "Transparency",
      fields: [
        slider(
          "background-opacity",
          "Background opacity",
          "Lower values show the window behind the terminal.",
          "1",
          0,
          1,
          0.01,
        ),
        field(
          "background-opacity-cells",
          "Apply opacity to colored cells",
          "Also make cells with a background color translucent.",
          "switch",
          "false",
        ),
      ],
    },
    {
      title: "Padding",
      fields: [
        field(
          "window-padding-x",
          "Horizontal padding",
          "Space to the left and right of the text in pixels.",
          "padding",
          "12",
        ),
        field(
          "window-padding-y",
          "Vertical padding",
          "Space above and below the text in pixels.",
          "padding",
          "10",
        ),
        field(
          "window-padding-balance",
          "Balance padding",
          "Spread unused space evenly around the text.",
          "switch",
          "false",
        ),
        choice(
          "window-padding-color",
          "Padding color",
          "Choose how the terminal fills the space around its edges.",
          "background",
          {
            background: "Background color",
            extend: "Extend edge cells",
            "extend-always": "Always extend edge cells",
          },
        ),
      ],
    },
  ],
  input: [
    {
      title: "Copy and Paste",
      fields: [
        choice(
          "copy-on-select",
          "Copy on select",
          "Keep a selection for middle-click paste or also copy it to the system clipboard.",
          "true",
          { false: "Off", true: "Selection only", clipboard: "System clipboard" },
        ),
        field(
          "clipboard-trim-trailing-spaces",
          "Trim trailing spaces",
          "Remove spaces from the end of copied lines.",
          "switch",
          "true",
        ),
        field(
          "selection-clear-on-copy",
          "Clear selection on copy",
          "Clear the selection after an explicit copy.",
          "switch",
          "false",
        ),
        field(
          "selection-clear-on-typing",
          "Clear selection on typing",
          "Deselect terminal text when you type.",
          "switch",
          "true",
        ),
        field(
          "clipboard-paste-protection",
          "Confirm risky pastes",
          "Ask before pasting multiple lines or control characters that may run commands.",
          "switch",
          "true",
        ),
        field(
          "clipboard-paste-bracketed-safe",
          "Trust bracketed paste",
          "Allow multiline pastes when a program supports bracketed paste.",
          "switch",
          "true",
        ),
      ],
    },
    {
      title: "Mouse",
      fields: [
        field(
          "mouse-scroll-multiplier",
          "Scroll speed",
          "Set separate multipliers for a trackpad and a mouse wheel.",
          "scroll",
          "precision:1,discrete:3",
        ),
        choice(
          "mouse-shift-capture",
          "Shift with mouse clicks",
          "Choose whether mouse-aware programs receive Shift-clicks or the terminal selects text.",
          "false",
          {
            false: "Off unless requested",
            true: "On unless declined",
            always: "Always send Shift",
            never: "Never send Shift",
          },
        ),
        field(
          "cursor-click-to-move",
          "Alt-click moves the cursor",
          "Use Alt-click or Option-click to move the cursor at a prompt.",
          "switch",
          "true",
        ),
        field(
          "link-url",
          "Detect links",
          "Ctrl-click or Command-click web links to open them.",
          "switch",
          "true",
        ),
      ],
    },
  ],
  keyboard: [
    {
      title: "Shortcuts",
      fields: [
        field(
          "keybind",
          "Terminal shortcuts",
          "Use a key combination to trigger a terminal action.",
          "keybind",
        ),
      ],
    },
  ],
  advanced: [
    {
      title: "Memory",
      fields: [
        field(
          "scrollback-limit",
          "Scrollback",
          "Approximate memory for scrolled lines per session. Zero disables scrollback.",
          "memory",
          "10000000",
        ),
        field(
          "image-storage-limit",
          "Image storage",
          "Memory for SIXEL and iTerm images per session. Zero disables images.",
          "memory",
          "320000000",
        ),
      ],
    },
    {
      title: "Compatibility",
      fields: [
        field("title", "Fixed session title", "Override the title sent by the shell.", "text"),
        field(
          "enquiry-response",
          "Enquiry response",
          "Sent to programs that request identification with ENQ. Keep private information out of this field.",
          "text",
        ),
        field(
          "vt-kam-allowed",
          "Allow keyboard lock",
          "Allow programs to disable keyboard input using ANSI mode 2. Leave this off unless required.",
          "switch",
          "false",
        ),
      ],
    },
  ],
}
export const terminalDefaults: TerminalConfig = Object.fromEntries(
  Object.values(terminalGroups).flatMap((groups) =>
    groups.flatMap((group) => group.fields.map((f) => [f.key, f.initial])),
  ),
)

export interface TerminalTheme {
  background: string
  foreground: string
  cursorColor: string
  cursorText: string
  selectionBackground: string
  selectionForeground: string
  boldColor?: string
  palette: string[]
}

// The first six entries describe the surface. The next sixteen are its ANSI colors.
export const terminalThemes: Record<string, string[]> = themes
export const themeNames = Object.keys(terminalThemes)
const ansi = [
  "#1d1f21",
  "#cc6666",
  "#b5bd68",
  "#f0c674",
  "#81a2be",
  "#b294bb",
  "#8abeb7",
  "#c5c8c6",
  "#666666",
  "#d54e53",
  "#b9ca4a",
  "#e7c547",
  "#7aa6da",
  "#c397d8",
  "#70c0b1",
  "#eaeaea",
]
function hex(value: number) {
  return value.toString(16).padStart(2, "0")
}
const levels = [0, 95, 135, 175, 215, 255].map(hex)
const extended = [
  ...levels.flatMap((r) => levels.flatMap((g) => levels.map((b) => "#" + r + g + b))),
  ...Array.from({ length: 24 }, (_, i) => "#" + hex(i * 10 + 8).repeat(3)),
]
export function themePair(raw: string) {
  if (!/^(light|dark):/.test(raw)) return undefined
  const sides = raw.split(",").map((side) => side.trim())
  return {
    light:
      sides
        .find((side) => side.startsWith("light:"))
        ?.slice(6)
        .trim() || "",
    dark:
      sides
        .find((side) => side.startsWith("dark:"))
        ?.slice(5)
        .trim() || "",
  }
}
export function normalizeColor(raw: string | undefined) {
  if (!raw || !/^#?[a-f\d]{6}$/i.test(raw.trim())) return undefined
  return "#" + raw.trim().replace(/^#/, "").toLowerCase()
}

export function paletteOverrides(raw = "") {
  const result = new Map<number, string>()
  for (const item of raw.split(/[,\n]/)) {
    const [slot, value] = item.trim().split("=")
    const color = normalizeColor(value)
    if (color && /^\d{1,3}$/.test(slot) && Number(slot) < 256) result.set(Number(slot), color)
  }
  return result
}
export function setPalette(raw: string, index: number, value?: string) {
  if (!Number.isInteger(index) || index < 0 || index > 255) return raw
  const slots = paletteOverrides(raw)
  const color = normalizeColor(value)
  if (color) slots.set(index, color)
  else slots.delete(index)
  return [...slots]
    .sort(([a], [b]) => a - b)
    .map(([slot, entry]) => slot + "=" + entry)
    .join("\n")
}

function surfaceColors(config: TerminalConfig, dark: boolean, glass: boolean) {
  const pair = themePair(config.theme || "")
  const name = pair ? pair[dark ? "dark" : "light"] : config.theme
  const lightGlass = glass && !dark
  const data = Object.hasOwn(terminalThemes, name)
    ? terminalThemes[name]
    : lightGlass
      ? terminalThemes["Apple System Colors Light"]
      : undefined
  const background = normalizeColor(config.background) ?? data?.[0] ?? terminalDefaults.background
  const foreground = normalizeColor(config.foreground) ?? data?.[1] ?? terminalDefaults.foreground
  return { data, background, foreground }
}

// Read explicit overrides first. Theme changes must leave them untouched.
export function resolveTheme(config: TerminalConfig, dark: boolean, glass = false): TerminalTheme {
  const { data, background, foreground } = surfaceColors(config, dark, glass)
  function color(key: string, fallback: string) {
    const value = config[key]
    if (value === "cell-foreground") return foreground
    if (value === "cell-background") return background
    return normalizeColor(value) ?? fallback
  }
  const palette = [...(data?.slice(6) ?? ansi), ...extended]
  for (const [slot, value] of paletteOverrides(config.palette)) palette[slot] = value
  return {
    background,
    foreground,
    cursorColor: color("cursor-color", data?.[2] ?? foreground),
    cursorText: color("cursor-text", data?.[3] ?? background),
    selectionBackground: color("selection-background", data?.[4] ?? foreground),
    selectionForeground: color("selection-foreground", data?.[5] ?? background),
    boldColor: config["bold-color"] === "bright" ? "bright" : normalizeColor(config["bold-color"]),
    palette,
  }
}

// On glass, a dark theme over a light window (or the reverse) loses most of
// its contrast. Use a stronger default there and respect explicit opacity.
export function terminalOpacity(config: TerminalConfig, dark: boolean, glass = false) {
  const value = config["background-opacity"]
  if (value?.trim() && Number.isFinite(Number(value))) return Math.min(1, Math.max(0, Number(value)))
  if (!glass) return 1
  const { background } = surfaceColors(config, dark, glass)
  const rgb = Number.parseInt(background.slice(1), 16)
  const luma = ((rgb >> 16) * 299 + ((rgb >> 8) & 255) * 587 + (rgb & 255) * 114) / 1000
  return luma < 128 === dark ? 0.3 : 0.9
}
