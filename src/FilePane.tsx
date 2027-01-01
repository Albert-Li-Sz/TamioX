import { Modal as TransferDialog } from "./EditorFrame"
import { RemoteText } from "./FileReview"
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
  ShieldCheck,
  X,
} from "lucide-react"
import { call, t } from "./api"
import { SourcePicker } from "./ServerPicker"
import { afterReadError, toggleHiddenShortcut, type DirectoryView } from "./filePaneModel"
import { endpoint, type Host, type Identity, type Protocol } from "./model"
import { setPreference, usePreferences } from "./preferences"
import { copyFilePaths, openLocal, revealLocal } from "./fileNative"
import {
  accountChanged,
  child,
  crumbs,
  emptyHistory,
  initialRemoteFolder,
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
  start?: { local?: string; remote?: string }
  onFolder?: (index: number, path: string) => void
  host: string
  protocol?: Protocol
  hosts: Host[]
  identities: Identity[]
  known: Record<string, string>
  enable: (host: Host, action: () => void) => void
  active: boolean
  openTerminal: (host: Host, path: string, account?: string) => void
  directories?: Record<string, TerminalDirectory>
}
export type PaneView = { host?: string | null; folder?: FileLocation; listing?: Listing }
export type TransferIntent =
  | {
      sources: FileSource[]
      to: FileLocation | "download" | "export"
      move?: boolean
      retry?: string[]
      resume?: boolean
      exported?: boolean
    }
  | { paths: string[] | "paste" | "file" | "folder" | "mixed"; to: FileLocation }

type Props = FilesProps & {
  index: number
  focus: boolean
  targets: VerifiedTargets
  abortTransfer: () => void
  compare?: () => void
  peer?: FileLocation
  follow?: TerminalDirectory
  viewChanged: (index: number, view: PaneView) => void
  prepare: (intent: TransferIntent) => void
  begin: (event: PointerEvent, sources: FileSource[]) => void
  highlight?: string
}

type PaneProps = Props & {
  table: ReturnType<typeof useTableLayout>
  initial: boolean
  connection?: FileLocation
  connect: (id: string, current?: FileLocation) => void
  reject: (reason?: string) => void
  warning?: string
}

function useTableLayout() {
  const [sort, setSort] = useState<SortKey>("name")
  const [ascending, setAscending] = useState(true)
  const [widths, setWidths] = useState<Partial<Record<SortKey, number>>>({})
  function sortBy(key: SortKey) {
    setAscending(key === sort ? !ascending : true)
    setSort(key)
  }
  return { sort, ascending, sortBy, widths, setWidths }
}

function SourceTitle({ title }: { title: string }) {
  const measure = useRef<HTMLElement>(null)
  const [compact, setCompact] = useState(false)
  useLayoutEffect(() => {
    const text = measure.current!
    const fit = () => {
      const line = parseFloat(getComputedStyle(text).lineHeight)
      setCompact(text.clientWidth > 0 && text.scrollHeight > 2 * line + 1)
    }
    fit()
    const observer = new ResizeObserver(fit)
    observer.observe(text)
    return () => observer.disconnect()
  }, [title])
  return (
    <div className="fb-source-label">
      <bdi aria-hidden ref={measure}>
        {title}
      </bdi>
      <span title={title} aria-label={title}>
        {compact ? t("Remote") : title}
      </span>
    </div>
  )
}

export function FilePane(props: Props) {
  const { host, index, targets, hosts, enable } = props
  const startPath = useCallback(
    (id: string) => {
      const target = hosts.find((item) => item.id === id)
      return target ? initialRemoteFolder(target) : ""
    },
    [hosts],
  )
  const table = useTableLayout()
  const [generation, restart] = useState(0)
  const [connection, setConnection] = useState<FileLocation | undefined>(() => {
    if (!index) return { host: null, path: props.start?.local || "" }
    const binding = targets.get(host)
    return binding ? { host, path: props.start?.remote || startPath(host), binding, protocol: binding.protocol ?? "ssh" } : undefined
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
    setConnection({ host: approved.id, path: startPath(approved.id), binding, protocol: binding.protocol ?? "ssh" })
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
    restart(request)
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
      protocol: target.protocol,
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
      key={key + ":" + generation}
      {...props}
      table={table}
      initial={generation === 0}
      connection={current}
      connect={connect}
      reject={reject}
      warning={message}
    />
  )
}

type SudoOffer = {
  token: string
  location: Extract<FileLocation, { host: string }>
  password: boolean
}

function releaseSudo(token: string) {
  void call("release_sudo", { token }).catch(() => {})
}

function FileBrowser({
  host,
  hosts,
  targets,
  active,
  focus,
  table,
  initial,
  abortTransfer,
  connection,
  connect,
  reject,
  warning,
  openTerminal,
  directories,
  index,
  peer,
  compare,
  follow,
  viewChanged,
  prepare,
  begin,
  highlight,
}: PaneProps) {
  const { hiddenFiles } = usePreferences()
  const source = connection?.host
  const [view, setView] = useState<DirectoryView>()
  const listing = view?.listing
  const folder = listing ? view?.folder : undefined
  const location = view?.folder ?? connection
  const [history, setHistory] = useState(emptyHistory)
  const [offer, setOffer] = useState<SudoOffer>()
  const sudo = useRef<string | undefined>(undefined)
  const previous = useRef<FileLocation | undefined>(undefined)
  const password = useRef<HTMLInputElement>(null)
  const [filter, setFilter] = useState("")
  const [selected, choose] = useState(new Set<string>())
  const { sort, ascending } = table
  const [picking, setPicking] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState(warning ?? "")
  const [menu, setMenu] = useState<MenuPosition>()
  const [partial, setPartial] = useState<{ from: FileLocation; entry: FileEntry; to: FileLocation }>()
  const [documentFile, editDocument] = useState<{ folder: FileLocation; entry: FileEntry }>()
  const [edit, setEdit] = useState<FileEdit>()
  const [dirty, setDirty] = useState(false)
  const paneId = useId()
  const sequence = useRef(0)
  const serial = useRef<number | undefined>(undefined)
  const list = useRef<HTMLDivElement>(null)
  const trail = useRef<HTMLDivElement>(null)
  const search = useRef<HTMLInputElement>(null)
  const server = hosts.find((item) => item.id === source)
  const title = source === undefined ? t("No server") : folderTitle(hosts, source)
  const entries = useMemo(
    () => visibleEntries(listing?.entries ?? [], filter, hiddenFiles, sort, ascending),
    [listing, filter, hiddenFiles, sort, ascending],
  )
  const chosen = useMemo(
    () => entries.filter((item) => !item.unavailable && selected.has(item.name)),
    [entries, selected],
  )
  const terminal = source ? terminalFolder(location, directories?.[source]) : undefined
  const report = useCallback((e: unknown) => setError(String(e)), [])
  const closeMenu = useCallback(() => {
    setMenu(undefined)
    list.current?.focus({ preventScroll: true })
  }, [])

  function cancelOffer() {
    if (password.current) password.current.value = ""
    if (offer) {
      sequence.current++
      releaseSudo(offer.token)
      sudo.current = undefined
      setOffer(undefined)
      setBusy(false)
    }
  }

  async function elevate() {
    if (!offer || busy || (offer.password && !password.current?.value)) return
    const { token, location } = offer
    const seq = ++sequence.current
    setBusy(true)
    setError("")
    try {
      const pending = call<Listing | null>("sudo_browse", { token, password: password.current?.value })
      if (password.current) password.current.value = ""
      const data = await pending
      if (seq !== sequence.current) {
        releaseSudo(token)
        return
      }
      if (!data) {
        setOffer({ ...offer, password: true })
        return
      }
      const elevated = listedFolder({ ...location, sudo: token }, data)
      previous.current = folder
      setOffer(undefined)
      setView({ listing: data, folder: elevated })
      setHistory(visited(emptyHistory, data.path))
      choose(new Set())
      setFilter("")
    } catch (e) {
      if (seq !== sequence.current) return
      cancelOffer()
      if (sessionRejected(e)) return reject(String(e))
      report(e)
    } finally {
      if (seq === sequence.current) setBusy(false)
    }
  }

  function exitSudo() {
    if (!sudo.current || !connection) return
    releaseSudo(sudo.current)
    sudo.current = undefined
    abortTransfer()
    setView(undefined)
    setHistory(emptyHistory)
    choose(new Set())
    setFilter("")
    void browse(previous.current ?? { ...connection, path: "~" })
    previous.current = undefined
  }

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
      const data = await call<Listing>("browse", {
        location, ...mutation, offerSudo: !!location.host && !change && !location.sudo,
      })
      if (seq !== sequence.current) return
      setView({ listing: data, folder: listedFolder(location, data) })
      setHistory((old) => visited(old, data.path, offset))
      if (data.path !== folder?.path || change) choose(new Set())
      if (change) refreshFolder(location, paneId)
    } catch (e) {
      const token = /^SFTP directory permission denied\.\n([0-9a-f-]{36})$/.exec(String(e))?.[1]
      if (seq !== sequence.current) {
        if (token) releaseSudo(token)
        return
      }
      if (sessionRejected(e)) {
        revokeSession(location)
        return reject(String(e))
      }
      if (token && !change && !location.sudo && location.host !== null && (location.protocol ?? "ssh") === "ssh") {
        sudo.current = token
        setOffer({ token, location, password: false })
      } else report(e)
      const next = afterReadError(view, location, !!change)
      if (next !== view) {
        setView(next)
        choose(new Set())
        abortTransfer()
      }
      // Edits can succeed even when the ensuing read fails. Never replay
      // a write to refresh the pane or leave the old selection actionable.
      if (change) {
        refreshFolder(location, paneId)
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
    void browse((initial && terminalFolder(connection, next)) || connection)
    return () => {
      sequence.current++
      if (sudo.current) releaseSudo(sudo.current)
      sudo.current = undefined
    }
  }, [])
  useLayoutEffect(() => {
    const folder = view?.folder
    if (!folder?.binding) return
    // The initial connection can still be valid for another automatic login.
    // Retire its old listing before painting or accepting a late reply.
    if (!validLocation(folder, targets, true)) return reject(accountChanged)
    if (!folder.binding.session) return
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
  }, [view?.folder?.binding?.session, view?.folder?.binding?.account, targets, reject])
  useLayoutEffect(() => {
    viewChanged(index, { host: source, folder: busy ? undefined : folder, listing })
  }, [viewChanged, index, source, folder, listing, busy])
  useLayoutEffect(() => {
    if (trail.current) trail.current.scrollLeft = trail.current.scrollWidth
  }, [folder, active])
  useEffect(() => {
    if (!active) {
      setMenu(undefined)
      setPicking(false)
    } else if (focus && !document.querySelector("dialog[open]")) list.current?.focus({ preventScroll: true })
  }, [active, focus])
  useEffect(() => {
    if (
      !location ||
      offer ||
      !follow ||
      follow.serial === serial.current ||
      busy ||
      edit ||
      menu ||
      picking ||
      source !== host
    )
      return
    serial.current = follow.serial
    const next = terminalFolder(location, follow)
    if (next && next.path !== folder?.path) void browse(next)
  }, [follow, source, host, location, folder, busy, edit, menu, picking, offer])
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
    if (!active || !folder || busy || !dirty || edit || menu || offer) return
    const timer = window.setTimeout(() => void browse(folder), 140)
    return () => window.clearTimeout(timer)
  }, [active, folder, busy, dirty, edit, menu, offer])

  function goto(path: string, offset = 0) {
    if (location && !busy) void browse({ ...location, path }, { offset })
  }
  function step(offset: number) {
    const path = history.paths[history.index + offset]
    if (path) goto(path, offset)
  }
  function open(item?: FileEntry) {
    if (!folder || item?.link || item?.unavailable) return
    if (!item && listing?.parent) goto(listing.parent)
    else if (item?.dir) goto(child(folder, item.name))
    else if (item && folder.host && (folder.protocol ?? "ssh") === "ssh") editDocument({ folder, entry: item })
    else if (item && folder.host === null) void openLocal(child(folder, item.name)).catch(report)
  }
  function request(action: FileEdit["action"], clicked?: FileEntry) {
    if (!location || busy || (!folder && action !== "go")) return
    const names = clicked ? [clicked.name] : chosen.map((item) => item.name)
    if ((action === "rename" && names.length !== 1) || (action === "remove" && !names.length)) return
    setEdit({ action, folder: location, names })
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
    else if (toggleHiddenShortcut(event)) setPreference("hiddenFiles", !hiddenFiles)
    else if (key === "f5" || (command && key === "r")) goto(location?.path ?? "")
    else if (key === "delete" || (key === "backspace" && command)) request("remove")
    else if (key === "f2") request("rename")
    else return
    event.preventDefault()
    event.stopPropagation()
  }

  const onlyLinks = chosen.length > 0 && chosen.every((item) => item.link)
  const canSend = !!peer && !!folder && !!chosen.length && !busy && !onlyLinks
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
    if (item && !item.link && (item.dir || !source)) add("Open", <FolderOpen />, () => open(item))
    if (folder?.host && (folder.protocol ?? "ssh") === "ssh" && item && !item.dir && !item.link)
      add("Edit text…", <Pencil />, () => open(item))
    if (folder && !item) {
      if (compare) add("Compare folders", <FolderOpen />, compare)
      add("New Folder…", <FolderPlus />, () => request("mkdir"))
      if (source) {
        if (navigator.platform.startsWith("Mac"))
          add("Upload files and folders…", <Upload />, () => prepare({ paths: "mixed", to: folder }))
        else {
          add("Upload files…", <Upload />, () => prepare({ paths: "file", to: folder }))
          add("Upload folders…", <Folder />, () => prepare({ paths: "folder", to: folder }))
        }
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
        if (!folder.sudo && !peer.sudo && chosen.length === 1 && !chosen[0].dir && !chosen[0].link &&
            (folder.host || peer.host) && (!folder.host || (folder.protocol ?? "ssh") === "ssh") &&
            (!peer.host || (peer.protocol ?? "ssh") === "ssh") && !sameFolder(folder, peer)) {
          add("Resumable copy…", <RefreshCw />, () => setPartial({ from: folder, to: peer, entry: chosen[0] }),
            { disabled: !canSend })
        }
        if (source && source === peer.host && folder.sudo === peer.sudo && !sameFolder(folder, peer)) {
          add("Move to", <Move />, () => send(peer, true), {
            label: t("Move to") + " " + peer.path,
            disabled: !canSend,
          })
        }
      }
      if (source) {
        add("Download to…", <Download />, () => send("download"), { disabled: onlyLinks })
        add("Prepare for drag out", <GripVertical />, () => send("export"), { disabled: onlyLinks })
      }
      if (item || chosen.length === 1)
        add("Rename…", <Pencil />, () => request("rename", item), { divider: true })
      if (item) add("Copy Path", <Copy />, () => copyPaths([item]))
      if (!item || chosen.length > 1) add("Copy selected paths", <Copy />, () => copyPaths(chosen))
      add(folder.host ? "Delete…" : "Move to Trash…", <Trash2 />, () => request("remove"), { danger: true })
    }
    if (!item) {
      add("Go to folder…", <FolderOpen />, () => request("go"), { divider: items.length > 0 })
      if (terminal) add("Go to Terminal’s Folder", <SquareTerminal />, () => void browse(terminal))
      add("Refresh", <RefreshCw />, () => goto(location?.path ?? ""))
      add("Show hidden files", <Eye />, () => setPreference("hiddenFiles", !hiddenFiles), {
        checked: hiddenFiles,
      })
      if (folder) add("Copy Path", <Copy />, () => copyPaths([]))
    }
    if (folder) {
      const path = item ? child(folder, item.name) : folder.path
      if (!source) add("Show in file manager", <FolderOpen />, () => void revealLocal(path).catch(report))
      else if (server?.protocol === "ssh" && (!item || (item.dir && !item.link)))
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
      {active && offer && <TransferDialog
        key={offer.password ? "password" : "confirm"}
        title={offer.password ? t("Sudo password") : t("Open this folder with sudo?")}
        className="editorConfirm"
        close={cancelOffer}
      >
        <div className="sheetBody">
          <div><strong>{title}</strong> · <bdi>{offer.location.path || "~"}</bdi></div>
          {offer.password ? <>
            <input ref={password} type="password" autoComplete="off" spellCheck={false}
              aria-label={t("Sudo password")} placeholder={t("Sudo password")} disabled={busy}
              onKeyDown={e => {
                if (e.key === "Enter" && !e.nativeEvent.isComposing) {
                  e.preventDefault()
                  void elevate()
                }
              }} />
            <small>{t("Used only for this request. Your SSH password is never reused.")}</small>
          </> : <span>{t("Access denied. Allow administrator read and write access in this pane until you exit sudo, switch servers, disconnect or close the pane?")}</span>}
        </div>
        <footer>
          <button className="border" onClick={cancelOffer}>{t("Cancel")}</button>
          <button className="primary" onClick={() => void elevate()} disabled={busy}>
            {busy && <LoaderCircle className="spin" />}
            {offer.password ? t("Confirm") : t("Use sudo")}
          </button>
        </footer>
      </TransferDialog>}
      {partial && <TransferDialog title={t("Resumable copy")} close={() => setPartial(undefined)}>
        <div className="sheetBody">
          <strong>{partial.entry.name}</strong>
          <bdi>{folderTitle(hosts, partial.from.host)} · {partial.from.path}</bdi>
          <bdi>→ {folderTitle(hosts, partial.to.host)} · {partial.to.path}</bdi>
          <small>{t("Run again with the same folders to resume. The partial copy and final SHA-256 will be checked. Existing destinations are never replaced.")}</small>
        </div>
        <footer>
          <button className="border danger" onClick={() => {
            setPartial(undefined)
            void call("discard_partial", { from: partial.from, to: partial.to, name: partial.entry.name })
              .then(() => refreshFolder(partial.to)).catch(report)
          }}>{t("Discard partial copy")}</button>
          <button className="primary" onClick={() => {
            setPartial(undefined)
            prepare({ sources: [{from: partial.from, entry: partial.entry}], to: partial.to, resume: true })
          }}>{t("Copy or resume")}</button>
        </footer>
      </TransferDialog>}
      {documentFile && <RemoteText {...documentFile} close={saved => {
        if (saved) { refreshFolder(documentFile.folder); setDirty(true) }
        editDocument(undefined)
      }}/>}
      <div className="fb-head">
        <span className="fb-source-icon">{source === null ? <Laptop /> : <Server />}</span>
        <div className="fb-source" title={title}>
          {source ? <SourceTitle title={title} /> : <span>{title}</span>}
          <ChevronDown />
          <select
            aria-label={t("Server")}
            value="current"
            onChange={(e) => e.target.value === "pick" ? setPicking(true) : connect(e.target.value, location)}
          >
            {/* A separate label keeps the current source selectable for reopening its home. */}
            <option value="current" hidden disabled>
              {title}
            </option>
            <option value="">{t("Local")}</option>
            <option value="pick">{t("Select a server")}…</option>
            <option value="disconnect" disabled={source === undefined}>
              {t(source === undefined ? "No server" : "Disconnect")}
            </option>
          </select>
        </div>
        {location?.sudo && <button className="fb-sudo" title={t("Exit sudo")} aria-label={t("Exit sudo")}
          onClick={exitSudo} disabled={busy}><ShieldCheck />sudo<X /></button>}
        {busy && source && !folder && <LoaderCircle className="spin fb-loading" aria-label={t("Loading…")} />}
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
        </button>
      </div>
      {source === undefined ? (
        <div className="fb-disconnected">
          <Folder />
          <strong>{t("Connect to host")}</strong>
          <p>{t("Connect to a saved server to manage files over SFTP.")}</p>
          <button className="primary" onClick={() => setPicking(true)}>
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
              {location?.path &&
                crumbs(location)
                  .filter(({ path }) => location.host !== null || path !== "/" || location.path === "/")
                  .map(({ name, path }, i) => (
                    <Fragment key={path}>
                      {i > 0 && <ChevronRight />}
                      <button
                        disabled={busy}
                        title={path}
                        aria-current={path === location.path ? "location" : undefined}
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
              onClick={() => goto(location?.path ?? "")}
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
            {...table}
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
                className="primary"
                disabled={!canSend}
                title={
                  onlyLinks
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
          <button className="border" onClick={() => setError("")}>
            {t("OK")}
          </button>
        </div>
      )}
      {active && picking && (
        <SourcePicker hosts={hosts} close={() => setPicking(false)} choose={(id) => { setPicking(false); connect(id, location) }} />
      )}
      {active && menu && <FileMenu position={menu} actions={actions()} close={closeMenu} />}
      {active && edit && (
        <EditFiles edit={edit} title={title} submit={confirm} close={() => setEdit(undefined)} />
      )}
    </section>
  )
}
