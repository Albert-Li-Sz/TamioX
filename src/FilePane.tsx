import {
  Fragment,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type PointerEvent,
} from "react"
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  ArrowUp,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ClipboardPaste,
  Copy,
  CopyPlus,
  Download,
  Ellipsis,
  Eye,
  Folder,
  FolderOpen,
  FolderPlus,
  GripVertical,
  Laptop,
  LoaderCircle,
  Move,
  Pencil,
  RefreshCw,
  Search,
  Server,
  SquareTerminal,
  Trash2,
  Upload,
  X,
} from "lucide-react"
import { call, t } from "./api"
import { countryFlag, endpoint, type Host, type Identity } from "./model"
import { displayName, setPreference, usePreferences } from "./preferences"
import { copyFilePaths, openLocal, revealLocal } from "./fileNative"
import {
  accountChanged,
  child,
  crumbs,
  emptyHistory,
  listedFolder,
  loginOptions,
  sameFolder,
  serverChanged,
  sessionRejected,
  terminalFolder,
  type TerminalDirectory,
  validLocation,
  type VerifiedTargets,
  visibleEntries,
  visited,
  type FileEntry,
  type FileLocation,
  type FileSource,
  type Listing,
  type SortKey,
} from "./fileOperations"
import { EditFiles, FileMenu, type FileAction, type FileEdit, type MenuPosition } from "./FileActions"
import { FileTable } from "./FileTable"
import {
  acceptSession,
  fileError,
  folderListeners,
  folderTitle,
  refreshFolder,
  rejectedSessions,
  revokeSession,
  type Rejected,
} from "./FileTransfers"

export type FilesProps = {
  host: string
  hosts: Host[]
  identities: Identity[]
  known: Record<string, string>
  enable: (host: Host, action: () => void) => void
  active: boolean
  openTerminal: (host: Host, path: string, account?: string) => void
  directories?: Record<string, TerminalDirectory>
}
export type PaneView = { host?: string | null; folder?: FileLocation }
export type TransferIntent =
  | {
      sources: FileSource[]
      to: FileLocation | "download" | "export"
      move?: boolean
      retry?: string
      exported?: boolean
    }
  | { paths: string[] | "paste" | "file" | "folder"; to: FileLocation }

type Props = FilesProps & {
  index: number
  targets: VerifiedTargets
  abortTransfer: () => void
  peer?: FileLocation
  follow?: TerminalDirectory
  viewChanged: (index: number, view: PaneView) => void
  prepare: (intent: TransferIntent) => void
  begin: (event: PointerEvent, sources: FileSource[]) => void
  highlight?: string
}

type PaneProps = Props & {
  connection?: FileLocation
  connect: (id: string, current?: FileLocation) => void
  reject: (reason?: string) => void
  warning?: string
}

export function FilePane(props: Props) {
  const { host, index, targets, hosts, enable } = props
  const [connection, setConnection] = useState<FileLocation | undefined>(() => {
    if (!index) return { host: null, path: "" }
    const binding = targets.get(host)
    return binding ? { host, path: "", binding } : undefined
  })
  const [warning, setWarning] = useState(index && !connection ? serverChanged : "")
  const [approved, setApproved] = useState<{
    id: string
    key: string
    username: string
    pin?: string
    login: string
  }>()
  const attempt = useRef(0)
  const invalid = connection && !validLocation(connection, targets, true)
  const reject = useCallback((reason = serverChanged) => {
    attempt.current++
    setApproved(undefined)
    setConnection(undefined)
    setWarning(reason)
  }, [])
  useLayoutEffect(() => {
    if (invalid) return reject()
    if (!approved) return
    // The trust dialog resolves asynchronously. Read the updated catalog here
    // and re-check what the user actually chose before making the first request.
    const binding = targets.get(approved.id)
    const next = hosts.find((item) => item.id === approved.id)
    if (
      !binding ||
      !next ||
      loginOptions(next) !== approved.login ||
      binding.endpoint !== approved.key ||
      binding.username !== approved.username ||
      (approved.pin && approved.pin !== binding.fingerprint)
    ) {
      reject()
      return
    }
    setConnection({ host: approved.id, path: "", binding })
    setApproved(undefined)
  }, [approved, invalid, hosts, targets, reject])
  useLayoutEffect(
    () => () => {
      attempt.current++
    },
    [],
  )
  function connect(id: string, current?: FileLocation) {
    const request = ++attempt.current
    props.abortTransfer()
    setWarning("")
    setApproved(undefined)
    setConnection(undefined)
    if (id === "disconnect") {
      if (current?.host)
        void call("browse", { location: current, action: "disconnect" }).catch((e) => {
          if (attempt.current === request) setWarning(String(e))
        })
      return
    }
    if (!id) {
      setConnection({ host: null, path: "" })
      return
    }
    const target = hosts.find((item) => item.id === id)
    if (!target) return reject()
    const choice = {
      id,
      key: endpoint(target),
      username: target.username,
      pin: targets.get(id)?.fingerprint,
      login: loginOptions(target),
    }
    enable(target, () => {
      if (request === attempt.current) setApproved(choice)
    })
  }
  // Remount before rendering anything from a revoked location. This drops
  // outstanding edit dialogs, selection, history, menus, and any late replies.
  const current = invalid ? undefined : connection
  const message = invalid ? serverChanged : warning
  const key = current
    ? current.host === null
      ? "local"
      : "remote-" + current.host
    : message
      ? "unavailable"
      : "off"
  return (
    <FileBrowser
      key={key}
      {...props}
      connection={current}
      connect={connect}
      reject={reject}
      warning={message}
    />
  )
}

function FileBrowser({
  host,
  hosts,
  targets,
  active,
  connection,
  connect,
  reject,
  warning,
  openTerminal,
  directories,
  index,
  peer,
  follow,
  viewChanged,
  prepare,
  begin,
  highlight,
}: PaneProps) {
  const { hiddenFiles, redact } = usePreferences()
  const source = connection?.host
  const [view, setView] = useState<{ listing: Listing; folder: FileLocation }>()
  const { listing, folder } = view ?? {}
  const [history, setHistory] = useState(emptyHistory)
  const [filter, setFilter] = useState("")
  const [selected, choose] = useState(new Set<string>())
  const [sort, setSort] = useState<SortKey>("name")
  const [ascending, setAscending] = useState(true)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState(warning ?? "")
  const [menu, setMenu] = useState<MenuPosition>()
  const [edit, setEdit] = useState<FileEdit>()
  const [dirty, setDirty] = useState(false)
  const paneId = useId()
  const sequence = useRef(0)
  const serial = useRef<number | undefined>(undefined)
  const list = useRef<HTMLDivElement>(null)
  const trail = useRef<HTMLDivElement>(null)
  const search = useRef<HTMLInputElement>(null)
  const sourcePicker = useRef<HTMLSelectElement>(null)
  const server = hosts.find((item) => item.id === source)
  const title = source === undefined ? t("No server") : folderTitle(hosts, source)
  const entries = useMemo(
    () => visibleEntries(listing?.entries ?? [], filter, hiddenFiles, sort, ascending),
    [listing, filter, hiddenFiles, sort, ascending],
  )
  const chosen = useMemo(() => entries.filter((item) => selected.has(item.name)), [entries, selected])
  const terminal = source ? terminalFolder(folder, directories?.[source])?.path : undefined
  const report = useCallback((e: unknown) => setError(String(e)), [])
  const closeMenu = useCallback(() => {
    setMenu(undefined)
    list.current?.focus({ preventScroll: true })
  }, [])

  async function browse(
    location: FileLocation,
    options: {
      offset?: number
      edit?: FileEdit
      value?: string
    } = {},
  ) {
    const seq = ++sequence.current
    const { offset, edit: change, value } = options
    setBusy(true)
    setError("")
    setMenu(undefined)
    setDirty(false)
    try {
      const mutation = change
        ? {
            action: change.action,
            name: change.action === "mkdir" ? value : change.names[0],
            names: change.names,
            newName: value,
          }
        : {}
      const data = await call<Listing>("browse", { location, ...mutation })
      if (seq !== sequence.current) return
      setView({ listing: data, folder: listedFolder(location, data) })
      setHistory((old) => visited(old, data.path, offset))
      if (data.path !== folder?.path || change) choose(new Set())
      if (change) refreshFolder(location, paneId)
    } catch (e) {
      if (seq !== sequence.current) return
      if (sessionRejected(e)) {
        revokeSession(location)
        return reject(String(e))
      }
      report(e)
      // Some items in a batch deletion might already have been removed.
      if (change?.action === "remove") {
        try {
          const data = await call<Listing>("browse", { location })
          if (seq === sequence.current) setView({ listing: data, folder: listedFolder(location, data) })
        } catch (refreshError) {
          if (seq === sequence.current && sessionRejected(refreshError)) {
            revokeSession(location)
            reject(String(refreshError))
          }
        }
      }
    } finally {
      if (seq === sequence.current) setBusy(false)
    }
  }

  useLayoutEffect(() => {
    if (!connection) return
    const next = connection.host === host ? follow : undefined
    serial.current = next?.serial
    void browse(terminalFolder(connection, next) ?? connection)
    return () => {
      sequence.current++
    }
  }, [])
  useLayoutEffect(() => {
    if (!folder?.binding?.session) return
    // The initial connection can still be valid for another automatic login.
    // Retire its old listing before painting or accepting a late reply.
    if (!validLocation(folder, targets)) return reject(accountChanged)
    acceptSession(folder)
    const stop = (matches: Rejected, replacement?: FileLocation) => {
      if (!matches(folder)) return
      reject(
        replacement && replacement.binding?.account !== folder.binding?.account
          ? accountChanged
          : serverChanged,
      )
    }
    rejectedSessions.add(stop)
    return () => {
      rejectedSessions.delete(stop)
    }
  }, [folder?.binding?.session, targets, reject])
  useLayoutEffect(() => {
    viewChanged(index, { host: source, folder: busy ? undefined : folder })
  }, [viewChanged, index, source, folder, busy])
  useLayoutEffect(() => {
    if (trail.current) trail.current.scrollLeft = trail.current.scrollWidth
  }, [folder, active])
  useEffect(() => {
    if (!active) setMenu(undefined)
    else if (index === 1 && !document.querySelector("dialog[open]"))
      list.current?.focus({ preventScroll: true })
  }, [active, index])
  useEffect(() => {
    if (!folder || !follow || follow.serial === serial.current || busy || edit || menu || source !== host)
      return
    serial.current = follow.serial
    const next = terminalFolder(folder, follow)
    if (next && next.path !== folder.path) goto(next.path)
  }, [follow, source, host, folder, busy, edit, menu])
  useEffect(() => {
    if (chosen.length !== selected.size) choose(new Set(chosen.map((item) => item.name)))
  }, [chosen, selected.size])
  useEffect(() => {
    if (!folder) return
    const refresh = (target: FileLocation, origin?: string) => {
      if (origin !== paneId && sameFolder(folder, target)) setDirty(true)
    }
    folderListeners.add(refresh)
    return () => {
      folderListeners.delete(refresh)
    }
  }, [folder, paneId])
  useEffect(() => {
    if (!active || !folder || busy || !dirty || edit || menu) return
    const timer = window.setTimeout(() => void browse(folder), 140)
    return () => window.clearTimeout(timer)
  }, [active, folder, busy, dirty, edit, menu])

  function goto(path: string, offset = 0) {
    const current = folder ?? connection
    if (current && !busy) void browse({ ...current, path }, { offset })
  }
  function step(offset: number) {
    const path = history.paths[history.index + offset]
    if (path) goto(path, offset)
  }
  function open(item?: FileEntry) {
    if (!folder) return
    if (!item && listing?.parent) goto(listing.parent)
    else if (item?.dir) goto(child(folder, item.name))
    else if (item && folder.host === null) void openLocal(child(folder, item.name)).catch(report)
  }
  function request(action: FileEdit["action"]) {
    if (!connection || busy || (!folder && action !== "go")) return
    const names = chosen.map((item) => item.name)
    if ((action === "rename" && names.length !== 1) || (action === "remove" && !names.length)) return
    setEdit({ action, folder: folder ?? connection, names })
  }
  function confirm(value: string) {
    if (!edit) return
    setEdit(undefined)
    if (edit.action === "go") goto(value)
    else void browse(edit.folder, { edit, value })
  }
  function copyPaths(selection: FileEntry[]) {
    if (!folder) return
    const paths = selection.length ? selection.map((item) => child(folder, item.name)) : [folder.path]
    void copyFilePaths(paths.join("\n")).catch(report)
  }
  function send(to: TransferIntent["to"] | undefined, move = false) {
    if (!folder || !to || !chosen.length || busy) return
    prepare({ sources: chosen.map((entry) => ({ from: folder, entry })), to, move })
  }
  function shortcuts(event: KeyboardEvent) {
    const command = event.metaKey || event.ctrlKey
    const key = event.key.toLowerCase()
    if ((event.altKey && key === "arrowleft") || (command && key === "[")) step(-1)
    else if ((event.altKey && key === "arrowright") || (command && key === "]")) step(1)
    else if ((event.altKey || command) && key === "arrowup" && listing?.parent) goto(listing.parent)
    else if (command && key === "v" && folder) prepare({ paths: "paste", to: folder })
    else if (command && key === "c") copyPaths(chosen)
    else if (command && (key === "l" || (event.shiftKey && key === "g"))) request("go")
    else if (command && key === "f") search.current?.focus()
    else if (command && event.shiftKey && key === "n") request("mkdir")
    else if (command && event.shiftKey && key === ".") setPreference("hiddenFiles", !hiddenFiles)
    else if (key === "f5" || (command && key === "r")) goto(folder?.path ?? "")
    else if (key === "delete" || (key === "backspace" && command)) request("remove")
    else if (key === "f2") request("rename")
    else return
    event.preventDefault()
    event.stopPropagation()
  }

  const hasLinks = chosen.some((item) => item.link)
  const canSend = !!peer && !!folder && !!chosen.length && !busy && !hasLinks
  const peerLabel = peer ? folderTitle(hosts, peer.host) : ""
  function actions() {
    const items: FileAction[] = []
    const item = menu?.item
    const add = (
      key: string,
      icon: FileAction["icon"],
      run: FileAction["run"],
      extra: Partial<FileAction> = {},
    ) => {
      items.push({ label: t(key), icon, run, ...extra })
    }
    if (item && (item.dir || !source)) add("Open", <FolderOpen />, () => open(item))
    if (folder && !item) {
      add("New Folder…", <FolderPlus />, () => request("mkdir"))
      if (source) {
        add("Upload files…", <Upload />, () => prepare({ paths: "file", to: folder }))
        add("Upload folders…", <Folder />, () => prepare({ paths: "folder", to: folder }))
      }
      add("Paste files", <ClipboardPaste />, () => prepare({ paths: "paste", to: folder }))
    }
    if (chosen.length && folder) {
      if (peer) {
        add("Copy to", <CopyPlus />, () => send(peer), {
          label: t("Copy to") + " " + peerLabel + " (" + chosen.length + ")",
          disabled: !canSend,
          divider: !item,
        })
        if (source && source === peer.host && !sameFolder(folder, peer)) {
          add("Move to", <Move />, () => send(peer, true), {
            label: t("Move to") + " " + peer.path,
            disabled: !canSend,
          })
        }
      }
      if (source) {
        add("Download to…", <Download />, () => send("download"), { disabled: hasLinks })
        add("Prepare for drag out", <GripVertical />, () => send("export"), { disabled: hasLinks })
      }
      if (chosen.length === 1) add("Rename…", <Pencil />, () => request("rename"), { divider: true })
      add("Copy selected paths", <Copy />, () => copyPaths(chosen))
      add(folder.host ? "Delete…" : "Move to Trash…", <Trash2 />, () => request("remove"), { danger: true })
    }
    if (!item) {
      add("Go to folder…", <FolderOpen />, () => request("go"), { divider: items.length > 0 })
      if (terminal) add("Go to Terminal’s Folder", <SquareTerminal />, () => goto(terminal))
      add("Refresh", <RefreshCw />, () => goto(folder?.path ?? ""))
      add("Show hidden files", <Eye />, () => setPreference("hiddenFiles", !hiddenFiles), {
        checked: hiddenFiles,
      })
      if (folder) add("Copy Path", <Copy />, () => copyPaths([]))
    }
    if (folder) {
      const path = item ? child(folder, item.name) : folder.path
      if (!source) add("Show in file manager", <FolderOpen />, () => void revealLocal(path).catch(report))
      else if (server && (!item || item.dir))
        add("Open Terminal Here", <SquareTerminal />, () => {
          if (/\p{Cc}/u.test(path)) report(t("This path contains control characters."))
          else openTerminal(server, path, folder.binding?.account)
        })
    }
    return items
  }
  return (
    <section
      className="fb-pane"
      data-fb-pane={index}
      data-hover={!!folder && highlight === folder.path}
      aria-label={title}
    >
      <div className="fb-head">
        <span className="fb-source-icon">{source === null ? <Laptop /> : <Server />}</span>
        <div className="fb-source" title={title}>
          <span>{title}</span>
          <ChevronDown />
          <select
            aria-label={t("Server")}
            ref={sourcePicker}
            value={source === undefined ? "disconnect" : (source ?? "")}
            onChange={(e) => connect(e.target.value, folder ?? connection)}
          >
            <option value="">{t("Local")}</option>
            {hosts.map((item) => {
              const name = displayName(item, redact)
              return (
                <option key={item.id} value={item.id}>
                  {[countryFlag(name), name].filter(Boolean).join(" ")}
                </option>
              )
            })}
            <option value="disconnect" disabled={source === undefined}>
              {t(source === undefined ? "No server" : "Disconnect")}
            </option>
          </select>
        </div>
        {busy && <LoaderCircle className="spin fb-loading" aria-label={t("Loading…")} />}
        <label className="fb-filter">
          <Search />
          <input
            ref={search}
            type="search"
            spellCheck={false}
            value={filter}
            placeholder={t("Filter")}
            aria-label={t("Filter")}
            disabled={source === undefined}
            onChange={(e) => setFilter(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                setFilter("")
                e.stopPropagation()
              }
              if (e.key === "Enter" || e.key === "ArrowDown") {
                list.current?.focus()
                e.preventDefault()
              }
            }}
          />
        </label>
        <button
          className="fb-actions"
          disabled={source === undefined || busy}
          aria-haspopup="menu"
          aria-expanded={!!menu}
          title={t("Actions")}
          aria-label={t("Actions")}
          onClick={(e) => {
            const { right, bottom } = e.currentTarget.getBoundingClientRect()
            setMenu({ x: right, y: bottom + 3 })
          }}
        >
          <span>{t("Actions")}</span>
          <ChevronDown />
          <Ellipsis />
        </button>
      </div>
      {source === undefined ? (
        <div className="fb-disconnected">
          <Server />
          <strong>{t("Connect to host")}</strong>
          <p>{t("Select a saved server or browse local files.")}</p>
          <button
            className="primary"
            onClick={() => {
              const element = sourcePicker.current!
              element.focus()
              if (typeof element.showPicker === "function") element.showPicker()
              else element.click()
            }}
          >
            {t("Select a server")}
          </button>
        </div>
      ) : (
        <>
          <div role="navigation" className="fb-nav" aria-label={t("Path")}>
            <button
              className="icon"
              title={t("Back")}
              aria-label={t("Back")}
              disabled={busy || history.index <= 0}
              onClick={() => step(-1)}
            >
              <ChevronLeft />
            </button>
            <button
              className="icon"
              title={t("Forward")}
              aria-label={t("Forward")}
              disabled={busy || history.index >= history.paths.length - 1}
              onClick={() => step(1)}
            >
              <ChevronRight />
            </button>
            <button
              className="icon fb-up"
              title={t("Up")}
              aria-label={t("Up")}
              disabled={busy || !listing?.parent}
              onClick={() => open()}
            >
              <ArrowUp />
            </button>
            <div
              ref={trail}
              className="fb-crumbs"
              onWheel={(e) => {
                if (!e.deltaX) e.currentTarget.scrollLeft += e.deltaY
              }}
            >
              {folder &&
                crumbs(folder).map(({ name, path }, i) => (
                  <Fragment key={path}>
                    {i > 0 && <ChevronRight />}
                    <button
                      disabled={busy}
                      title={path}
                      aria-current={path === folder.path ? "location" : undefined}
                      data-fb-folder={path}
                      data-hover={path === highlight}
                      onClick={() => goto(path)}
                    >
                      <Folder />
                      <bdi>{name}</bdi>
                    </button>
                  </Fragment>
                ))}
            </div>
            <button
              className="icon"
              title={t("Go to folder…")}
              aria-label={t("Go to folder…")}
              disabled={busy}
              onClick={() => request("go")}
            >
              <Pencil />
            </button>
            <button
              className="icon"
              title={t("Refresh")}
              aria-label={t("Refresh")}
              disabled={busy}
              onClick={() => goto(folder?.path ?? "")}
            >
              <RefreshCw />
            </button>
          </div>
          <FileTable
            list={list}
            folder={folder}
            parent={listing?.parent}
            busy={busy}
            filter={filter}
            entries={entries}
            selected={selected}
            choose={choose}
            highlight={highlight}
            sort={sort}
            ascending={ascending}
            sortBy={(key) => {
              setAscending(key === sort ? !ascending : true)
              setSort(key)
            }}
            begin={(event, items) => {
              if (folder)
                begin(
                  event,
                  items.map((entry) => ({ from: folder, entry })),
                )
            }}
            open={open}
            menu={(x, y, item) => setMenu({ x, y, item, context: true })}
            report={report}
            shortcuts={shortcuts}
          />
          {chosen.length > 0 && (
            <div className="fb-selection">
              <button
                className="icon"
                title={t("Rename")}
                aria-label={t("Rename")}
                disabled={busy || chosen.length !== 1}
                onClick={() => request("rename")}
              >
                <Pencil />
              </button>
              <button
                className="icon danger"
                title={t(source ? "Delete" : "Move to Trash")}
                aria-label={t(source ? "Delete" : "Move to Trash")}
                disabled={busy}
                onClick={() => request("remove")}
              >
                <Trash2 />
              </button>
              <small>
                {t("Selected")} · {chosen.length}
              </small>
              <span className="grow" />
              <button
                className="border"
                disabled={!canSend}
                title={
                  hasLinks
                    ? t("Symbolic links cannot be transferred")
                    : peer
                      ? t("Copy to") + " " + peerLabel + " · " + peer.path
                      : t("Transfer")
                }
                onClick={() => send(peer)}
              >
                {index === 1 && <ArrowLeft />}
                {t("Transfer")}
                {index === 0 && <ArrowRight />}
              </button>
            </div>
          )}
        </>
      )}
      {error && (
        <div className="fb-banner" role="alert">
          <AlertTriangle className="fb-warning" />
          <span className="grow">{fileError(error)}</span>
          <button className="icon" title={t("Close")} aria-label={t("Close")} onClick={() => setError("")}>
            <X />
          </button>
        </div>
      )}
      {active && menu && <FileMenu position={menu} actions={actions()} close={closeMenu} />}
      {active && edit && (
        <EditFiles edit={edit} title={title} submit={confirm} close={() => setEdit(undefined)} />
      )}
    </section>
  )
}
