import { useEffect, useId, useRef, useState } from "react"
import { CodeXml, Redo2, RotateCcw, Undo2, X } from "lucide-react"
import { Terminal } from "@xterm/xterm"
import { FitAddon } from "@xterm/addon-fit"
import "@xterm/xterm/css/xterm.css"
import { language, t } from "./api"
import { getPreferences, setPreference, usePreferences } from "./preferences"
import {
  resolveTheme,
  terminalGroups,
  terminalOpacity,
  terminalTitles,
  type TerminalConfig,
  type TerminalSection,
  type TerminalSetting,
  type TerminalTheme,
} from "./terminalCatalog"
import { shortcutActions } from "./terminalKeyboard"
import { padding, scrollMultipliers } from "./terminalRules"
import { maxTerminalBytes, settingIssue, useSettingDraft, validSettingNumber } from "./terminalSettingsModel"
import { attachTerminalRuntime, terminalOptions } from "./terminalRuntime"
import { ColorControl, PaletteControl, ThemeControl } from "./TerminalColorControls"
import { TerminalShortcuts } from "./TerminalShortcuts"
import "./terminalSettings.css"

export type { TerminalSection } from "./terminalCatalog"

const clipboard: TerminalSetting = {
  key: "clipboardWrite",
  title: "Let programs copy to the clipboard",
  help: "Allow terminal programs to write text with OSC 52. When off, you can allow each request once. Programs cannot read the clipboard.",
  control: "switch",
  initial: "false",
}

function visibleGroups(section: TerminalSection, query: string) {
  const groups = [...terminalGroups[section]]
  if (section === "input") groups.splice(1, 0, { title: "Programs", fields: [clipboard] })
  if (!query) return groups
  const words = query.trim().toLowerCase().split(/\s+/)
  return groups
    .map((group) => ({
      ...group,
      fields: group.fields.filter((field) => {
        const labels = [
          terminalTitles[section],
          group.title,
          field.title,
          field.help,
          ...Object.values(field.choices || {}),
        ]
        if (field === clipboard) labels.push("osc52 tmux neovim remote server block")
        if (field.control === "keybind")
          labels.push(
            "performable",
            "unconsumed",
            "Only when the action can run",
            "Also send the keys to the program",
            "Edit shortcuts as text",
            ...Object.keys(shortcutActions),
            ...Object.values(shortcutActions).flatMap((action) => [
              action.title,
              ...Object.values(action.options || {}),
            ]),
          )
        const text = [field.key, ...labels, ...labels.map(t)].join(" ").toLowerCase()
        return words.every((word) => text.includes(word))
      }),
    }))
    .filter((group) => group.fields.length)
}

export function terminalMatches(section: TerminalSection, query: string) {
  return visibleGroups(section, query).length > 0
}

// Keep undo across category changes, but never apply a stale undo after sync.
const past: TerminalConfig[] = []
const future: TerminalConfig[] = []
let lastSaved: TerminalConfig | undefined
function currentHistory(config: TerminalConfig) {
  return lastSaved === config || JSON.stringify(lastSaved) === JSON.stringify(config)
}
function commit(next: TerminalConfig) {
  setPreference("terminal", next)
  lastSaved = getPreferences().terminal
}
function edit(next: TerminalConfig) {
  const current = getPreferences().terminal
  if (JSON.stringify(current) === JSON.stringify(next)) return
  if (!currentHistory(current)) past.length = 0
  past.push(current)
  if (past.length > 200) past.shift()
  future.length = 0
  commit(next)
}
function moveHistory(redo: boolean) {
  const current = getPreferences().terminal
  if (!currentHistory(current)) return
  const next = (redo ? future : past).pop()
  if (!next) return
  const destination = redo ? past : future
  destination.push(current)
  commit(next)
}

function Heading({ section, config }: { section: TerminalSection; config: TerminalConfig }) {
  const reset = useRef<HTMLDialogElement>(null)
  const available = currentHistory(config)
  useEffect(() => {
    function onKey(event: KeyboardEvent) {
      if (
        event.defaultPrevented ||
        !(event.metaKey || event.ctrlKey) ||
        event.altKey ||
        (event.target as Element)?.closest("input,textarea,select,dialog,[contenteditable]") ||
        document.querySelector("dialog[open]")
      )
        return
      const code = event.key.toLowerCase()
      if (code === "z" || (event.ctrlKey && code === "y")) {
        event.preventDefault()
        moveHistory(event.shiftKey || code === "y")
      }
    }
    window.addEventListener("keydown", onKey)
    return () => window.removeEventListener("keydown", onKey)
  }, [])
  return (
    <div className="settingsHeading termHeading">
      <h1>{t(terminalTitles[section])}</h1>
      <div className="settingsActions">
        <button
          className="icon"
          title={t("Undo")}
          aria-label={t("Undo")}
          disabled={!available || !past.length}
          onClick={() => moveHistory(false)}
        >
          <Undo2 />
        </button>
        <button
          className="icon"
          title={t("Redo")}
          aria-label={t("Redo")}
          disabled={!available || !future.length}
          onClick={() => moveHistory(true)}
        >
          <Redo2 />
        </button>
        <button
          className="settingsButton"
          disabled={!Object.keys(config).length}
          onClick={() => reset.current?.showModal()}
        >
          {t("Reset terminal…")}
        </button>
      </div>
      <dialog ref={reset} className="prompt" aria-label={t("Reset terminal settings?")}>
        <div className="sheetTitle">
          <strong>{t("Reset terminal settings?")}</strong>
          <button type="button" className="icon" aria-label={t("Close")} onClick={() => reset.current?.close()}>
            <X />
          </button>
        </div>
        <div className="sheetBody termResetText">
          <p>
            {t(
              "Restore all seven terminal categories to their defaults. App settings and clipboard permissions stay unchanged.",
            )}
          </p>
        </div>
        <footer>
          <button type="button" className="border" onClick={() => reset.current?.close()}>
            {t("Cancel")}
          </button>
          <button
            type="button"
            className="primary destructive"
            onClick={() => {
              reset.current?.close()
              edit({})
            }}
          >
            {t("Reset")}
          </button>
        </footer>
      </dialog>
    </div>
  )
}

type Change = (value?: string) => void
function NumberBox({
  label,
  value,
  min,
  max,
  step,
  change,
}: {
  label: string
  value: number
  min: number
  max: number
  step: number | "any"
  change: (next: number) => void
}) {
  const range = min + "–" + max
  const { input, issue } = useSettingDraft(
    String(value),
    (raw) => (validSettingNumber(raw, min, max, step === 1) ? "" : range),
    (raw) => change(Number(raw)),
  )
  return (
    <span className="termNumber">
      <input
        {...input}
        type="number"
        aria-label={label}
        min={min}
        max={max}
        step={step}
        title={label + " · " + range}
      />
      {issue && (
        <small role="alert">
          {step === 1 ? t("Whole number") : t("Number")} · {range}
        </small>
      )}
    </span>
  )
}

const synth = { bold: "Bold", italic: "Italic", "bold-italic": "Bold italic" }
function StyleChoices({ value, change }: { value: string; change: Change }) {
  const choices: Record<string, boolean> = { bold: true, italic: true, "bold-italic": true }
  for (const part of value.split(",")) {
    const setting = part.trim()
    for (const key of Object.keys(choices)) {
      if (setting === "true" || setting === key) choices[key] = true
      if (setting === "false" || setting === "no-" + key) choices[key] = false
    }
  }
  return (
    <div className="termSynthesis">
      {Object.entries(synth).map(([name, label]) => (
        <label key={name} className="termCheckbox">
          <input
            type="checkbox"
            checked={choices[name]}
            onChange={(event) => {
              choices[name] = event.target.checked
              change(
                Object.keys(choices)
                  .map((key) => (choices[key] ? "" : "no-") + key)
                  .join(","),
              )
            }}
          />
          {t(label)}
        </label>
      ))}
    </div>
  )
}

const examples: Record<string, string> = {
  offset: "0",
  features: "+zero, -liga",
  axes: "wght=600",
  ranges: "U+E000-U+E0FF=Symbols Nerd Font",
  palette: "1=#cc6666\n15=white",
  style: "Book",
  padding: "2,4",
  scroll: "precision:1,discrete:3",
  synthesis: "bold,no-italic",
}
const fontSuggestions = [
  "SF Mono",
  "Menlo",
  "Monaco",
  "Consolas",
  "Cascadia Mono",
  "DejaVu Sans Mono",
  "Liberation Mono",
  "JetBrains Mono",
  "Fira Code",
  "Source Code Pro",
  "Noto Sans Mono",
]
let availableFonts: string[] | undefined
function installedFonts() {
  if (availableFonts) return availableFonts
  const context = document.createElement("canvas").getContext("2d")
  if (!context) return []
  // The same named face should win over both fallback families if installed.
  const width = (family: string) => {
    context.font = "18px " + family
    return context.measureText("iM01abcdefg").width
  }
  availableFonts = fontSuggestions.filter(
    (font) => width('"' + font + '",serif') === width('"' + font + '",monospace'),
  )
  return availableFonts
}

function TextField({
  field,
  value,
  change,
  multiline = false,
}: {
  field: TerminalSetting
  value: string
  change: Change
  multiline?: boolean
}) {
  const id = useId()
  const { control } = field
  const { input, issue } = useSettingDraft(
    value,
    (raw) => settingIssue(field, raw),
    (raw) => change(raw.trim() ? raw : undefined),
  )
  const props = {
    ...input,
    "aria-label": t(field.title),
    spellCheck: false,
    placeholder: examples[control] || t("Default"),
  }
  return (
    <div className={"termValue termValue-" + control + (multiline ? " termMultiValue" : "")}>
      {multiline || control === "ranges" ? (
        <textarea {...props} rows={3} />
      ) : (
        <input
          {...props}
          list={control === "font" ? id : undefined}
          onPaste={(event) => {
            if (!["font", "features", "axes"].includes(control)) return
            const text = event.clipboardData.getData("text/plain")
            if (!/[\r\n]/.test(text)) return
            event.preventDefault()
            const target = event.currentTarget
            target.setRangeText(
              text
                .trim()
                .split(/\r?\n|\r/)
                .filter((line) => line.trim())
                .join(", "),
              target.selectionStart!,
              target.selectionEnd!,
              "end",
            )
            input.onChange(event)
          }}
        />
      )}
      {control === "font" && !multiline && (
        <datalist id={id}>
          {installedFonts().map((font) => (
            <option key={font} value={font} />
          ))}
        </datalist>
      )}
      {issue && <small role="alert">{t(issue)}</small>}
    </div>
  )
}

interface ControlProps {
  field: TerminalSetting
  value: string
  theme: TerminalTheme
  dark: boolean
  config: TerminalConfig
  change: Change
}

function FontStyle({ field, value, change }: Pick<ControlProps, "field" | "value" | "change">) {
  const [custom, setCustom] = useState(false)
  const choices = field.choices!
  const named = !Object.hasOwn(choices, value)
  useEffect(() => {
    if (named) setCustom(false)
  }, [named])
  return (
    <>
      <select
        aria-label={t(field.title)}
        value={named || custom ? "" : value}
        onChange={(event) => {
          const next = event.target.value
          setCustom(!next)
          if (next) change(next)
        }}
      >
        {Object.entries(choices).map(([id, title]) => (
          <option key={id} value={id}>
            {t(title)}
          </option>
        ))}
        <option value="">{t("Custom style")}</option>
      </select>
      {(named || custom) && (
        <TextField field={field} value={value === "default" ? "" : value} change={change} />
      )}
    </>
  )
}

function Control({ field, value, theme, dark, config, change }: ControlProps) {
  const { key, control, choices } = field
  const label = t(field.title)
  switch (control) {
    case "switch":
      return (
        <input
          type="checkbox"
          className="settingsSwitch"
          role="switch"
          checked={value === "true"}
          aria-label={label}
          onChange={(event) => change(String(event.target.checked))}
        />
      )
    case "choice":
      return (
        <select value={value} aria-label={label} onChange={(event) => change(event.target.value)}>
          {Object.entries(choices!).map(([id, title]) => (
            <option key={id} value={id}>
              {t(title)}
            </option>
          ))}
        </select>
      )
    case "style":
      return <FontStyle field={field} value={value} change={change} />
    case "number": {
      const [min, max, step] = field.range!
      return (
        <>
          <input
            type="range"
            min={min}
            max={max}
            step={step}
            value={value}
            aria-label={label}
            onChange={(event) => change(event.target.value)}
          />
          <NumberBox
            {...{ label, min, max }}
            step={step === 1 ? 1 : "any"}
            value={Number(value)}
            change={(n) => change(String(n))}
          />
        </>
      )
    }
    case "memory": {
      return (
        <>
          <NumberBox
            label={label}
            min={0}
            max={maxTerminalBytes}
            step={1}
            value={Number(value)}
            change={(n) => change(String(n))}
          />
          <span>{t("bytes")}</span>
        </>
      )
    }
    case "padding":
    case "scroll": {
      const scroll = control === "scroll"
      const { precision, discrete } = scrollMultipliers(value)
      const numbers = scroll ? [precision, discrete] : padding(value, Number(field.initial))
      const labels = scroll
        ? ["Trackpad", "Wheel"]
        : key === "window-padding-x"
          ? ["Left", "Right"]
          : ["Top", "Bottom"]
      return labels.map((title, i) => (
        <label className="termPair" key={title}>
          <small>{t(title)}</small>
          <NumberBox
            label={label + " · " + t(title)}
            min={scroll ? 0.01 : 0}
            max={scroll ? 10000 : 512}
            step={scroll ? "any" : 1}
            value={numbers[i]}
            change={(n) => {
              numbers[i] = n
              change(scroll ? "precision:" + numbers[0] + ",discrete:" + numbers[1] : numbers.join(","))
            }}
          />
        </label>
      ))
    }
    case "synthesis":
      return <StyleChoices value={value} change={change} />
    case "theme":
      return <ThemeControl value={value} change={change} dark={dark} />
    case "color":
      return <ColorControl name={key} label={label} value={config[key] || ""} theme={theme} change={change} />
    case "palette":
      return <PaletteControl value={value} theme={theme} change={change} />
    case "keybind":
      return <TerminalShortcuts value={value} change={change} />
    default:
      return <TextField field={field} value={value} change={change} />
  }
}

function TerminalRow({
  field,
  config,
  dark,
  theme,
  glass,
  clipboardWrite,
}: {
  field: TerminalSetting
  config: TerminalConfig
  dark: boolean
  theme: TerminalTheme
  glass: boolean
  clipboardWrite: boolean
}) {
  const { key, title, control } = field
  const fallback = key === "background-opacity" ? String(terminalOpacity(config, dark, glass)) : field.initial
  const value = field === clipboard ? String(clipboardWrite) : (config[key] ?? fallback)
  const reset = t("Reset") + " · " + t(title)
  const list = ["font", "features", "axes"].includes(control)
  const textMode = list || ["palette", "scroll", "padding", "synthesis"].includes(control)
  const [raw, setRaw] = useState(list && value.includes("\n"))
  const wide = ["theme", "palette", "keybind", "ranges"].includes(control) || (raw && list)
  const toggle = (raw ? t("Show controls") : t("Edit as text")) + " · " + t(title)
  function change(next?: string) {
    if (field === clipboard) {
      setPreference("clipboardWrite", next === "true")
      return
    }
    const values = { ...getPreferences().terminal }
    if (next === undefined) delete values[key]
    else values[key] = next
    edit(values)
  }
  return (
    <div className={"settingsRow termSetting" + (wide ? " termWide" : "")} data-setting={key}>
      <div className="settingsCopy">
        <span title={key}>{t(title)}</span>
        {textMode && (
          <button
            type="button"
            className="icon termTextToggle"
            aria-label={toggle}
            title={toggle}
            aria-pressed={raw}
            onClick={() => setRaw(!raw)}
          >
            <CodeXml />
          </button>
        )}
        <small>{t(field.help)}</small>
      </div>
      {Object.hasOwn(config, key) && (
        <button className="icon termReset" title={reset} aria-label={reset} onClick={() => change()}>
          <RotateCcw />
        </button>
      )}
      <div className="settingsActions">
        {raw ? (
          <TextField field={field} value={value} change={change} multiline={wide} />
        ) : (
          <Control
            field={field}
            value={list ? value.replace(/\r?\n/g, ", ") : value}
            {...{ config, theme, dark, change }}
          />
        )}
      </div>
    </div>
  )
}

export function TerminalSettings({ section, query = "" }: { section: TerminalSection; query?: string }) {
  const prefs = usePreferences()
  const [systemDark, setSystemDark] = useState(() => matchMedia("(prefers-color-scheme: dark)").matches)
  useEffect(() => {
    const media = matchMedia("(prefers-color-scheme: dark)")
    const onChange = () => setSystemDark(media.matches)
    media.addEventListener("change", onChange)
    return () => media.removeEventListener("change", onChange)
  }, [])
  const dark = prefs.theme === "dark" || (prefs.theme === "system" && systemDark)
  const theme = resolveTheme(prefs.terminal, dark, prefs.glass)
  return (
    <>
      {!query && <Heading section={section} config={prefs.terminal} />}
      {visibleGroups(section, query).map((group) => (
        <section className="settingsGroup termSettingsGroup" key={group.title}>
          <h2>
            {query && t(terminalTitles[section]) + " · "}
            {t(group.title)}
          </h2>
          <div className="settingsCard">
            {group.fields.map((field) => (
              <TerminalRow
                key={field.key}
                field={field}
                config={prefs.terminal}
                dark={dark}
                theme={theme}
                glass={prefs.glass}
                clipboardWrite={prefs.clipboardWrite}
              />
            ))}
          </div>
        </section>
      ))}
    </>
  )
}

function previewText() {
  const prompt = "\x1b[1;34m~/tamiox\x1b[0m \x1b[32mmain\x1b[0m $ "
  const swatches = (first: number) =>
    Array.from({ length: 8 }, (_, i) => "\x1b[" + (first + i) + "m   ").join("") + "\x1b[0m"
  return [
    prompt + "ls -la",
    "\x1b[36mdrwxr-xr-x\x1b[0m  src/",
    "\x1b[33m-rw-r--r--\x1b[0m  README.md",
    "\x1b[31m" + t("Sample error") + "\x1b[0m  \x1b[35m" + t("Accent color") + "\x1b[0m",
    "\x1b[33m" + t("Sample warning") + "\x1b[0m",
    "\x1b[1m" +
      t("Bold") +
      "\x1b[0m  \x1b[3m" +
      t("Italic") +
      "\x1b[0m  \x1b[1;3m" +
      t("Bold italic") +
      "\x1b[0m",
    "\x1b[4m" +
      t("Underline") +
      "\x1b[0m  \x1b[9m" +
      t("Strike") +
      "\x1b[0m  \x1b[53m" +
      t("Overline") +
      "\x1b[0m",
    "├── AaBb 01 Il | => != ≤ ≥",
    "└── 中文 かな 한글  🌏",
    "",
    swatches(40),
    swatches(100),
    "",
    prompt + "A\b",
  ].join("\r\n")
}

export function TerminalPreview() {
  const host = useRef<HTMLDivElement>(null)
  const prefs = usePreferences()
  const runtime = useRef<ReturnType<typeof attachTerminalRuntime> | undefined>(undefined)
  const terminal = useRef<Terminal | undefined>(undefined)
  useEffect(() => {
    const root = host.current!
    const initial = getPreferences()
    const term = new Terminal(terminalOptions(initial, root))
    const fit = new FitAddon()
    term.loadAddon(fit)
    term.open(root)
    const fitVisible = () => {
      if (root.clientWidth && root.clientHeight) fit.fit()
    }
    const session = attachTerminalRuntime(term, root, initial, { preview: true, fit: fitVisible })
    runtime.current = session
    terminal.current = term
    const size = new ResizeObserver(fitVisible)
    size.observe(root)
    const selectSample = () => {
      if (terminal.current !== term || term.hasSelection()) return
      const buffer = term.buffer.active
      for (let row = buffer.viewportY; row < buffer.viewportY + term.rows; row++) {
        const start = buffer.getLine(row)?.translateToString().indexOf("README.md") ?? -1
        if (start >= 0) {
          term.select(start, row, 9)
          break
        }
      }
    }
    // Initialize the cursor without stealing focus from the edited field.
    term.write("\x1b[?1049h\x1b[?1049l" + previewText(), selectSample)
    const selection = term.onResize(() => queueMicrotask(selectSample))
    return () => {
      terminal.current = undefined
      runtime.current = undefined
      selection.dispose()
      size.disconnect()
      session.dispose()
      term.dispose()
    }
  }, [language])
  useEffect(() => {
    runtime.current?.update(prefs)
    const term = terminal.current
    if (term) term.options.cursorInactiveStyle = term.options.cursorStyle
  }, [prefs])
  return (
    <div
      ref={host}
      className="termPreview"
      aria-label={t("Live terminal preview")}
      data-blink={(prefs.terminal["cursor-style-blink"] ?? "true") === "true"}
    />
  )
}
