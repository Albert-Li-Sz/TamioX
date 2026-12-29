import {
  Activity,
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
import { kinds, Modal } from "./Editor"
import { ForwardToolbar, ServerToolbar, labels } from "./Home"
import type { ServerActions } from "./ManagementControls"
import type { Catalog, Forward, Host, Kind } from "./model"
import { displayName } from "./preferences"
import type { Owner, RouteKind } from "./sessionModel"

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
  selectTool: (owner: Owner, tool: RouteKind) => void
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
  enter: () => void
}

export function WorkspaceToolbar({
  page,
  sidebar,
  reveal,
  catalog,
  owner,
  canDuplicate,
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
  enter,
}: Props) {
  const route = owner?.routes.find((r) => r.id === page)
  const host = owner?.host
  return (
    <header data-tauri-drag-region="" className="workspaceToolbar">
      {!sidebar && (
        <button title={t("Toggle Sidebar")} className="icon reveal" onClick={reveal}>
          <PanelLeft />
        </button>
      )}
      {groups.length > 0 && (
        <div className="groups segments">
          {["", ...groups].map((g) => (
            <button key={g} className={group === g ? "active" : ""} onClick={() => groupBy(g)}>
              {g || t("All")}
            </button>
          ))}
        </div>
      )}
      <span data-tauri-drag-region="" className="grow" />
      {owner ? (
        <>
          <strong>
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
            <div className="segments">
              {(["terminal", "files", "monitor"] as const).map((tool) => (
                <button
                  key={tool}
                  className={route?.tool === tool ? "active" : ""}
                  onClick={() => selectTool(owner, tool)}
                >
                  {t(tool === "terminal" ? "Terminal" : tool === "files" ? "Files" : "Monitor")}
                </button>
              ))}
            </div>
          )}
          <span className="grow" data-tauri-drag-region="" />
          {host && (
            <button className="icon" title={pinLabel(host)} onClick={() => pin(host)}>
              {host.pinned ? <PinOff /> : <Pin />}
            </button>
          )}
          <button
            className="icon"
            disabled={!canDuplicate}
            title={t("Duplicate Terminal")}
            onClick={() => duplicate(owner, page)}
          >
            <CopyPlus />
          </button>
          <button className="icon" title={t("Close Session")} onClick={() => close(page)}>
            <X />
          </button>
        </>
      ) : (
        <>
          {page === "host" && (
            <>
              <ServerToolbar hosts={catalog.hosts} openMany={openMany} />
              <button className="icon" title={t("Import from Tamio or SSH Config")} onClick={showImport}>
                <FileInput />
              </button>
            </>
          )}
          {page === "forward" && (
            <ForwardToolbar rules={catalog.forwards} active={active} toggle={toggle} stopAll={stopAll} />
          )}
          <button className="primary new" onClick={create} title={t("New " + kinds[kind])}>
            <Plus />
            {t("New")}
          </button>
          <div className="search">
            <Search />
            <input
              id="search"
              value={search}
              autoComplete="off"
              placeholder={t("Search " + labels[kind].toLowerCase())}
              onChange={(e) => changeSearch(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.nativeEvent.isComposing) enter()
              }}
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
  const run = (fn: () => void) => () => {
    close()
    fn()
  }
  return (
    <Modal title={displayName(host)} close={close}>
      <div className="menu">
        <button onClick={run(() => (existing ? go(existing) : act.open(host)))}>
          <SquareTerminal />
          {t("Open Terminal")}
        </button>
        {existing && (
          <button onClick={run(newTerminal)}>
            <Plus />
            {t("New Terminal")}
          </button>
        )}
        <button onClick={run(() => act.files(host))}>
          <Folder />
          {t("Files")}
        </button>
        <button onClick={run(() => act.monitor(host))}>
          <Activity />
          {t("Monitor")}
        </button>
        <button onClick={run(() => pin(host))}>
          {host.pinned ? <PinOff /> : <Pin />}
          {pinLabel(host)}
        </button>
        <button onClick={run(() => copy(host.address))}>
          <Copy />
          {t("Copy Address")}
        </button>
        <button onClick={run(() => copySSH([host]))}>
          <Terminal />
          {t("Copy SSH Command")}
        </button>
        <button onClick={run(duplicate)}>
          <CopyPlus />
          {t("Duplicate")}
        </button>
        <button onClick={run(change)}>
          <Pencil />
          {t("Edit")}
        </button>
        {forget && (
          <button onClick={run(forget)}>
            <KeyRound />
            {t("Forget Host Key…")}
          </button>
        )}
        <button className="danger" onClick={run(remove)}>
          <Trash2 />
          {t("Delete")}
        </button>
      </div>
    </Modal>
  )
}
