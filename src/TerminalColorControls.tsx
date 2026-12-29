import { useEffect, useState } from "react"
import { Check, ChevronDown, ChevronLeft, ChevronRight, RotateCcw, Search } from "lucide-react"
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

type Change = (value?: string) => void

function HexField({ label, color, change }: { label: string; color: string; change: Change }) {
  const [draft, setDraft] = useState(color)
  useEffect(() => setDraft(color), [color])
  const valid = normalizeColor(draft)
  return (
    <div className="termHex">
      <input
        type="color"
        value={color}
        aria-label={t("Choose color") + " · " + label}
        onChange={(event) => change(event.target.value)}
      />
      <input
        className="termHexInput"
        aria-label={label}
        value={draft}
        spellCheck={false}
        maxLength={7}
        aria-invalid={!valid}
        title={t("Enter a six-digit hex color")}
        onChange={(event) => {
          const next = event.target.value
          setDraft(next)
          const normalized = normalizeColor(next)
          if (normalized) change(normalized)
        }}
        onBlur={() => setDraft(color)}
        onKeyDown={(event) => {
          if (event.key === "Enter") event.currentTarget.blur()
        }}
      />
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
  const hex = normalizeColor(value)
  const preset = !hex && value
  return (
    <>
      {name !== "foreground" && name !== "background" && (
        <select
          value={preset || (hex ? "custom" : "")}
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
      {!preset && <HexField label={label} color={colors[name]} change={change} />}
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
          <HexField label={label} color={theme.palette[slot]} change={update} />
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

const pageSize = 12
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
  const [page, setPage] = useState(0)
  const name = value || t("Default")
  const choices = ["", ...themeNames].filter((theme) =>
    (theme || t("Default")).toLowerCase().includes(query.trim().toLowerCase()),
  )
  const pages = Math.ceil(choices.length / pageSize)
  return (
    <div className="termThemePicker">
      <button
        className="termThemeTrigger"
        aria-expanded={open}
        aria-label={label + " · " + name}
        onClick={() => {
          setOpen(!open)
          setQuery("")
          setPage(Math.floor((themeNames.indexOf(value) + 1) / pageSize))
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
              setOpen(false)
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
              onChange={(event) => {
                setQuery(event.target.value)
                setPage(0)
              }}
            />
            <small>{choices.filter(Boolean).length}</small>
          </label>
          <div className="termSwatches">
            {choices.slice(page * pageSize, (page + 1) * pageSize).map((item) => (
              <button
                key={item}
                aria-pressed={value === item}
                onClick={() => {
                  change(item)
                  setOpen(false)
                }}
              >
                <Swatch name={item} />
                <span>{item || t("Default")}</span>
                {value === item && <Check />}
              </button>
            ))}
          </div>
          {!choices.length && <p className="muted">{t("No themes found")}</p>}
          {pages > 1 && (
            <div className="termThemePages">
              <button
                className="icon"
                disabled={!page}
                aria-label={t("Previous themes")}
                onClick={() => setPage(page - 1)}
              >
                <ChevronLeft />
              </button>
              <span>
                {page + 1} / {pages}
              </span>
              <button
                className="icon"
                disabled={page === pages - 1}
                aria-label={t("Next themes")}
                onClick={() => setPage(page + 1)}
              >
                <ChevronRight />
              </button>
            </div>
          )}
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
