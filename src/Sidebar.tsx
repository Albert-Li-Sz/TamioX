import { useEffect, useLayoutEffect, useRef, useState, type MouseEvent } from "react"
import {
  Activity,
  CopyPlus,
  Folder,
  House,
  PanelLeft,
  Plus,
  RotateCw,
  Settings,
  SquareTerminal,
  X,
} from "lucide-react"
import { t } from "./api"
import { icons, labels } from "./Management"
import { useMenu, type MenuAction } from "./ManagementControls"
import { selectedRange } from "./managementModel"
import { type Catalog, countryFlag, type Kind } from "./model"
import { displayName, usePreferences } from "./preferences"
import {
  kindsMap,
  lastSession,
  selectedSessions,
  selectionRows,
  type Owner,
  type SessionState,
} from "./sessionModel"
import { UpdateNotice } from "./Updates"
import type { Shell } from "./Terminal"

interface Props {
  catalog: Catalog
  page: string
  go: (to: string) => void
  groups: Owner[]
  recent: string[]
  titles: Record<string, string>
  states: Record<string, SessionState>
  canReconnect?: (shell: Shell) => boolean
  toggle: () => void
  selectTool: (owner: Owner, tool: "terminal" | "files" | "monitor") => void
  close: (ids: string[]) => void
  duplicate: (owner: Owner, route?: string) => void
  local: () => void
  updates: () => void
}

export function Sidebar({
  catalog,
  page,
  go,
  groups,
  recent,
  titles,
  states,
  canReconnect,
  toggle,
  selectTool,
  close,
  duplicate,
  local,
  updates,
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
          label: t("Close Selected Sessions") + " · " + chosen.length,
          icon: X,
          danger: true,
          run: () => close(chosen),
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
        actions.push(
          { label: t("Terminal"), icon: SquareTerminal, run: () => selectTool(owner, "terminal") },
          { label: t("Files"), icon: Folder, run: () => selectTool(owner, "files") },
          { label: t("Monitor"), icon: Activity, run: () => selectTool(owner, "monitor") },
        )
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
    if (owner.host)
      return [redact === "none" ? countryFlag(owner.host.name) : "", displayName(owner.host)]
        .filter(Boolean)
        .join(" ")
    const shell = owner.routes[0]?.shell
    return shell && !shell.host ? t("Local Terminal") : t("Server unavailable")
  }
  function sessionTitle(owner: Owner, id: string) {
    const terms = owner.routes.filter((r) => r.shell)
    const shell = terms.find((r) => r.id === id)?.shell
    const tool = shell?.container?.mode === "logs" ? t("Logs") : t("Terminal")
    return tool + " " + (terms.findIndex((r) => r.id === id) + 1)
  }
  return (
    <nav className="appSidebar" aria-label={t("Navigation")}>
      <div className="navTop" data-tauri-drag-region="">
        <button title={t("Toggle Sidebar")} className="icon" onClick={toggle}>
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
            close(chosen)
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
          const name = route
            ? dynamic && dynamic.length <= 32
              ? dynamic
              : sessionTitle(owner, route.id)
            : title(owner)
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
                selected ? "chosen" : "",
                route ? "child" : "",
                closed ? "ended" : "",
              ].join(" ")}
              onContextMenu={(e) => {
                if (!offerMany(key)) deselect()
                menu.show(e, key)
              }}
            >
              <button onClick={(e) => pick(key, e, id)} aria-pressed={selected} title={dynamic || undefined}>
                {route && <SquareTerminal />}
                <bdi>{name}</bdi>
                {!route && (
                  <span className="tools">
                    {owner.routes.some((r) => r.shell) && <SquareTerminal aria-label={t("Terminal")} />}
                    {owner.routes.some((r) => r.tool === "files") && <Folder aria-label={t("Files")} />}
                    {owner.routes.some((r) => r.tool === "monitor") && <Activity aria-label={t("Monitor")} />}
                  </span>
                )}
              </button>
              <button
                className="icon closeSession"
                title={t(offerMany(key) ? "Close Selected Sessions" : "Close Session")}
                onClick={() => close(offerMany(key) ? chosen : ids)}
              >
                <X />
              </button>
            </div>
          )
        })}
        {menu.render(actions)}
      </div>
      <UpdateNotice onOpen={updates} />
      <button className={page === "settings" ? "chosen" : ""} onClick={() => go("settings")}>
        <Settings />
        {t("Settings")}
      </button>
    </nav>
  )
}
