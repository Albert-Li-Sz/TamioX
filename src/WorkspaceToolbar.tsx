import { useEffect, useLayoutEffect, useRef, useState } from "react"
import { createPortal } from "react-dom"
import {
  Activity,
  Columns2,
  Rows2,
  Maximize2,
  Monitor,
  KeyRound,
  Copy,
  CopyPlus,
  FileInput,
  Folder,
  PanelLeft,
  Pencil,
  Pin,
  PinOff,
  Plus,
  Search,
  SquareTerminal,
  Terminal,
  Trash2,
  X,
} from "lucide-react"
import { t } from "./api"
import { ForwardToolbar, ServerToolbar, SlidingSegments, labels } from "./Home"
import type { MenuAction, ServerActions, useMenu } from "./ManagementControls"
import {
  categoriesFor,
  hostForProtocol,
  kinds,
  protocolLabel,
  protocolsForCategory,
  type Catalog,
  type Forward,
  type Host,
  type Kind,
  type Protocol,
} from "./model"
import { displayName } from "./preferences"
import type { Owner, RouteKind, Split } from "./sessionModel"

function pinLabel(host: Host) {
  const mac = navigator.platform.startsWith("Mac")
  return host.pinned
    ? t(mac ? "Remove from Menu Bar" : "Remove from Tray")
    : t(mac ? "Show in Menu Bar" : "Pin to Tray")
}

interface Props {
  page: string
  sidebar: boolean
  reveal: () => void
  catalog: Catalog
  owner?: Owner
  canDuplicate: boolean
  split?: Split
  openSplit: () => void
  changeSplit: (split?: Split) => void
  selectTool: (owner: Owner, tool: RouteKind, protocol?: Protocol) => void
  duplicate: (owner: Owner, route?: string) => void
  close: (id: string) => void
  pin: (host: Host) => void
  kind: Kind
  groups: string[]
  group: string
  groupBy: (value: string) => void
  active: Record<string, string>
  stopAll: () => void
  toggle: (rule: Forward) => void
  openMany: ServerActions["openMany"]
  search: string
  changeSearch: (value: string) => void
  showImport: () => void
  create: () => void
}

export function WorkspaceToolbar({
  page,
  sidebar,
  reveal,
  catalog,
  owner,
  canDuplicate,
  split,
  openSplit,
  changeSplit,
  selectTool,
  duplicate,
  close,
  pin,
  kind,
  groups,
  group,
  groupBy,
  active,
  stopAll,
  toggle,
  openMany,
  search,
  changeSearch,
  showImport,
  create,
}: Props) {
  const route = owner?.routes.find((r) => r.id === page)
  const host = owner?.host
  const [chooser, setChooser] = useState<{ tool: RouteKind; trigger: HTMLButtonElement }>()
  const [menuPosition, setMenuPosition] = useState<{ left: number; top: number }>()
  const [recentProtocols, setRecentProtocols] = useState<Record<string, Protocol>>({})
  const chooserRef = useRef<HTMLDivElement>(null)
  const menuRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    setChooser(undefined)
  }, [page, host?.id])

  useLayoutEffect(() => {
    if (!chooser) {
      setMenuPosition(undefined)
      return
    }
    const updatePosition = () => {
      if (!chooser.trigger.isConnected) {
        setChooser(undefined)
        return
      }
      const rect = chooser.trigger.getBoundingClientRect()
      const menuWidth = menuRef.current?.offsetWidth ?? 144
      const left = Math.max(8, Math.min(rect.left, window.innerWidth - menuWidth - 8))
      const top = rect.bottom + 6
      setMenuPosition({ left, top })
    }
    updatePosition()
    window.addEventListener("resize", updatePosition)
    window.addEventListener("scroll", updatePosition, true)
    return () => {
      window.removeEventListener("resize", updatePosition)
      window.removeEventListener("scroll", updatePosition, true)
    }
  }, [chooser])

  useEffect(() => {
    if (!chooser) return
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node
      if (!chooserRef.current?.contains(target) && !menuRef.current?.contains(target)) {
        setChooser(undefined)
      }
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setChooser(undefined)
        chooser.trigger.focus()
      }
    }
    document.addEventListener("pointerdown", onPointerDown, true)
    document.addEventListener("keydown", onKeyDown, true)
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true)
      document.removeEventListener("keydown", onKeyDown, true)
    }
  }, [chooser])
  const chooseProtocol = (tool: RouteKind, protocol: Protocol) => {
    if (!owner) return
    const key = `${owner.host?.id ?? owner.id}:${tool}`
    setRecentProtocols((old) => ({ ...old, [key]: protocol }))
    localStorage.setItem(`recent-protocol:${key}`, protocol)
    setChooser(undefined)
    selectTool(owner, tool, protocol)
  }
  const activeMenuChoices = chooser && host ? protocolsForCategory(host, chooser.tool) : []
  const activeMenuKey = chooser && owner ? `${owner.host?.id ?? owner.id}:${chooser.tool}` : ""
  const activeMenuRemembered =
    activeMenuKey
      ? recentProtocols[activeMenuKey] ?? (localStorage.getItem(`recent-protocol:${activeMenuKey}`) as Protocol | null)
      : null
  return (
    <header data-tauri-drag-region="" className={owner ? "workspaceToolbar sessionBar" : "workspaceToolbar"}>
      {!sidebar && (
        <button
          title={t("Toggle Sidebar") + (navigator.platform.startsWith("Mac") ? " · ⌃⌘S" : " · Ctrl+Shift+S")}
          className="icon reveal"
          onClick={reveal}
        >
          <PanelLeft />
        </button>
      )}
      {groups.length > 0 && (
        <SlidingSegments className="groups">
          {["", ...groups].map((g) => (
            <button
              key={g}
              title={
                kind === "host"
                  ? t("{count} servers").replace(
                      "{count}",
                      String(g ? catalog.hosts.filter((h) => h.group === g).length : catalog.hosts.length),
                    )
                  : undefined
              }
              className={group === g ? "active" : ""}
              onClick={() => groupBy(g)}
            >
              {g || t("All")}
            </button>
          ))}
        </SlidingSegments>
      )}
      {!owner && <span data-tauri-drag-region="" className="grow" />}
      {owner ? (
        <>
          <div className="sessionHeading" data-tauri-drag-region="">
            <strong title={host && displayName(host)}>
              <bdi>
                {!canDuplicate
                  ? t("Server changed.")
                  : host
                    ? displayName(host)
                    : !owner.routes[0].shell || owner.routes[0].shell.host
                      ? t("Server unavailable")
                      : t("Local Terminal")}
              </bdi>
            </strong>
            {host && (
              <SlidingSegments containerRef={chooserRef}>
                {categoriesFor(host).map((tool) => {
                  const choices = protocolsForCategory(host, tool)
                  return (
                    <div className="protocolChooser" key={tool}>
                      <button
                        title={t(tool === "terminal" ? "Terminal" : tool === "files" ? "Files" : tool === "desktop" ? "Desktop" : "Monitor")}
                        className={route?.tool === tool ? "active" : ""}
                        aria-haspopup={choices.length > 1 ? "menu" : undefined}
                        aria-expanded={choices.length > 1 ? chooser?.tool === tool : undefined}
                        onClick={(event) => {
                          if (choices.length <= 1) chooseProtocol(tool, choices[0])
                          else {
                            const trigger = event.currentTarget
                            setChooser((old) => (old?.tool === tool ? undefined : { tool, trigger }))
                          }
                        }}
                      >
                        {t(tool === "terminal" ? "Terminal" : tool === "files" ? "Files" : tool === "desktop" ? "Desktop" : "Monitor")}
                      </button>
                    </div>
                  )
                })}
              </SlidingSegments>
            )}
            {chooser &&
              activeMenuChoices.length > 1 &&
              createPortal(
                <div
                  ref={menuRef}
                  className="protocolMenu"
                  role="menu"
                  style={{
                    left: menuPosition?.left ?? chooser.trigger.getBoundingClientRect().left,
                    top: menuPosition?.top ?? chooser.trigger.getBoundingClientRect().bottom + 6,
                  }}
                >
                  {activeMenuChoices.map((protocol) => (
                    <button
                      key={protocol}
                      role="menuitem"
                      className={activeMenuRemembered === protocol ? "chosen" : ""}
                      onClick={() => chooseProtocol(chooser.tool, protocol)}
                    >
                      {t(protocolLabel(protocol, chooser.tool))}
                    </button>
                  ))}
                </div>,
                document.body,
              )}
          </div>
          <div className="sessionCommands">
            {route?.tool === "terminal" && <span id="terminal-tools" />}
            {route?.shell && (split ? (
              <>
                <button className="icon" title={t(split.stacked ? "Place side by side" : "Stack vertically")}
                  onClick={() => changeSplit({ ...split, stacked: !split.stacked })}>
                  {split.stacked ? <Columns2 /> : <Rows2 />}
                </button>
                <button className="icon" title={t("Exit split view")} onClick={() => changeSplit()}>
                  <Maximize2 />
                </button>
              </>
            ) : (
              <button className="icon" title={t("Split terminal")} onClick={openSplit}><Columns2 /></button>
            ))}
            {host && route?.tool === "monitor" && (
              <button className="icon" title={pinLabel(host)} onClick={() => pin(host)}>
                {host.pinned ? <PinOff /> : <Pin />}
              </button>
            )}
            {route?.shell && (
              <button
                className="icon"
                disabled={!canDuplicate}
                title={t("Duplicate Terminal")}
                onClick={() => duplicate(owner, page)}
              >
                <CopyPlus />
              </button>
            )}
            <button className="icon" title={t("Close Session")} onClick={() => close(page)}>
              <X />
            </button>
          </div>
        </>
      ) : (
        <>
          {page === "host" && (
            <>
              <button className="icon" title={t("Import SSH Config")} onClick={showImport}>
                <FileInput />
              </button>
              <ServerToolbar hosts={catalog.hosts} openMany={openMany} />
            </>
          )}
          {page === "forward" && (
            <ForwardToolbar rules={catalog.forwards} active={active} toggle={toggle} stopAll={stopAll} />
          )}
          <button
            className="primary new"
            onClick={create}
            title={kind === "identity" ? t("New SSH Key") : t("New " + kinds[kind])}
          >
            <Plus />
            {page === "host" ? t("New Server") : t("New")}
          </button>
          <div className="search">
            <Search />
            <input
              id="search"
              value={search}
              autoComplete="off"
              placeholder={t("Search " + labels[kind].toLowerCase())}
              onChange={(e) => changeSearch(e.target.value)}
            />
            {search && (
              <button className="icon" title={t("Clear")} onClick={() => changeSearch("")}>
                <X />
              </button>
            )}
          </div>
        </>
      )}
    </header>
  )
}

export function HostActions({
  menu,
  host,
  act,
  close,
  copy,
  copySSH,
  pin,
  change,
  duplicate,
  remove,
  forget,
  existing,
  go,
  newTerminal,
}: {
  menu: ReturnType<typeof useMenu>
  forget?: () => void
  existing?: string
  go: (id: string) => void
  newTerminal: () => void
  host: Host
  act: ServerActions
  close: () => void
  copy: (address: string) => void
  copySSH: (hosts: Host[]) => void
  pin: (host: Host) => void
  change: () => void
  duplicate: () => void
  remove: () => void
}) {
  const entries: MenuAction[] = []
  const capabilities = categoriesFor(host)
  if (menu.contextual) {
    if (capabilities.includes("terminal")) entries.push({
      label: t("Open Terminal"),
      icon: SquareTerminal,
      run: () => (existing ? go(existing) : act.terminal(host)),
    })
    if (capabilities.includes("files")) entries.push({ label: t("Open Files"), icon: Folder, run: () => act.files(host) })
    if (capabilities.includes("desktop")) entries.push({ label: t("Enter desktop"), icon: Monitor, run: () => act.desktop(host) })
    if (capabilities.includes("monitor")) entries.push({ label: t("Open Monitor"), icon: Activity, run: () => act.monitor(host) })
  }
  if (capabilities.includes("terminal")) entries.push({ label: t("New Terminal"), icon: Plus, run: newTerminal })
  if (capabilities.includes("monitor") || host.pinned) {
    entries.push({ label: pinLabel(host), icon: host.pinned ? PinOff : Pin, run: () => pin(host) })
  }
  entries.push(
    { label: t("Edit…"), icon: Pencil, separator: entries.length > 0, run: change },
    { label: t("Duplicate"), icon: CopyPlus, run: duplicate },
    { label: t("Copy Address"), icon: Copy, run: () => copy(host.address) },
  )
  if (capabilities.includes("monitor")) {
    entries.push(
      { label: t("Copy SSH Command"), icon: Terminal, run: () => copySSH([hostForProtocol(host, "ssh")]) },
      { label: t("Forget Host Key…"), icon: KeyRound, disabled: !forget, run: () => forget?.() },
    )
  }
  entries.push({ label: t("Delete…"), danger: true, icon: Trash2, run: remove })
  return menu.render(entries, close)
}
