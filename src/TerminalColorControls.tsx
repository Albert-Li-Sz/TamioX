import { useEffect, useRef, useState } from "react"
import { Check, ChevronDown, RotateCcw, Search } from "lucide-react"
import { t } from "./api"
import {
  normalizeColor,
  paletteOverrides,
  setPalette,
  terminalThemes,
  themeNames,
  themePair,
  type TerminalTheme,
} from "./terminalCatalog"
import { settingIssue, useSettingDraft } from "./terminalSettingsModel"

type Change = (value?: string) => void

function HexField({
  label,
  value,
  color,
  change,
}: {
  label: string
  value: string
  color: string
  change: Change
}) {
  const help = t("Enter a six-digit hex color or an X11 name. Clear to reset.")
  const { input, issue } = useSettingDraft(
    value,
    (raw) => settingIssue({ key: "", control: "color" }, raw),
    (raw) => change(raw.trim() || undefined),
  )
  return (
    <div className="termHex">
      <input
        type="color"
        value={color}
        aria-label={t("Choose color") + " · " + label}
        onChange={(event) => change(event.target.value)}
      />
      <input
        {...input}
        className="termHexInput"
        aria-label={label}
        placeholder={color}
        spellCheck={false}
        title={help}
      />
      {issue && <small role="alert">{t(issue)}</small>}
    </div>
  )
}

export function ColorControl({
  name,
  label,
  value,
  theme,
  change,
}: {
  name: string
  label: string
  value: string
  theme: TerminalTheme
  change: Change
}) {
  const colors: Record<string, string> = {
    foreground: theme.foreground,
    background: theme.background,
    "bold-color": normalizeColor(theme.boldColor) || theme.foreground,
    "cursor-color": theme.cursorColor,
    "cursor-text": theme.cursorText,
    "selection-foreground": theme.selectionForeground,
    "selection-background": theme.selectionBackground,
  }
  const preset = ["bright", "cell-foreground", "cell-background"].includes(value) && value
  return (
    <>
      {name !== "foreground" && name !== "background" && (
        <select
          value={preset || (value ? "custom" : "")}
          aria-label={label + " · " + t("Color source")}
          onChange={(event) =>
            change(event.target.value === "custom" ? colors[name] : event.target.value || undefined)
          }
        >
          <option value="">{t("Default")}</option>
          {name === "bold-color" ? (
            <option value="bright">{t("Bright palette")}</option>
          ) : (
            <>
              <option value="cell-foreground">{t("Foreground")}</option>
              <option value="cell-background">{t("Background")}</option>
            </>
          )}
          <option value="custom">{t("Custom color")}</option>
        </select>
      )}
      {!preset && <HexField label={label} value={value} color={colors[name]} change={change} />}
    </>
  )
}

export function PaletteControl({
  value,
  theme,
  change,
}: {
  value: string
  theme: TerminalTheme
  change: Change
}) {
  const [expanded, setExpanded] = useState(false)
  const [slot, setSlot] = useState(0)
  const overrides = paletteOverrides(value)
  const label = t("Palette index") + " " + slot
  const update: Change = (color) => change(setPalette(value, slot, color) || undefined)
  return (
    <div className="termPalette">
      <div className="termPaletteControls">
        <div className="settingsAppearance">
          {[16, 256].map((count) => (
            <button
              key={count}
              aria-pressed={expanded === (count === 256)}
              onClick={() => {
                setExpanded(count === 256)
                if (slot >= count) setSlot(0)
              }}
            >
              {count}
            </button>
          ))}
        </div>
        <div className="settingsActions">
          <span className="termSlot">{slot}</span>
          <HexField
            key={slot}
            label={label}
            value={overrides.get(slot) || ""}
            color={theme.palette[slot]}
            change={update}
          />
          <button
            className="icon"
            disabled={!overrides.has(slot)}
            title={t("Reset color") + " · " + slot}
            aria-label={t("Reset color") + " · " + slot}
            onClick={() => update()}
          >
            <RotateCcw />
          </button>
        </div>
      </div>
      <div className="termPaletteGrid" role="group" aria-label={t("ANSI colors")}>
        {theme.palette.slice(0, expanded ? 256 : 16).map((color, index) => (
          <button
            key={index}
            className={overrides.has(index) ? "termChangedColor" : undefined}
            aria-label={t("Palette index") + " " + index + " · " + color}
            aria-pressed={index === slot}
            title={index + " · " + color}
            style={{ backgroundColor: color }}
            onClick={() => setSlot(index)}
          />
        ))}
      </div>
    </div>
  )
}

function Swatch({ name }: { name: string }) {
  if (!Object.hasOwn(terminalThemes, name)) return null
  const colors = terminalThemes[name]
  return (
    <span className="termSwatch" style={{ backgroundColor: colors[0] }} aria-hidden>
      {colors.slice(7, 13).map((color, i) => (
        <span key={i} style={{ backgroundColor: color }} />
      ))}
    </span>
  )
}

const orderedThemes = [
  "",
  ...themeNames.slice().sort((a, b) => a.localeCompare(b, "en", { sensitivity: "base" })),
]
function ThemePicker({
  label,
  value,
  change,
}: {
  label: string
  value: string
  change: (name: string) => void
}) {
  const [open, setOpen] = useState(false)
  const [query, setQuery] = useState("")
  const list = useRef<HTMLDivElement>(null)
  const trigger = useRef<HTMLButtonElement>(null)
  const name = value || t("Default")
  const choices = orderedThemes.filter((theme) =>
    (theme || t("Default")).toLowerCase().includes(query.trim().toLowerCase()),
  )
  const current = choices.includes(value) ? value : choices[0]
  function closeList() {
    setOpen(false)
    trigger.current?.focus()
  }
  useEffect(() => {
    const grid = list.current
    if (!grid) return
    const selected = grid.querySelector<HTMLButtonElement>("[aria-pressed=true]")
    grid.scrollTop = !query && selected ? selected.offsetTop : 0
  }, [open, query])
  return (
    <div className="termThemePicker">
      <button
        ref={trigger}
        className="termThemeTrigger"
        aria-expanded={open}
        aria-label={label + " · " + name}
        onClick={() => {
          setOpen(!open)
          setQuery("")
        }}
      >
        <span>{label}</span>
        <Swatch name={value} />
        <strong>{name}</strong>
        <ChevronDown />
      </button>
      {open && (
        <div
          className="termThemeList"
          onKeyDown={(event) => {
            if (event.key === "Escape") {
              event.stopPropagation()
              event.preventDefault()
              closeList()
            }
          }}
        >
          <label className="termThemeSearch">
            <Search />
            <input
              autoFocus
              type="search"
              aria-label={t("Search themes")}
              placeholder={t("Search themes")}
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              onKeyDown={(event) => {
                if (event.nativeEvent.isComposing || !choices.length) return
                if (event.key === "ArrowDown" || event.key === "Enter") {
                  event.preventDefault()
                  const first = list.current?.querySelector<HTMLButtonElement>(
                    query ? "button" : "button[tabindex='0']",
                  )
                  if (event.key === "Enter") first?.click()
                  else first?.focus()
                }
              }}
            />
            <small>{choices.filter(Boolean).length}</small>
          </label>
          <div className="termSwatches" ref={list}>
            {choices.map((item, index) => (
              <button
                key={item}
                tabIndex={item === current ? 0 : -1}
                aria-pressed={value === item}
                onKeyDown={(event) => {
                  const grid = list.current
                  if (!grid) return
                  const columns = getComputedStyle(grid).gridTemplateColumns.split(" ").length
                  const targets: Record<string, number> = {
                    ArrowLeft: index - 1,
                    ArrowRight: index + 1,
                    ArrowUp: index - columns,
                    ArrowDown: index + columns,
                    Home: 0,
                    End: choices.length - 1,
                  }
                  if (!Object.hasOwn(targets, event.key)) return
                  event.preventDefault()
                  const next = grid.children[targets[event.key]]
                  if (next instanceof HTMLButtonElement) next.focus()
                }}
                onClick={() => {
                  change(item)
                  closeList()
                }}
              >
                <Swatch name={item} />
                <span>{item || t("Default")}</span>
                {value === item && <Check />}
              </button>
            ))}
          </div>
          {!choices.length && <p className="muted">{t("No themes found")}</p>}
        </div>
      )}
    </div>
  )
}

export function ThemeControl({ value, dark, change }: { value: string; dark: boolean; change: Change }) {
  const pair = themePair(value)
  return (
    <div className="termTheme">
      <label className="termCheckbox">
        <input
          type="checkbox"
          checked={!!pair}
          onChange={(event) =>
            change(
              event.target.checked
                ? "light:" + value + ",dark:" + value
                : pair?.[dark ? "dark" : "light"] || undefined,
            )
          }
        />
        {t("Separate light and dark themes")}
      </label>
      {pair ? (
        <>
          <ThemePicker
            label={t("Light")}
            value={pair.light}
            change={(name) => change("light:" + name + ",dark:" + pair.dark)}
          />
          <ThemePicker
            label={t("Dark")}
            value={pair.dark}
            change={(name) => change("light:" + pair.light + ",dark:" + name)}
          />
        </>
      ) : (
        <ThemePicker label={t("Theme")} value={value} change={(name) => change(name || undefined)} />
      )}
    </div>
  )
}
