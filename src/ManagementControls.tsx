import { Environment } from "./Environment"
import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent, type MouseEvent } from "react"
import { createPortal } from "react-dom"
import {
  Check,
  CircleStop,
  CodeXml,
  Copy,
  Eye,
  EyeOff,
  Layers,
  Search,
  Terminal,
  Trash2,
  X,
  type LucideIcon,
} from "lucide-react"
import { call, language, t, writeClipboard } from "./api"
import { Modal } from "./EditorFrame"
import { sshCommand, forwardCommand } from "./editorCommands"
import { displayAddress, displayName, setPreference, usePreferences } from "./preferences"
import { GroupSelect } from "./ServerPicker"
import { hostPort, matchesHost, selectedRange, toggleVisible } from "./managementModel"
import { hostForProtocol, protocolsForCategory, type Host, type Forward } from "./model"
import type { MonitorProps } from "./Monitor"

type MenuEvent = MouseEvent<HTMLElement> | KeyboardEvent<HTMLElement>

export interface ServerActions {
  open: (host: Host) => void
  terminal: (host: Host) => void
  files: (host: Host) => void
  desktop: (host: Host) => void
  monitor: (host: Host) => void
  container: MonitorProps["onContainer"]
  more: (host: Host, event: MenuEvent) => void
  enable: (host: Host, act: () => void) => void
  openMany: (hosts: Host[]) => void
  removeMany: (hosts: Host[]) => void
}

export interface HostSelection {
  act: ServerActions
  selected: string[]
  select: (ids: string[]) => void
}

const collation = { numeric: true, sensitivity: "base" } as const
const collators = { zh: new Intl.Collator("zh", collation), en: new Intl.Collator("en", collation) }
export function byName(a: string, b: string) {
  return collators[language].compare(a, b)
}
export function sortByName(a: { name: string }, b: { name: string }) {
  return byName(a.name, b.name)
}

export function pinStatus() {
  return t(navigator.platform.startsWith("Mac") ? "Shown in Menu Bar" : "Pinned to Tray")
}

interface MenuLocation {
  id: string
  contextual: boolean
  x: number
  y: number
  trigger: HTMLElement
}
export interface MenuAction {
  label: string
  icon?: LucideIcon
  checked?: boolean
  danger?: boolean
  separator?: boolean
  disabled?: boolean
  title?: string
  run: () => void
}

function ActionMenu({
  location,
  entries,
  close,
}: {
  location: MenuLocation
  entries: MenuAction[]
  close: () => void
}) {
  const ref = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    const menu = ref.current!
    const bounds = menu.getBoundingClientRect()
    menu.style.left = Math.max(6, Math.min(location.x, window.innerWidth - bounds.width - 6)) + "px"
    menu.style.top = Math.max(6, Math.min(location.y, window.innerHeight - bounds.height - 6)) + "px"
    const first =
      menu.querySelector<HTMLButtonElement>("[aria-checked=true]") ??
      menu.querySelector<HTMLButtonElement>("button:enabled")
    first?.focus({ preventScroll: true })
    const outside = (e: Event) => {
      if (!menu.contains(e.target as Node)) close()
    }
    document.addEventListener("pointerdown", outside, true)
    document.addEventListener("scroll", outside, true)
    window.addEventListener("resize", close)
    window.addEventListener("blur", close)
    return () => {
      document.removeEventListener("pointerdown", outside, true)
      document.removeEventListener("scroll", outside, true)
      window.removeEventListener("resize", close)
      window.removeEventListener("blur", close)
    }
  }, [location])
  const dismiss = () => {
    close()
    location.trigger.focus({ preventScroll: true })
  }
  return createPortal(
    <div
      className="managementMenu"
      role="menu"
      aria-label={t("Actions")}
      ref={ref}
      onContextMenu={(e) => e.preventDefault()}
      onKeyDown={(e) => {
        e.stopPropagation()
        const buttons = Array.from(ref.current!.querySelectorAll<HTMLButtonElement>("button:enabled"))
        const i = buttons.indexOf(document.activeElement as HTMLButtonElement)
        if (e.key === "Escape" || e.key === "Tab") dismiss()
        else if (e.key === "ArrowDown") buttons[(i + 1) % buttons.length]?.focus()
        else if (e.key === "ArrowUp") buttons[(i + buttons.length - 1) % buttons.length]?.focus()
        else if (e.key === "Home") buttons[0]?.focus()
        else if (e.key === "End") buttons.at(-1)?.focus()
        else return
        e.preventDefault()
      }}
    >
      {entries.map(({ label, icon: Icon, run, danger, separator, disabled, title, checked }) => (
        <button
          key={label}
          className={danger ? "danger" : separator ? "separated" : ""}
          role={checked === undefined ? "menuitem" : "menuitemradio"}
          aria-checked={checked}
          disabled={disabled}
          title={title}
          onClick={(e) => {
            e.stopPropagation()
            dismiss()
            run()
          }}
        >
          {Icon ? <Icon /> : checked ? <Check /> : <span className="menuSpacer" />}
          {label}
        </button>
      ))}
    </div>,
    document.body,
  )
}

export function useMenu() {
  const [location, setLocation] = useState<MenuLocation>()
  function show(e: MenuEvent, id = "") {
    e.preventDefault()
    e.stopPropagation()
    const trigger = e.currentTarget
    const rect = trigger.getBoundingClientRect()
    const pointer = e.type === "contextmenu" && "clientX" in e && (e.clientX || e.clientY) ? e : undefined
    setLocation({
      id,
      contextual: e.type === "contextmenu" || e.type === "keydown",
      x: pointer?.clientX ?? rect.left,
      y: pointer?.clientY ?? rect.bottom + 3,
      trigger,
    })
  }
  return {
    id: location?.id,
    contextual: location?.contextual,
    show,
    render: (entries: MenuAction[], onClose?: () => void) =>
      location && location.trigger.isConnected && entries.length > 0 ? (
        <ActionMenu
          location={location}
          entries={entries}
          close={() => {
            setLocation(undefined)
            onClose?.()
          }}
        />
      ) : null,
  }
}

export function useCopy() {
  const [feedback, setFeedback] = useState<{ label: string; failed?: boolean }>()
  useEffect(() => {
    if (!feedback) return
    const timer = window.setTimeout(() => setFeedback(undefined), feedback.failed ? 4600 : 1800)
    return () => clearTimeout(timer)
  }, [feedback])

  async function copy(text: string) {
    try {
      await writeClipboard(text)
      setFeedback({ label: t("Copied") })
    } catch {
      setFeedback({ label: t("Could not copy to the clipboard."), failed: true })
    }
  }

  async function copySSH(hosts: Host[], rule?: Forward, mode: "tunnel" | "shell" = "tunnel") {
    const commands: string[] = []
    try {
      for (const h of hosts) {
        // Copy only commands the user has explicitly allowed to run on this device.
        const trusted = !h.proxy || (await call<{ proxy: boolean }>("local_permissions", { id: h.id })).proxy
        if (!trusted) {
          setFeedback({ label: t("Review and allow the proxy command in Edit Server first."), failed: true })
          return
        }
        const command = rule ? forwardCommand(rule, h, trusted, mode) : sshCommand(h, trusted)
        if (!command) {
          setFeedback({ label: t("This configuration cannot be copied as an SSH command."), failed: true })
          return
        }
        commands.push(command)
      }
      if (commands.length) await copy(commands.join("\n"))
    } catch {
      setFeedback({ label: t("Could not check proxy permissions."), failed: true })
    }
  }

  return {
    copy,
    copySSH,
    notice:
      feedback &&
      createPortal(
        <div role="status" className="notice managementNotice">
          {feedback.label}
        </div>,
        document.body,
      ),
  }
}

export function useHostSelection(hosts: Host[], { act, selected, select }: HostSelection) {
  const clipboard = useCopy()
  const menu = useMenu()
  const anchor = useRef("")
  const selection = new Set(selected)
  const chosen = hosts.filter((h) => selection.has(h.id))
  const multiple = chosen.length > 1
  function pick(id: string, e: React.MouseEvent | React.KeyboardEvent, from?: string) {
    e.stopPropagation()
    if (!from && (e.metaKey || e.ctrlKey)) {
      anchor.current = id
      select(selected.includes(id) ? selected.filter((v) => v !== id) : [...selected, id])
    } else if (e.shiftKey && (chosen.length || from)) {
      if (!selection.has(anchor.current)) anchor.current = from ?? chosen[0].id
      select(
        selectedRange(
          hosts.map((h) => h.id),
          anchor.current,
          id,
        ),
      )
    } else {
      anchor.current = id
      select([id])
    }
  }

  function context(h: Host, e: MenuEvent) {
    e.preventDefault()
    if (multiple && selection.has(h.id)) menu.show(e, h.id)
    else {
      if (!selection.has(h.id)) {
        anchor.current = h.id
        select([h.id])
      }
      act.more(h, e)
    }
  }

  const entries: MenuAction[] = [
    ...(chosen.every((h) => protocolsForCategory(h, "terminal").length)
      ? [{ label: t("Open Terminals"), icon: Terminal, run: () => act.openMany(chosen) }] : []),
    {
      label: t("Copy Addresses"),
      icon: Copy,
      run: () => void clipboard.copy(chosen.map((h) => h.address).join("\n")),
    },
    ...(chosen.every((h) => protocolsForCategory(h, "monitor").length)
      ? [{
          label: t("Copy SSH Commands"),
          icon: CodeXml,
          run: () => void clipboard.copySSH(chosen.map((h) => hostForProtocol(h, "ssh"))),
        }]
      : []),
    { label: t("Delete"), danger: true, icon: Trash2, run: () => act.removeMany(chosen) },
    { label: t("Deselect All"), icon: X, run: () => select([]) },
  ]
  const strip = multiple && (
    <div className="managementSelection" onClick={(e) => e.stopPropagation()}>
      <small>{t("{count} selected").replace("{count}", String(chosen.length))}</small>
      {entries.map(({ label, icon: Icon, run, danger }, i) => (
        <button
          key={label}
          className={i === 0 ? "border" : danger ? "icon danger" : "icon"}
          title={label}
          aria-label={label}
          onClick={run}
        >
          {Icon && <Icon />}
          {i === 0 && <span>{label}</span>}
        </button>
      ))}
    </div>
  )
  return {
    pick,
    context,
    selection,
    strip,
    overlay: (
      <>
        {clipboard.notice}
        {multiple && menu.render(entries.map((entry) => ({
          ...entry,
          label: entry.icon === X ? entry.label : entry.label + " (" + chosen.length + ")",
        })))}
      </>
    ),
  }
}

export function ServerChoices({
  hosts,
  selected,
  setSelected,
  disabled = false,
  requireLogin = false,
  terminal = false,
}: {
  hosts: Host[]
  selected: Set<string>
  setSelected: (next: Set<string>) => void
  disabled?: boolean
  requireLogin?: boolean
  terminal?: boolean
}) {
  const [query, setQuery] = useState("")
  const { redact } = usePreferences()
  const [scope, setScope] = useState<string>()
  const visible = hosts.filter((h) => (h.group || "") === scope && (redact === "none"
    ? matchesHost(h, query) : displayName(h, redact).toLowerCase().includes(query.trim().toLowerCase()))).sort(sortByName)
  const eligible = requireLogin ? visible.filter((h) => h.auth !== "pending") : visible
  const all = eligible.length > 0 && eligible.every((h) => selected.has(h.id))
  return (
    <div className="managementPicker">
      <GroupSelect hosts={hosts} value={scope} disabled={disabled} change={(g) => { setScope(g); setQuery("") }} />
      <div className="inline">
        <div className="search">
          <Search />
          <input
            type="search"
            disabled={scope === undefined}
            placeholder={t("Search servers")}
            aria-label={t("Search servers")}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </div>
        <button
          type="button"
          className="border"
          disabled={disabled || !eligible.length}
          onClick={() => setSelected(toggleVisible(selected, eligible))}
        >
          {t(all ? "Deselect All" : "Select All")}
        </button>
      </div>
      <div className={"managementChoices" + (terminal ? " terminalChoices" : "")}>
        {!visible.length && <p className="muted">{t(scope === undefined ? "Choose a group" : "No matches")}</p>}
        {visible.map((h) => (
          <label key={h.id} className={selected.has(h.id) ? "chosen" : ""}>
            <input
              type="checkbox"
              disabled={disabled || (requireLogin && h.auth === "pending")}
              checked={selected.has(h.id)}
              onChange={() => setSelected(toggleVisible(selected, [h]))}
            />
            {terminal && <Check className="terminalCheck" aria-hidden="true" />}
            <span className="grow">
              <span>{displayName(h, redact)} <Environment id={h.id} /></span>
              <small>{redact === "none" ? hostPort(h.address, h.port) : displayAddress(h, redact)}</small>
            </span>
            {(terminal || requireLogin) && h.auth === "pending" && <small>{t("Set up login")}</small>}
            {redact === "none" && h.group && <span className="managementTag">{h.group}</span>}
          </label>
        ))}
      </div>
    </div>
  )
}

export function TerminalPicker({
  hosts,
  openMany,
  close,
}: {
  hosts: Host[]
  openMany: ServerActions["openMany"]
  close: () => void
}) {
  const [selected, setSelected] = useState(new Set<string>())
  const available = hosts.filter((h) => protocolsForCategory(h, "terminal").length)
  const chosen = available.filter((h) => selected.has(h.id))
  return (
    <Modal title={t("Open Terminals")} wide close={close}>
      <ServerChoices hosts={available} selected={selected} setSelected={setSelected} terminal />
      <footer>
        <span className="grow">{t("{count} selected").replace("{count}", String(chosen.length))}</span>
        <button className="border" onClick={close}>
          {t("Cancel")}
        </button>
        <button
          className="primary"
          disabled={!chosen.length}
          onClick={() => {
            close()
            openMany(chosen)
          }}
        >
          {t("Open")}
        </button>
      </footer>
    </Modal>
  )
}

export function ServerToolbar({ hosts, openMany }: { hosts: Host[]; openMany: ServerActions["openMany"] }) {
  const { redact } = usePreferences()
  const [picking, setPicking] = useState(false)
  const menu = useMenu()
  const options = [
    ["none", "Show All Details"],
    ["sensitive", "Hide Addresses"],
    ["all", "Hide Names & Addresses"],
  ] as const
  return (
    <>
      <button
        className="icon"
        title={t("Hide server details for screen sharing")}
        aria-label={t("Hide Details")}
        aria-haspopup="menu"
        aria-expanded={menu.id != null}
        onClick={(e) => menu.show(e)}
      >
        {redact === "none" ? <Eye /> : <EyeOff className="accent" />}
      </button>
      {menu.render(
        options.map(([mode, title]) => ({
          label: t(title),
          checked: mode === redact,
          run: () => setPreference("redact", mode),
        })),
      )}
      <button
        className="icon"
        title={t("Open Terminals")}
        disabled={!hosts.length}
        onClick={() => setPicking(true)}
      >
        <Layers />
      </button>
      {picking &&
        createPortal(
          <TerminalPicker hosts={hosts} openMany={openMany} close={() => setPicking(false)} />,
          document.body,
        )}
    </>
  )
}

export function ForwardToolbar({
  rules,
  active,
  toggle,
  stopAll,
}: {
  rules: Forward[]
  active: Record<string, string>
  toggle: (rule: Forward) => void
  stopAll?: () => void
}) {
  const running = rules.filter((rule) => active[rule.id])
  return (
    <button
      className="icon"
      title={t("Stop All")}
      disabled={!Object.values(active).some(Boolean)}
      onClick={() => (stopAll ? stopAll() : running.forEach(toggle))}
    >
      <CircleStop />
    </button>
  )
}
