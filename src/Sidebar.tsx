import { useEffect, useLayoutEffect, useRef, useState, type MouseEvent } from "react"
import {
  Activity,
  Command,
  CopyPlus,
  Folder,
  House,
  LockKeyhole,
  Monitor,
  PanelLeft,
  Plus,
  RotateCw,
  Settings,
  ShieldCheck,
  SquareTerminal,
  X,
} from "lucide-react"
import { t } from "./api"
import { icons, labels } from "./Management"
import { useMenu, type MenuAction } from "./ManagementControls"
import { selectedRange } from "./managementModel"
import { categoriesFor, protocolLabel, protocolsForCategory, type Catalog, type Kind, type Protocol } from "./model"
import { displayName, usePreferences } from "./preferences"
import {
  kindsMap,
  lastSession,
  selectedSessions,
  selectionRows,
  type Owner,
} from "./sessionModel"
import type { SessionStore } from "./sessionState"
import { UpdateNotice } from "./Updates"
import type { Shell } from "./Terminal"

interface Props {
  failed: boolean
  collapsed: boolean
  catalog: Catalog
  page: string
  go: (to: string) => void
  groups: Owner[]
  session: Pick<SessionStore, "recent" | "titles" | "states">
  canReconnect?: (shell: Shell) => boolean
  toggle: () => void
  selectTool: (owner: Owner, tool: "terminal" | "files" | "desktop" | "monitor", protocol?: Protocol) => void
  close: (ids: string[], selectedRows?: number) => void
  duplicate: (owner: Owner, route?: string) => void
  local: () => void
  palette: () => void
  updates: () => void
}

export function Sidebar({
  failed,
  collapsed,
  catalog,
  page,
  go,
  groups,
  session: { recent, titles, states },
  canReconnect,
  toggle,
  selectTool,
  close,
  duplicate,
  local,
  updates,
  palette,
}: Props) {
  const { redact } = usePreferences()
  const rows = selectionRows(groups)
  const [selection, setPicked] = useState<string[]>([])
  const live = new Set(rows.map(({ key }) => key))
  const picked = selection.filter((key) => live.has(key))
  const anchor = useRef("")
  const current = useRef<HTMLDivElement>(null)
  const currentKey =
    rows.find((row) => row.route?.id === page)?.key ?? rows.find((row) => row.ids.includes(page))?.key
  useLayoutEffect(() => {
    current.current?.scrollIntoView({ block: "nearest", inline: "nearest" })
  }, [page, currentKey])
  useEffect(() => {
    if (selection.length !== picked.length) setPicked(picked)
    if (!live.has(anchor.current)) anchor.current = ""
  }, [groups])
  function deselect() {
    setPicked([])
    anchor.current = ""
  }
  function permitted(shell: Shell, owner: Owner) {
    return (
      !shell.host ||
      (owner.host?.id === shell.host && shell.binding?.host === shell.host && canReconnect?.(shell) === true)
    )
  }
  const menu = useMenu()
  const target = rows.find((row) => row.key === menu.id)
  const chosen = selectedSessions(groups, picked)
  const offerMany = (key: string) => picked.includes(key) && picked.length > 1 && chosen.length > 1
  const actions: MenuAction[] = []
  if (target) {
    const { key, owner, route, ids } = target
    if (offerMany(key)) {
      actions.push(
        {
          label: t("Close Selected Sessions") + " · " + picked.length,
          icon: X,
          danger: true,
          run: () => close(chosen, picked.length),
        },
        { label: t("Deselect All"), run: deselect },
      )
    } else {
      const terminals = owner.routes.filter((entry) => entry.shell)
      if (terminals.length) {
        const source = route?.shell ?? terminals[0].shell
        actions.push({
          label: t("Duplicate Terminal"),
          icon: CopyPlus,
          disabled: !source || !permitted(source, owner),
          run: () => duplicate(owner, source?.id),
        })
      }
      if (!route && owner.host) {
        for (const category of categoriesFor(owner.host)) {
          const choices = protocolsForCategory(owner.host, category)
          const icon = category === "terminal" ? SquareTerminal : category === "files" ? Folder : category === "desktop" ? Monitor : Activity
          const label = category === "terminal" ? "Terminal" : category === "files" ? "Files" : category === "desktop" ? "Desktop" : "Monitor"
          for (const protocol of choices) {
            actions.push({
              label: choices.length > 1 ? `${t(label)} · ${protocolLabel(protocol, category)}` : t(label),
              icon,
              run: () => selectTool(owner, category, protocol),
            })
          }
        }
      }
      for (const entry of route ? [route] : owner.routes) {
        const { shell, id } = entry
        const number = !route && terminals.length > 1 ? " " + (terminals.indexOf(entry) + 1) : ""
        if (shell && states[id] === "ended") {
          const allowed = permitted(shell, owner)
          actions.push({
            label: route ? t("Reconnect") : t("Reconnect Terminal") + number,
            icon: RotateCw,
            disabled: !allowed,
            title: allowed ? undefined : t("The saved connection has changed. Open a new terminal."),
            run: () => window.dispatchEvent(new CustomEvent("terminal-reconnect", { detail: id })),
          })
        }
        const label = shell
          ? t("Close Terminal") + number
          : entry.tool === "files"
            ? t("Close Files")
            : entry.tool === "desktop"
              ? t("Close Desktop")
            : t("Close Monitor")
        actions.push({ label, icon: X, run: () => close([id]) })
      }
      if (ids.length > 1)
        actions.push({ label: t("Close All Sessions"), icon: X, danger: true, run: () => close(ids) })
    }
  }
  function pick(key: string, e: MouseEvent, id?: string) {
    if (e.metaKey || e.ctrlKey) {
      const previous = !picked.length && currentKey && currentKey !== key ? [currentKey] : picked
      anchor.current = key
      setPicked(previous.includes(key) ? previous.filter((i) => i !== key) : [...previous, key])
    } else if (e.shiftKey) {
      anchor.current ||= currentKey || key
      setPicked(selectedRange([...live], anchor.current, key))
    } else if (id) {
      anchor.current = key
      setPicked([])
      go(id)
    }
  }
  useEffect(deselect, [page])
  function title(owner: Owner) {
    if (owner.host) return displayName(owner.host)
    const shell = owner.routes[0]?.shell
    return shell && !shell.host ? t("Local Terminal") : t("Server unavailable")
  }
  function sessionTitle(owner: Owner, id: string) {
    const terms = owner.routes.filter((r) => r.shell)
    const route = owner.routes.find((r) => r.id === id)
    if (!route) return t("Server unavailable")
    if (route.shell) {
      const tool = route.shell.container?.mode === "logs" ? t("Logs") : t("Terminal")
      return tool + " " + (terms.findIndex((r) => r.id === id) + 1)
    }
    const label = t(route.tool === "files" ? "Files" : route.tool === "desktop" ? "Desktop" : "Monitor")
    return route.protocol ? `${label} · ${t(protocolLabel(route.protocol, route.tool))}` : label
  }
  return (
    <nav inert={collapsed} className="appSidebar" aria-label={t("Navigation")}>
      <div className="navTop" data-tauri-drag-region="">
        <button
          title={t("Toggle Sidebar") + (navigator.platform.startsWith("Mac") ? " · ⌃⌘S" : " · Ctrl+Shift+S")}
          className="icon"
          onClick={toggle}
        >
          <PanelLeft />
        </button>
        <button title={t("New Local Terminal")} className="icon newLocal" onClick={local}>
          <SquareTerminal />
        </button>
      </div>
      <div
        className="navScroll"
        onKeyDown={(e) => {
          if (e.key === "Escape") deselect()
          if ((e.key === "Delete" || e.key === "Backspace") && chosen.length) {
            e.preventDefault()
            e.stopPropagation()
            close(chosen, picked.length)
          }
        }}
      >
        <button className={page === "home" ? "chosen" : ""} onClick={() => go("home")}>
          <House />
          {t("Home")}
        </button>
        <h3>{t("Manage")}</h3>
        {(Object.keys(kindsMap) as Kind[]).map((k) => {
          const Icon = icons[k],
            count = catalog[kindsMap[k]].length
          return (
            <button key={k} className={page === k ? "chosen" : ""} onClick={() => go(k)}>
              <Icon />
              {t(labels[k])}
              {count > 0 && <small>{count}</small>}
            </button>
          )
        })}
        <button className={page === "audit" ? "chosen" : ""} onClick={() => go("audit")}>
          <ShieldCheck />
          {t("MCP Audit")}
        </button>
        <button onClick={palette}><Command />{t("Command palette")}</button>
        {rows.length > 0 && (
          <h3>
            {t("Sessions")}
            <button title={t("New Local Terminal")} className="icon" onClick={local}>
              <Plus />
            </button>
          </h3>
        )}
        {rows.map(({ owner, key, route, ids }) => {
          const id = route?.id ?? lastSession(owner, recent)
          const isCurrent = key === currentKey
          const dynamic =
            route?.shell && redact === "none" && permitted(route.shell, owner) ? titles[route.id] : undefined
          // A shell controls its OSC title. Long titles belong in a tooltip so
          // one program cannot push every other session out of the sidebar.
          const name = route ? sessionTitle(owner, route.id) : title(owner)
          const tools = Array.from(
            new Set(
              owner.routes.map(({ tool }) =>
                t(
                  tool === "terminal"
                    ? "Terminal"
                    : tool === "files"
                      ? "Files"
                      : tool === "desktop"
                        ? "Desktop"
                        : "Monitor",
                ),
              ),
            ),
          )
          const selected = picked.length ? picked.includes(key) : isCurrent
          const closed = route
            ? states[route.id] === "ended"
            : owner.routes.every((r) => states[r.id] === "ended")
          return (
            <div
              key={key}
              ref={isCurrent ? current : undefined}
              className={[
                "session",
                isCurrent ? "chosen" : "",
                selected && picked.length ? "multi" : "",
                route ? "child" : "",
                closed ? "ended" : "",
              ].join(" ")}
              onContextMenu={(e) => {
                if (!offerMany(key)) deselect()
                menu.show(e, key)
              }}
            >
              <button
                onClick={(e) => pick(key, e, id)}
                aria-pressed={selected}
                title={route ? dynamic : [name, ...tools].join(" · ")}
              >
                {route && <span className="sessionDot" />}
                <bdi>{name}</bdi>
                {!route && owner.host && (
                  <span className="tools">
                    {owner.routes.some((r) => r.shell) && <SquareTerminal aria-label={t("Terminal")} />}
                    {owner.routes.some((r) => r.tool === "files") && <Folder aria-label={t("Files")} />}
                    {owner.routes.some((r) => r.tool === "desktop") && <Monitor aria-label={t("Desktop")} />}
                    {owner.routes.some((r) => r.tool === "monitor") && <Activity aria-label={t("Monitor")} />}
                  </span>
                )}
              </button>
              <button
                className="icon closeSession"
                title={t("Close Session") + " · " + name}
                onClick={() => close(ids)}
              >
                <X />
              </button>
            </div>
          )
        })}
        {menu.render(actions)}
      </div>
      {failed && (
        <aside className="sidebarWarning" role="status">
          <LockKeyhole />
          {t("Could not open the vault. Check system credential access, then retry or restore a backup.")}
        </aside>
      )}
      <UpdateNotice onOpen={updates} />
      <button
        title={t("Settings") + (navigator.platform.startsWith("Mac") ? " · ⌘," : " · Ctrl+,")}
        className={page === "settings" ? "chosen" : ""}
        onClick={() => go("settings")}
      >
        <Settings />
        {t("Settings")}
      </button>
    </nav>
  )
}
