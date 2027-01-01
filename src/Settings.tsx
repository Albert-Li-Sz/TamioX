import type { Ask } from "./desktopHooks"
import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactElement,
  type ReactNode,
} from "react"
import {
  AppWindow,
  ExternalLink,
  FileInput,
  Globe,
  Info,
  Keyboard,
  MousePointerClick,
  Palette,
  PanelLeft,
  Search,
  Settings,
  SlidersHorizontal,
  Sparkles,
  TextCursor,
  Type,
  X,
} from "lucide-react"
import { version } from "../package.json"
import license from "../LICENSE?raw"
import upstreamLicense from "./licenses/Tamio-LICENSE.txt?raw"
import upstreamAgreement from "./licenses/Tamio-EULA.txt?raw"
import trayLicense from "./licenses/menubar-runcat.txt?raw"
import terminalNotice from "./licenses/terminal/NOTICE.txt?raw"
import themeLicense from "./licenses/terminal/Themes-LICENSE.txt?raw"
import configLicense from "./licenses/terminal/GhosttyConfig-LICENSE.txt?raw"
import fontLicense from "./licenses/terminal/JetBrainsMono-OFL.txt?raw"
import colorLicense from "./licenses/terminal/X11-LICENSE.txt?raw"
import { AgentSettings, useMatchesMcpSettings } from "./Agent"
import { Backup } from "./Backup"
import { Modal } from "./EditorFrame"
import { SyncSettings, syncSettingLabels } from "./Sync"
import { TerminalPreview, TerminalSettings, terminalMatches, type TerminalSection } from "./TerminalSettings"
import { Updates } from "./Updates"
import { call, desktop, edit, openUrl, t } from "./api"
import updateMessages from "./i18n/updates.json?keys"
import type { Catalog } from "./model"
import { setPreference, supportsGlass, usePreferences, type Prefs } from "./preferences"
import { createSettingsScroll, matchesSettings, updateSearchKeys, versionLabel } from "./settingsModel"
import "./settings.css"

const categories = [
  { id: "general", title: "General", icon: Settings },
  { id: "connection", title: "Connection", icon: Globe },
  { id: "mcp", title: "MCP", icon: Sparkles },
  { id: "text", title: "Text", icon: Type },
  { id: "colors", title: "Colors", icon: Palette },
  { id: "cursor", title: "Cursor", icon: TextCursor },
  { id: "window", title: "Window", icon: AppWindow },
  { id: "input", title: "Mouse & Clipboard", icon: MousePointerClick },
  { id: "keyboard", title: "Keyboard", icon: Keyboard },
  { id: "advanced", title: "Advanced", icon: SlidersHorizontal },
  { id: "about", title: "About", icon: Info },
] as const

export type SettingsSection = (typeof categories)[number]["id"]
type SettingsProps = {
  catalog: Catalog
  update: (catalog: Catalog) => void
  onImport: () => void
  ask: Ask
  report: (error: unknown) => void
  section?: SettingsSection
  onSectionChange?: (section: SettingsSection) => void
  sidebarCollapsed?: boolean
  onToggleSidebar?: () => void
}

type Row = { title: string; description?: string; control?: ReactNode }
type Group = { title: string; keywords?: string[]; rows: Row[] | ReactElement }
const documents = {
  license: { title: "TamioX license", text: license },
  upstream: { title: "Tamio license", text: upstreamLicense },
  agreement: { title: "Tamio user agreement", text: upstreamAgreement },
  tray: { title: "Menubar RunCat license", text: trayLicense },
  terminal: {
    title: "Terminal licenses",
    text: [terminalNotice, themeLicense, configLicense, fontLicense, colorLicense].join("\n\n"),
  },
  thirdParty: { title: "Third-party notices", text: () => import("./licenses/third-party.txt?raw") },
}
type DocumentId = keyof typeof documents
const repository = "https://github.com/Albert-Li-Sz/TamioX"

function LicenseSheet({ id, close }: { id: DocumentId; close: () => void }) {
  const { title, text } = documents[id]
  const [content, setContent] = useState(typeof text === "string" ? text : "")
  const [filter, setFilter] = useState("")
  useEffect(() => {
    if (typeof text === "string") return
    void text()
      .then((module) => setContent(module.default))
      .catch(() => setContent(t("Could not load third-party notices.")))
  }, [text])

  // Filtering keeps each complete notice together with its source and credits.
  const query = filter.trim().toLowerCase()
  const visible = query
    ? content
        .split(/\n\n={20,}\n\n/)
        .filter((part) => part.toLowerCase().includes(query))
        .join("\n\n")
    : content
  return (
    <Modal title={t(title)} wide className={id === "thirdParty" ? "" : "settingsLicense"} close={close}>
      <pre
        key={query}
        tabIndex={0}
        className="settingsDocument"
        style={id === "thirdParty" ? { height: "60vh" } : undefined}
      >
        {!content ? t("Loading…") : visible || t("No matching notices.")}
      </pre>
      <footer>
        {id === "thirdParty" && (
          <input
            className="grow"
            type="search"
            aria-label={t("Search third-party notices")}
            placeholder={t("Search third-party notices")}
            value={filter}
            onChange={(event) => setFilter(event.currentTarget.value)}
          />
        )}
        <button className="primary" onClick={close}>
          {t("Done")}
        </button>
      </footer>
    </Modal>
  )
}

function matches(group: Group, category: string, query: string) {
  const keys = [...(group.keywords ?? [])]
  if (Array.isArray(group.rows)) {
    for (const { title, description } of group.rows) keys.push(title, description ?? "")
  }
  return matchesSettings(category, group.title, keys, query, t)
}

function toggle(
  prefs: Prefs,
  key: "glass" | "openSession" | "confirmClose" | "hiddenFiles" | "monitor" | "regionFlags",
  title: string,
  description: string,
): Row {
  return {
    title,
    description,
    control: (
      <input
        className="settingsSwitch"
        type="checkbox"
        role="switch"
        aria-label={t(title)}
        disabled={key === "glass" && !supportsGlass}
        checked={prefs[key]}
        onChange={(e) => setPreference(key, e.currentTarget.checked)}
      />
    ),
  }
}

function generalGroups(prefs: Prefs, { onImport, update }: SettingsProps): Group[] {
  return [
    {
      title: "Appearance",
      keywords: [
        "System",
        "Light",
        "Dark",
        "theme blur wallpaper transparent translucent",
        "English",
        "简体中文",
      ],
      rows: [
        {
          title: "Light or dark",
          description: "Terminal colors are set under Colors.",
          control: (
            <div
              className="settingsAppearance settingsTheme"
              role="group"
              data-selection={prefs.theme}
              aria-label={t("Light or dark")}
            >
              {(["system", "light", "dark"] as const).map((theme) => (
                <button
                  key={theme}
                  aria-pressed={prefs.theme === theme}
                  onClick={() => setPreference("theme", theme)}
                >
                  {t({ system: "System", light: "Light", dark: "Dark" }[theme])}
                </button>
              ))}
            </div>
          ),
        },
        toggle(
          prefs,
          "glass",
          "Frosted glass",
          supportsGlass
            ? "Use translucent panels and a blurred background where supported. Terminal opacity is set separately."
            : "Window blur is unavailable on this platform. Terminal opacity is set separately.",
        ),
        {
          title: "Language",
          control: (
            <select
              aria-label={t("Language")}
              value={prefs.language}
              onChange={(e) => setPreference("language", e.currentTarget.value as Prefs["language"])}
            >
              <option value="system">{t("System")}</option>
              <option value="en">English</option>
              <option value="zh">简体中文</option>
            </select>
          ),
        },
      ],
    },
    {
      title: "Sessions",
      keywords: ["open automatically confirmation quit"],
      rows: [
        toggle(
          prefs,
          "openSession",
          "Show a session when it connects",
          "Switch to a terminal as soon as it opens.",
        ),
        toggle(
          prefs,
          "confirmClose",
          "Ask before closing a session",
          "Confirm before closing a connected terminal or quitting.",
        ),
      ],
    },
    {
      title: "Files",
      keywords: ["sftp dot files"],
      rows: [
        toggle(
          prefs,
          "hiddenFiles",
          "Show hidden files",
          "Show files whose names start with a dot on this computer and on servers. You can also change this in each file pane.",
        ),
      ],
    },
    {
      title: "Encrypted sync",
      keywords: [
        "Sync across devices",
        "directory folder cloud devices",
        "Passphrase",
        "Credentials",
        "Activity",
        ...syncSettingLabels,
      ],
      rows: <SyncSettings />,
    },
    {
      title: "Screen sharing",
      keywords: [
        "Privacy",
        "redact",
        "Show All Details",
        "Hide Addresses",
        "Hide Names & Addresses",
        "flags country ip",
      ],
      rows: [
        {
          title: "Server details",
          description:
            "Hide names or addresses in lists and sidebars. Approvals, commands, logs and terminal output may still show them.",
          control: (
            <select
              aria-label={t("Server details")}
              value={prefs.redact}
              onChange={(e) => setPreference("redact", e.currentTarget.value as Prefs["redact"])}
            >
              <option value="none">{t("Show All Details")}</option>
              <option value="sensitive">{t("Hide Addresses")}</option>
              <option value="all">{t("Hide Names & Addresses")}</option>
            </select>
          ),
        },
        toggle(
          prefs,
          "regionFlags",
          "Country flags",
          "Use saved regions, imported networks and the local cache for public IP addresses.",
        ),
        {
          title: "Region database",
          description: "Import UTF-8 CSV with one CIDR and country code per line, e.g. 8.8.8.0/24,US. Up to 16 MiB.",
          control: <RegionSettings />,
        },
      ],
    },
    {
      title: "Import",
      keywords: ["SSH Config", "migration", "Import from Tamio or SSH Config"],
      rows: [
        {
          title: "Import source",
          description: "Preview servers, identities, snippets and port forwards before importing.",
          control: (
            <button className="settingsButton" onClick={onImport}>
              <FileInput aria-hidden="true" />
              {t("Import from Tamio or SSH Config")}
            </button>
          ),
        },
      ],
    },
    {
      title: "Encrypted backups",
      keywords: ["Passphrase", "Backup file path", "Export", "Restore", "Use at least 12 characters."],
      rows: <Backup update={update} />,
    },
  ]
}

function Timeout({ value }: { value: number }) {
  const [draft, setDraft] = useState<string>()
  const seconds = Number(draft ?? value)
  const valid = Number.isInteger(seconds) && seconds >= 2 && seconds <= 30
  return (
    <div className="settingsActions">
      {!valid && (
        <small className="danger" role="alert">
          {t("Enter a whole number from 2 to 30.")}
        </small>
      )}
      <div className="settingsDuration">
        <input
          aria-label={t("Connection timeout")}
          aria-invalid={!valid}
          type="number"
          min={2}
          max={30}
          required
          step={1}
          value={draft ?? value}
          onChange={(e) => {
            const input = e.currentTarget
            if (input.value && input.validity.valid) {
              setDraft(undefined)
              setPreference("timeout", input.valueAsNumber)
            } else setDraft(input.value)
          }}
          onBlur={() => setDraft(undefined)}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              if (valid) e.currentTarget.blur()
              else e.currentTarget.reportValidity()
            }
          }}
        />
        <small>{t("s")}</small>
      </div>
    </div>
  )
}

function useHostKeys({ catalog, update, ask, report }: SettingsProps) {
  const [busy, setBusy] = useState(false)
  const known = catalog.known
  const count = Object.keys(known).length
  function forget(endpoint?: string) {
    const all = endpoint === undefined
    // The vault compares these values again in case sync changed a key during confirmation.
    const expected = all ? known : { endpoint, fingerprint: known[endpoint] }
    ask(() => ({
      title: t(all ? "Forget all saved host keys?" : "Forget host key?"),
      body: all
        ? t(
            "This removes all {count} trusted host keys. Verify each server’s fingerprint again the next time you connect.",
          ).replace("{count}", String(count))
        : [
            endpoint,
            known[endpoint],
            t("Verify this server’s fingerprint again the next time you connect."),
          ].join("\n\n"),
      label: t(all ? "Forget All" : "Forget"),
      danger: true,
      act: () => {
        setBusy(true)
        void edit(all ? "forgetAll" : "forgetKey", expected)
          .then(update)
          .catch((error) => report(t(String(error))))
          .finally(() => setBusy(false))
      },
    }))
  }
  return { known, count, busy, forget }
}

type HostKeys = ReturnType<typeof useHostKeys>

function KnownHosts({ known, busy, forget }: HostKeys) {
  const [reveal, setReveal] = useState(false)
  const { redact } = usePreferences()
  const entries = Object.entries(known).sort(([a], [b]) => a.localeCompare(b))
  if (!entries.length) {
    return <div className="settingsRow">{t("No saved host keys")}</div>
  }
  if (redact !== "none" && !reveal) {
    return (
      <div className="settingsRow">
        <div className="settingsCopy">{t("Server addresses are hidden.")}</div>
        <button className="settingsButton" onClick={() => setReveal(true)}>
          {t("Show host keys")}
        </button>
      </div>
    )
  }
  return (
    <>
      {redact !== "none" && (
        <div className="settingsRow">
          <button className="settingsButton" onClick={() => setReveal(false)}>
            {t("Hide host keys")}
          </button>
        </div>
      )}
      {entries.map(([key, fingerprint]) => (
        <div className="settingsRow" key={key}>
          <div className="settingsCopy settingsFingerprint">
            <bdi>{key}</bdi>
            <small>
              <code>{fingerprint}</code>
            </small>
          </div>
          <button className="settingsButton" disabled={busy} onClick={() => forget(key)}>
            {t("Forget")}
          </button>
        </div>
      ))}
    </>
  )
}

function connectionGroups(prefs: Prefs, hostKeys: HostKeys): Group[] {
  const intervals = [3, 5, 10, 15, 30, 60]
  if (!intervals.includes(prefs.interval)) intervals.push(prefs.interval)
  const saved = hostKeys.count
  return [
    {
      title: "SSH",
      keywords: ["Known Hosts", "Forget All", "Fingerprint"],
      rows: [
        {
          title: "Connection timeout",
          description: "How long to wait for a server before giving up (2–30 seconds).",
          control: <Timeout value={prefs.timeout} />,
        },
        {
          title: "Saved host keys",
          description: t(
            "TamioX blocks connections when a server’s saved key changes. {count} saved.",
          ).replace("{count}", String(saved)),
          control: (
            <button
              className="settingsButton"
              disabled={!saved || hostKeys.busy}
              onClick={() => hostKeys.forget()}
            >
              {t("Forget All…")}
            </button>
          ),
        },
      ],
    },
    {
      title: "Monitor",
      keywords: ["interval", "status", "Refresh interval"],
      rows: [
        toggle(
          prefs,
          "monitor",
          "Live server status",
          "Read load, CPU, memory, disk and network traffic over SSH. Pinned servers continue monitoring when this is off.",
        ),
        {
          title: "Refresh",
          description: "How often to read server status and update open monitors.",
          control: (
            <select
              aria-label={t("Refresh interval")}
              value={prefs.interval}
              onChange={(e) => setPreference("interval", Number(e.currentTarget.value))}
            >
              {intervals.map((seconds) => (
                <option value={seconds} key={seconds}>
                  {t("Every {count} s").replace("{count}", String(seconds))}
                </option>
              ))}
            </select>
          ),
        },
      ],
    },
    {
      title: "Known Hosts",
      keywords: ["Saved host keys", "SSH", "Fingerprint", "Forget", "Forget All"],
      rows: <KnownHosts key={prefs.redact} {...hostKeys} />,
    },
  ]
}

function aboutGroups(
  report: SettingsProps["report"],
  showDocument: (id: DocumentId) => void,
  versionText: string,
): Group[] {
  const link = (title: string, url: string) => (
    <button className="settingsButton" onClick={() => void openUrl(url).catch(report)}>
      <ExternalLink aria-hidden="true" />
      {t(title)}
    </button>
  )
  return [
    {
      title: "TamioX",
      keywords: [
        "build changelog GitHub bugs feedback terms EULA",
        "Issues",
        "Release Notes",
        "License",
        "Tamio license…",
        "Tamio user agreement",
        versionText,
      ],
      rows: [
        { title: "Version", control: <span className="settingsVersion">{versionText}</span> },
        {
          title: "What’s new",
          description: "Read the release notes for this version.",
          control: link("Release Notes", repository + "/releases/tag/v" + version),
        },
        { title: "Source code", description: "Albert-Li-Sz/TamioX", control: link("GitHub", repository) },
        {
          title: "Report a problem",
          description: "Send bugs and ideas to the project’s issue tracker.",
          control: link("Issues", repository + "/issues"),
        },
        {
          title: "Legal",
          description: "TamioX · MITNC-1.1 / Tamio 0.3.3 · MIT",
          control: (
            <div className="settingsActions">
              <button className="settingsButton" onClick={() => showDocument("license")}>
                {t("TamioX license")}
              </button>
              <button className="settingsButton" onClick={() => showDocument("upstream")}>
                {t("Tamio license…")}
              </button>
              <button className="settingsButton" onClick={() => showDocument("agreement")}>
                {t("Tamio user agreement")}
              </button>
            </div>
          ),
        },
      ],
    },
    {
      title: "Updates",
      keywords: updateSearchKeys(updateMessages),
      rows: <Updates />,
    },
    {
      title: "Acknowledgements",
      keywords: [
        "credits theme Apache MIT license terminal",
        "Terminal licenses",
        "Third-party notices",
        "Animation license…",
      ],
      rows: [
        {
          title: "Contributors",
          description: "@Albert-Li-Sz",
        },
        {
          title: "Tamio",
          description: "missuo/tamio · " + t("Original author") + " MOE AI LLC",
        },
        {
          title: "catussh",
          description: "mizorewww/catussh · " + t("Original authors") + " mizorewww, catussh contributors",
        },
        {
          title: "Rayon",
          description: "Lakr233/Rayon · " + t("Original author") + " Lakr Aream",
        },
        {
          title: "Terminal",
          description: "Ghostty Config · iTerm2-Color-Schemes · JetBrains Mono · X11",
          control: (
            <button className="settingsButton" onClick={() => showDocument("terminal")}>
              {t("Terminal licenses…")}
            </button>
          ),
        },
        {
          title: "Libraries",
          description: "Tauri · Rust · React · xterm.js · libssh2 · OpenSSL · portable-pty · SQLite",
          control: (
            <button className="settingsButton" onClick={() => showDocument("thirdParty")}>
              {t("Third-party notices…")}
            </button>
          ),
        },
        { title: "Icons", description: "Lucide (ISC) · Feather (MIT, Cole Bemis) · Simple Icons (CC0)" },
        {
          title: "Menu bar animation",
          description: "Menubar RunCat · Kyome22 · Apache-2.0",
          control: (
            <button className="settingsButton" onClick={() => showDocument("tray")}>
              {t("Animation license…")}
            </button>
          ),
        },
        { title: "Dedication", description: t("Dedicated to everyone working day and night in operations.") },
      ],
    },
  ]
}

function GroupView({ group, prefix }: { group: Group; prefix: string }) {
  return (
    <section className="settingsGroup">
      <h2>
        {prefix}
        {t(group.title)}
      </h2>
      <div className="settingsCard">
        {Array.isArray(group.rows)
          ? group.rows.map(({ title, description, control }) => (
              <div className={"settingsRow" + (group.title === "Acknowledgements" && title === "Dedication" ? " settingsDedication" : "")} key={title}>
                <div className="settingsCopy">
                  {t(title)}
                  {description && <small className="settingsCredits">{t(description)}</small>}
                </div>
                {control}
              </div>
            ))
          : group.rows}
      </div>
    </section>
  )
}

function isTerminal(id: SettingsSection): id is TerminalSection {
  return id !== "general" && id !== "connection" && id !== "mcp" && id !== "about"
}

const restoreScroll = createSettingsScroll()

export function SettingsPage(props: SettingsProps) {
  const { section, onSectionChange, sidebarCollapsed, onToggleSidebar, catalog } = props
  const prefs = usePreferences()
  const matchesMcpSettings = useMatchesMcpSettings()
  const hostKeys = useHostKeys(props)
  const [selected, setSelected] = useState<SettingsSection>(section ?? "general")
  const [input, setInput] = useState("")
  const [build, setBuild] = useState("")
  const [sheet, showDocument] = useState<DocumentId>()
  const [layout, setLayout] = useState<"compact" | "normal" | "wide">("normal")
  const page = useRef<HTMLDivElement>(null)
  const search = useRef<HTMLInputElement>(null)
  const detail = useRef<HTMLDivElement>(null)
  const query = input.trim()
  const displayedSection = query ? undefined : selected
  const selectedTitle = categories.find(({ id }) => id === selected)!.title

  useLayoutEffect(() => {
    if (section) setSelected(section)
  }, [section])

  useEffect(() => {
    if (!desktop) return
    void call<string>("build_number").then(setBuild).catch(props.report)
  }, [])

  useLayoutEffect(() => {
    const observer = new ResizeObserver(([entry]) => {
      const { width } = entry.contentRect
      setLayout(width >= 980 ? "wide" : width <= 460 ? "compact" : "normal")
    })
    observer.observe(page.current!)
    return () => observer.disconnect()
  }, [])

  useLayoutEffect(() => restoreScroll(detail.current!, displayedSection), [displayedSection, query])

  function choose(id: SettingsSection) {
    setSelected(id)
    onSectionChange?.(id)
  }

  useEffect(() => {
    function navigate(event: Event) {
      const id = (event as CustomEvent<SettingsSection>).detail
      if (!categories.some((category) => category.id === id)) return
      setInput("")
      choose(id)
    }
    window.addEventListener("settings-section", navigate)
    return () => window.removeEventListener("settings-section", navigate)
  }, [onSectionChange])

  function move(event: KeyboardEvent<HTMLDivElement>) {
    const index = categories.findIndex(({ id }) => id === selected)
    const count = categories.length
    const target = {
      ArrowUp: (index + count - 1) % count,
      ArrowLeft: (index + count - 1) % count,
      ArrowDown: (index + 1) % count,
      ArrowRight: (index + 1) % count,
      Home: 0,
      End: count - 1,
    }[event.key]
    if (target === undefined || event.metaKey || event.ctrlKey || event.altKey) return
    event.preventDefault()
    const id = categories[target].id
    choose(id)
    document.getElementById("setting-" + id)?.focus()
  }

  const panels = categories.flatMap(({ id, title }) => {
    if (!query && id !== selected) return []
    if (id === "mcp") {
      if (query && !matchesMcpSettings(query)) return []
      return [<AgentSettings key={id} catalog={catalog} query={query} />]
    }
    if (isTerminal(id)) {
      if (query && !terminalMatches(id, query)) return []
      return [<TerminalSettings key={id} section={id} query={query} />]
    }
    const groups =
      id === "general"
        ? generalGroups(prefs, props)
        : id === "connection"
          ? connectionGroups(prefs, hostKeys)
          : aboutGroups(props.report, showDocument, versionLabel(version, build, import.meta.env.DEV))
    return groups
      .filter((group) => !query || matches(group, title, query))
      .map((group) => (
        <GroupView key={id + group.title} group={group} prefix={query ? t(title) + " · " : ""} />
      ))
  })

  function clearSearch() {
    setInput("")
    search.current?.focus()
  }

  return (
    <div
      className="settingsPage"
      ref={page}
      onKeyDown={(event) => {
        if (
          !event.defaultPrevented &&
          event.key === "Escape" &&
          input &&
          !event.nativeEvent.isComposing &&
          !(event.target as Element).closest("dialog")
        ) {
          event.preventDefault()
          event.stopPropagation()
          clearSearch()
        }
      }}
    >
      <header className="settingsToolbar" data-tauri-drag-region="">
        {sidebarCollapsed && onToggleSidebar && (
          <button className="icon reveal" title={t("Toggle Sidebar")} onClick={onToggleSidebar}>
            <PanelLeft />
          </button>
        )}
        <span className="grow" data-tauri-drag-region="" />
        <div className="settingsSearch" role="search">
          <Search aria-hidden="true" />
          <input
            ref={search}
            id="search"
            type="search"
            aria-label={t("Search settings")}
            placeholder={t("Search settings")}
            value={input}
            onChange={(event) => setInput(event.currentTarget.value)}
          />
          {input && (
            <button className="icon" aria-label={t("Clear")} onClick={clearSearch}>
              <X aria-hidden="true" />
            </button>
          )}
        </div>
      </header>
      <div className="settingsBody">
        <div
          className="settingsCategories"
          role="tablist"
          aria-label={t("Settings")}
          aria-orientation={layout === "compact" ? "horizontal" : "vertical"}
          onKeyDown={move}
        >
          {categories.map(({ id, title, icon: Icon }) => (
            <div key={id} role="presentation">
              {(id === "general" || id === "text") && (
                <div className="settingsCategoryTitle">{id === "general" ? "TamioX" : t("Terminal")}</div>
              )}
              <button
                id={"setting-" + id}
                role="tab"
                aria-selected={id === selected}
                tabIndex={id === selected ? 0 : -1}
                aria-controls="settings-detail"
                onClick={() => choose(id)}
              >
                <Icon aria-hidden="true" />
                {t(title)}
              </button>
            </div>
          ))}
        </div>
        <div
          ref={detail}
          className="settingsDetail settingsStack"
          id="settings-detail"
          role="tabpanel"
          tabIndex={0}
          aria-labelledby={query ? "settings-results" : "setting-" + selected}
        >
          {query ? (
            <h1 id="settings-results">{t("Search “{query}”").replace("{query}", () => query)}</h1>
          ) : (
            !isTerminal(selected) && <h1>{t(selectedTitle)}</h1>
          )}
          {panels}
          {!panels.length && (
            <div className="settingsNoResults" role="status">
              <Search />
              {t("No settings match “{query}”").replace("{query}", () => query)}
            </div>
          )}
        </div>
        {layout === "wide" && !query && ["text", "colors", "cursor", "window"].includes(selected) && (
          <div className="settingsPreview">
            <TerminalPreview />
          </div>
        )}
      </div>
      {sheet && <LicenseSheet id={sheet} close={() => showDocument(undefined)} />}
    </div>
  )
}

function RegionSettings() {
  const [info, setInfo] = useState<[boolean, number]>()
  const [busy, wait] = useState(false)
  const [error, fail] = useState("")
  const input = useRef<HTMLInputElement>(null)
  async function load(file?: File, online?: boolean) {
    wait(true)
    fail("")
    try {
      if (file && file.size > 16 * 1024 * 1024) throw t("This file exceeds 16 MiB.")
      const csv = file && await file.text()
      setInfo(await call<[boolean, number]>("region_settings", { csv, online }))
      if (file || online !== undefined) window.dispatchEvent(new Event("region-source"))
    } catch (e) { fail(t(String(e))) }
    finally { wait(false) }
  }
  useEffect(() => { if (desktop) void load() }, [])
  return <div className="wbStack">
    <input ref={input} type="file" hidden accept=".csv,text/csv" onChange={e => {
      const file = e.target.files?.[0]
      if (file) void load(file)
      e.target.value = ""
    }}/>
    <button className="border" disabled={busy || !desktop} onClick={() => input.current?.click()}>{t("Import CSV")}</button>
    {info && info[1] > 0 && <small>{t("Imported")} · {new Date(info[1] * 1000).toLocaleString()}</small>}
    <label><input type="checkbox" disabled={!info || busy} checked={info?.[0] ?? false}
      onChange={e => void load(undefined, e.target.checked)} /> {t("Send unmatched public IPs to ipapi.co")}</label>
    {error && <small role="alert">{error}</small>}
  </div>
}
