import { AlertSettings, flushHistory, useHistory } from "./HistoryPanel"
import "./style.css"
import { routeSummary } from "./sshDiagnostics"
import { Workbench } from "./Workbench"
import { useWorkspaces } from "./useWorkspaces"
import { restoreSplit, type Layout } from "./workspaceModel"
import { Environments } from "./Environment"
import "./managementTheme.css"
import { lazy, Suspense, useEffect, useMemo, useReducer, useRef, useState } from "react"
import { createRoot } from "react-dom/client"
import { TemporaryVaultNotice, VaultRecovery } from "./Backup"
import { forwardDescription, forwardLabel } from "./forwardModel"
import { matchesIdentity, identityName } from "./identityModel"
import { canPinHost } from "./trayModel"
import { AgentMode } from "./Agent"
import { applyLanguage, call, desktop, edit, load, t } from "./api"
import { Modal, topDialog } from "./EditorFrame"
import { useForwards, useNativeError, useNativeEvent, useQuestions } from "./desktopHooks"
import type { Draft } from "./Editor"
import {
  cancelTransfers,
  checkTransferRecovery,
  hasActiveTransfers,
  reconcileFileTransfers,
  stopTransfersForQuit,
  transfers as transferQueue,
} from "./FileTransfers"
import { loginAccounts, loginOptions } from "./fileOperations"
import { activeTransfer } from "./fileQueue"
import { Home, Manage, useMetrics } from "./Home"
import { useRegionalCatalog } from "./useHostRegions"
import { byName, TerminalPicker, useMenu, useCopy, type ServerActions } from "./ManagementControls"
import { matchesHost } from "./managementModel"
import {
  empty,
  hostForProtocol,
  defaultProtocolForCategory,
  desktopProtocols,
  enabledProtocols,
  endpoint,
  fileProtocols,
  protocolsForCategory,
  protocolCategory,
  type Protocol,
  type Catalog,
  type Forward,
  type Host,
  type Item,
  type Kind,
  type Metric,
  type Snippet,
} from "./model"
import { Monitor } from "./Monitor"
import {
  displayName,
  flushPreferences,
  getPreferences,
  loadPreferences,
  receivePreferences,
  usePreferences,
} from "./preferences"
import {
  desktopShortcut,
  copyName,
  fallbackPage,
  fileRoute,
  kindsMap,
  lastSession,
  monitorRoute,
  desktopRoute,
  parseProtocolRoute,
  ownersFor,
  reconnectable,
  otherPane,
  pairTerminal,
  type Split,
  type Owner,
  type RouteKind,
} from "./sessionModel"
import { emptySessions, sessions } from "./sessionState"
import { Sidebar } from "./Sidebar"
import type { SettingsSection } from "./Settings"
import { TerminalDeck } from "./TerminalDeck"
import { SourcePicker } from "./ServerPicker"
import type { Shell } from "./Terminal"
import { checkForUpdates, plannedUpdate, UpdateDialog, useUpdateChecks } from "./Updates"
import { useUpdateWait } from "./UpdateWait"
import { useTray } from "./useTray"
import { HostActions, WorkspaceToolbar } from "./WorkspaceToolbar"

const TerminalPane = lazy(() => import("./Terminal").then((m) => ({ default: m.TerminalPane })))
const DesktopPane = lazy(() => import("./Desktop").then((m) => ({ default: m.Desktop })))
const FilesPane = lazy(() => import("./Files").then((m) => ({ default: m.Files })))
const SettingsPage = lazy(() => import("./Settings").then((m) => ({ default: m.SettingsPage })))
const Audit = lazy(() => import("./AuditHome").then((m) => ({ default: m.Audit })))
const EditorModal = lazy(() => import("./Editor").then((m) => ({ default: m.Editor })))
const ImportModal = lazy(() => import("./Import").then((m) => ({ default: m.Import })))
const BatchSnippetModal = lazy(() => import("./BatchSnippet").then((m) => ({ default: m.BatchSnippet })))
const WelcomeModal = lazy(() => import("./Welcome").then((m) => ({ default: m.Welcome })))
const licenseVersion = "MITNC-1.1"
const emptyMetrics: Record<string, Metric> = {}
const mac = navigator.platform.startsWith("Mac")
const mainPlaces = ["home", ...Object.keys(kindsMap), "audit", "settings"]

function App() {
  const [welcome, setWelcome] = useState(
    () => desktop && localStorage.getItem("license-accepted") !== licenseVersion,
  )
  const [savedCatalog, renderCatalog] = useState<Catalog>(empty)
  const current = useRef(savedCatalog)
  const [loaded, setLoaded] = useState(false),
    [failure, setFailure] = useState("")
  const [error, setError] = useState(""),
    [busy, setBusy] = useState("")
  const nativeError = useNativeError(error, () => setError(""))
  const [page, setPage] = useState("home"),
    [sidebar, setSidebar] = useState(true)
  const [section, setSection] = useState<SettingsSection>("general")
  const [searches, setSearches] = useState<Record<string, string>>({})
  const [groupsByPage, setGroups] = useState<Record<string, string>>(() => ({
    home: localStorage.getItem("home-group") || "",
  }))
  const [selection, setSelection] = useState<Record<string, string[]>>({})
  const [draft, setDraft] = useState<Draft>()
  const [newIdentityId, setNewIdentityId] = useState<string>()
  const [identityVisited, setIdentityVisited] = useState(false)
  const pendingEdits = useRef<string[]>([])
  const [picking, setPicking] = useState(false)
  const hostMenu = useMenu()
  const [importing, setImporting] = useState<"ssh" | "tamio">(),
    [menu, setMenu] = useState<Host>()
  const [snippet, run] = useState<Snippet>()
  const [session, dispatch] = useReducer(sessions, emptySessions)
  const { shells, files, monitors, desktops, states, directories, recent } = session
  const lastPlace = useRef("home")
  const quitting = useRef(false)
  const prefs = usePreferences()
  const [background, setBackground] = useState(desktop)
  const catalog = useRegionalCatalog(savedCatalog, loaded && !welcome && prefs.redact === "none" && prefs.regionFlags)
  const readings = useMetrics(savedCatalog, prefs.monitor && !welcome, background, touch)
  const metrics = prefs.monitor && !background ? readings : emptyMetrics
  const clipboard = useCopy()
  const { ask, confirm, dialog } = useQuestions()
  const report = (e: unknown) => {
    setBusy("")
    setError(t(String(e)))
  }
  const forwards = useForwards(report)
  useTray(catalog, readings, shells, !background && shells.some((s) => s.id === page))
  const updateWait = useUpdateWait((active) => {
    const sessions = shells.filter((s) => states[s.id] !== "ended")
      .map((s) => ({ id: s.id, label: terminalLabel(s) }))
    const routes = active.map((id) => {
      const rule = catalog.forwards.find((r) => r.id === id)
      const description = rule && forwardDescription(rule, forwards.boundPorts[id], prefs.redact !== "none", t)
      return { id: "forward-" + id, label: description || t("Port Forward") }
    })
    const tools = owners.flatMap((owner) => owner.routes.flatMap((route) => {
      if (route.tool === "terminal") return []
      const tool = route.tool === "monitor" ? t("Monitor") : route.tool === "files" ? t("Files") : route.protocol?.toUpperCase()
      const host = owner.host ? displayName(owner.host) : t("Server unavailable")
      return [{ id: route.id, label: host + " · " + tool }]
    }))
    return [...sessions, ...tools, ...routes]
  })
  useUpdateChecks(loaded && !welcome, () => void requestQuit())
  const owners = useMemo(
    () => ownersFor(catalog, shells, files, monitors, desktops),
    [catalog, shells, files, monitors, desktops],
  )
  const owner = useMemo(() => owners.find((o) => o.routes.some((r) => r.id === page)), [owners, page])
  const [split, setSplit] = useState<Split>()
  const workspaces = useWorkspaces(loaded && !welcome, background, owners, page, split,
    [...shells.map(s => s.id), ...files, ...monitors.map(monitorRoute), ...desktops], prefs.terminal.keybind ?? "", report)
  useHistory(catalog.hosts, prefs.interval, workspaces.book?.alerts)
  const alertSettings = useMemo(() => workspaces.book && ({
    alerts: workspaces.book.alerts, update: workspaces.update,
  }), [!!workspaces.book, workspaces.book?.alerts, workspaces.update])
  const marks = workspaces.book?.marks
  const environments = useMemo(() => Object.fromEntries(catalog.hosts.flatMap(h => {
    const mark = marks?.["h:" + h.id] ?? marks?.["g:" + h.group]
    return mark && prefs.redact !== "all" ? [[h.id, mark]] : []
  })), [marks, catalog.hosts, prefs.redact])
  const [splitting, setSplitting] = useState(false)
  const activePage = useRef(page)
  activePage.current = page
  const partner = otherPane(split, page)
  const visibleSplit = partner && shells.some((s) => s.id === partner) ? split : undefined
  const selectedShell = useMemo(() => shells.find((s) => s.id === page), [shells, page])
  const main = mainPlaces.includes(page)
  const manage = Object.hasOwn(kindsMap, page)
  const kind = manage ? (page as Kind) : "host"
  const items: Item[] = catalog[kindsMap[kind]]
  const search = searches[page] || ""
  const groups = useMemo(() => {
    if (!main) return []
    const list = [...new Set(items.map((item) => ("group" in item ? item.group : "")).filter(Boolean))]
    if (kind === "snippet") list.sort()
    else list.sort(byName)
    return list
  }, [main, items, kind])
  const group = groups.includes(groupsByPage[page]) ? groupsByPage[page] : ""
  const hostById = useMemo(() => new Map(catalog.hosts.map((h) => [h.id, h])), [catalog.hosts])
  const identityList = useMemo(() => {
    const selectedGroup = groupsByPage.identity
    const restrictGroup = selectedGroup && catalog.identities.some((item) => item.group === selectedGroup)
    return catalog.identities.filter(
      (item) =>
        (!restrictGroup || item.group === selectedGroup) && matchesIdentity(item, searches.identity || ""),
    )
  }, [catalog.identities, groupsByPage.identity, searches.identity])
  useEffect(() => {
    if (!loaded || !groupsByPage.home) return
    if (catalog.hosts.some((h) => h.group === groupsByPage.home)) return
    localStorage.removeItem("home-group")
    setGroups((old) => ({ ...old, home: "" }))
  }, [catalog.hosts, loaded, groupsByPage.home])
  const filtered = useMemo(
    () =>
      items.filter((item) => {
        if (group && "group" in item && item.group !== group) return false
        const term = search.trim().toLocaleLowerCase()
        if (!term) return true
        if ("address" in item) return matchesHost(item, search)
        if ("auth" in item) return matchesIdentity(item, search)
        if ("code" in item)
          return [item.name, item.code, item.group, item.comment].some((field) =>
            field?.toLocaleLowerCase().includes(term),
          )
        const linked = hostById.get(item.host)
        return [
          forwardLabel(item),
          linked?.name,
          linked?.address,
          item.destination,
          item.listen,
          item.port,
          forwards.boundPorts[item.id],
        ].some((field) => field != null && String(field).toLocaleLowerCase().includes(term))
      }),
    [items, group, search, hostById, forwards.boundPorts],
  )
  const selected = useMemo(() => {
    const pageSelection = selection[page]
    if (!pageSelection?.length) return []
    const visible = new Set(filtered.map(({ id }) => id))
    return pageSelection.filter((id) => visible.has(id))
  }, [selection, page, filtered])
  function select(ids: string[]) {
    setSelection((old) => ({ ...old, [page]: ids }))
  }
  // Do not resurrect a selection that was hidden by a filter or removed by sync.
  useEffect(() => {
    if (selection[page]?.length > selected.length) select(selected)
  }, [page, search, group, catalog, selection])

  function setCatalog(data: Catalog) {
    if ((data.generation ?? 0) < (current.current.generation ?? 0)) return
    reconcileFileTransfers(data)
    const dirty = new Set<string>()
    const next = new Map(
      data.hosts.filter((h) => enabledProtocols(h).includes("ssh")).map((h) => [h.id, routedHost(h, "ssh")]),
    )
    for (const original of current.current.hosts) {
      if (!enabledProtocols(original).includes("ssh")) continue
      const h = routedHost(original, "ssh")
      const fresh = next.get(h.id)
      if (
        !fresh ||
        h.username !== fresh.username ||
        endpoint(h) !== endpoint(fresh) ||
        loginOptions(h) !== loginOptions(fresh) ||
        current.current.known[endpoint(h)] !== data.known[endpoint(h)]
      )
        dirty.add(h.id)
    }
    dispatch({ type: "catalog", retired: dirty, hosts: next, identities: data.identities })
    current.current = data
    renderCatalog(data)
  }
  const changedDuringLoad = useRef(false)
  async function reload() {
    setFailure("")
    try {
      await loadPreferences()
      changedDuringLoad.current = false
      setCatalog(await load())
      setLoaded(true)
      if (changedDuringLoad.current) refreshCatalog()
    } catch (e) {
      setFailure(t(String(e)))
    }
  }
  function refreshCatalog() {
    if (current.current === empty) {
      changedDuringLoad.current = true
      return
    }
    const before = current.current
    void load()
      .then((next) => {
        if (next.generation != null || current.current === before) setCatalog(next)
        else void load().then(setCatalog).catch(report)
      })
      .catch(report)
  }
  useNativeEvent("preferences-changed", receivePreferences)
  // A client or sync can edit the vault while the first read is still in flight.
  useNativeEvent("catalog-changed", refreshCatalog, () => void reload())
  useNativeEvent<boolean>("window-background", setBackground)
  useEffect(() => {
    if (!background || !(files.length || monitors.length || desktops.length)) return
    const closeIdle = () => {
      const closing = monitors.map(monitorRoute)
      if (!hasActiveTransfers()) closing.push(...files, ...desktops)
      if (closing.length) finishClose(new Set(closing))
    }
    closeIdle()
    if (files.length && hasActiveTransfers()) return transferQueue.subscribe(closeIdle)
  }, [background, files, monitors, desktops])
  useNativeEvent("app-quit", () => void requestQuit())
  useNativeEvent<string>("audit-error", report)
  useNativeEvent<string>("navigation", navigate)
  useEffect(() => {
    const handle = (e: Event) => report((e as CustomEvent).detail)
    window.addEventListener("preference-error", handle)
    if (desktop)
      void call<boolean>("desktop_ready")
        .then((hidden) => setBackground(!!hidden))
        .catch(report)
    return () => window.removeEventListener("preference-error", handle)
  }, [])

  function go(next: string) {
    setSplitting(false)
    if (mainPlaces.includes(next)) lastPlace.current = next
    else dispatch({ type: "visit", id: next })
    if (next === "identity") setIdentityVisited(true)
    setPage(next)
  }

  function changeSearch(value: string) {
    setSearches((prev) => ({ ...prev, [page]: value }))
  }
  function groupBy(value: string) {
    if (page === "home") localStorage.setItem("home-group", value)
    setGroups((prev) => ({ ...prev, [page]: value }))
  }
  function toggleSidebar() {
    setSidebar((open) => !open)
  }
  function about() {
    window.dispatchEvent(new CustomEvent("settings-section", { detail: "about" }))
    setSection("about")
    go("settings")
  }
  function create() {
    const initial = kind === "host" ? { group } : undefined
    setDraft({ kind, initial })
  }
  function closeDraft() {
    while (pendingEdits.current.length) {
      const id = pendingEdits.current.shift()
      const item = current.current.hosts.find((host) => host.id === id && host.auth === "pending")
      if (item) return setDraft({ kind: "host", item })
    }
    setDraft(undefined)
  }
  function done(next: Catalog, open?: Host) {
    setCatalog(next)
    closeDraft()
    if (open) openSavedHost(open)
  }
  async function editBackground(kind: string, data: unknown) {
    const before = current.current
    const next = await edit(kind, data)
    setCatalog(next.generation != null || before === current.current ? next : await load())
  }
  function setPin(host: Host, pinned = !host.pinned) {
    if (pinned && !canPinHost(catalog, routedHost(host, "ssh"))) return report("Set up login")
    void editBackground("pin", { id: host.id, pinned }).catch(report)
  }

  const checking = useRef(new Map<string, Promise<boolean>>())
  const opening = useRef(new Set<string>())
  function currentHost(h: Host) {
    const target = current.current.hosts.find((host) => host.id === h.id)
    if (!target) return undefined
    const selected = h.protocol ?? protocol(target)
    if (!enabledProtocols(target).includes(selected)) return undefined
    const route = routedHost(target, selected)
    return endpoint(route) === endpoint(h) && route.username === h.username && loginOptions(h) === loginOptions(route)
      ? route
      : undefined
  }
  function protocol(h: Host) {
    return h.protocol ?? enabledProtocols(h)[0] ?? "ssh"
  }
  function openSavedHost(h: Host) {
    const selected = protocol(h)
    if (protocolCategory[selected] === "files") return showFiles(h, selected)
    if (protocolCategory[selected] === "desktop") return showDesktop(h, selected)
    enable(routedHost(h, selected), () => shell(h, { protocol: selected }))
  }
  function routedHost(host: Host, selected: Protocol) {
    return hostForProtocol(host, selected)
  }
  function rememberedProtocol(host: Host, category: "terminal" | "files" | "desktop" | "monitor", selected?: Protocol) {
    const available = protocolsForCategory(host, category)
    if (!available.length) return undefined
    if (selected && available.includes(selected)) {
      localStorage.setItem(`recent-protocol:${host.id}:${category}`, selected)
      return selected
    }
    const stored = localStorage.getItem(`recent-protocol:${host.id}:${category}`) as Protocol | null
    return (stored && available.includes(stored) ? stored : undefined) ?? defaultProtocolForCategory(host, category)
  }
  async function verify(h: Host) {
    if (protocol(h) !== "ssh") return true
    const key = endpoint(h)
    const target = currentHost(h)
    if (!target) {
      report("Server changed.")
      return false
    }
    if (target.auth === "pending") {
      setupLogin(target)
      return false
    }
    if (current.current.known[key]) return true
    try {
      setBusy(t("Checking host key…"))
      const fingerprint = await call<string>("probe", { host: h.id })
      setBusy("")
      if (!currentHost(h)) throw "Server changed."
      const ok = await confirm(() => ({
        title: t("Verify host key"),
        label: t("Trust and connect"),
        body: [
          h.address + " · " + h.port,
          fingerprint,
          t(
            "Check this fingerprint with the server owner before you continue. A changed key will block future connections.",
          ),
        ].join("\n\n"),
      }))
      if (!ok) return false
      if (!currentHost(h)) throw "Server changed."
      setCatalog(await edit("trust", { id: h.id, endpoint: key, username: h.username, fingerprint }))
      if (!currentHost(h) || current.current.known[key] !== fingerprint) throw "Server changed."
      return true
    } catch (e) {
      report(e)
      return false
    }
  }
  function ensureVerified(h: Host) {
    const key = JSON.stringify([h.id, endpoint(h), h.username, loginOptions(h)])
    const pending = checking.current.get(key)
    if (pending) return pending
    const check = verify(h).finally(() => checking.current.delete(key))
    checking.current.set(key, check)
    return check
  }
  function setupLogin(h: Host) {
    const item = current.current.hosts.find((host) => host.id === h.id)
    if (item) setDraft({ kind: "host", item, protocol: protocol(h) })
  }
  function enable(h: Host, fn: () => void) {
    setMenu(undefined)
    if (h.auth === "pending") return setupLogin(h)
    if (protocol(h) !== "ssh") {
      fn()
      return
    }
    void ensureVerified(h).then((ok) => {
      if (ok) fn()
    })
  }

  function shell(
    h?: Host,
    {
      force,
      directory,
      container,
      account,
      protocol: selected,
      splitFrom, restored, tmux, createTmux,
    }: { restored?: boolean; tmux?: string; createTmux?: boolean; splitFrom?: string; force?: boolean; directory?: string; container?: Shell["container"]; account?: string; protocol?: Protocol } = {},
  ) {
    // Verification can finish after the requesting pane has been closed or left.
    if (splitFrom && activePage.current !== splitFrom) return
    const routed = h && selected ? routedHost(h, selected) : h
    const id = crypto.randomUUID()
    const binding = routed
      ? {
          host: routed.id,
          endpoint: endpoint(routed),
          username: routed.username,
          pin: current.current.known[endpoint(routed)] || "",
          protocol: protocol(routed),
          account,
        }
      : undefined
    if (routed && (!currentHost(routed) || (protocol(routed) === "ssh" && !binding?.pin))) return report("Server changed.")
    const next: Shell = {
      id, restored, tmux, createTmux, jumps: routeSummary(routed?.proxy),
      binding,
      loginOptions: routed && loginOptions(routed),
      host: routed?.id,
      name: routed?.name ?? t("Local Terminal"),
      container,
      directory,
    }
    dispatch({ type: "shell", shell: next })
    if (splitFrom) setSplit((old) => pairTerminal(old, splitFrom, id))
    if (!h || splitFrom || force || getPreferences().openSession) go(id)
    return id
  }

  async function restoreWorkspace(layout: Layout, selected: Set<string>) {
    const mapped = new Map<string, string>()
    for (const w of layout.windows) {
      if (!selected.has(w.id)) continue
      const h = catalog.hosts.find(item => item.id === w.host)
      if (w.host && (!h || !protocolsForCategory(h, w.tool).includes(w.protocol))) continue
      if (h) {
        const route = routedHost(h, w.protocol)
        if (!currentHost(route) || route.auth === "pending" || !(await ensureVerified(route)) || !currentHost(route)) continue
      }
      if (w.tool === "terminal") {
        const id = shell(h, { restored: true, protocol: w.protocol, tmux: w.tmux })
        if (id) mapped.set(w.id, id)
      } else if (h) {
        const route = w.tool === "files" ? fileRoute(h.id, w.protocol) :
          w.tool === "desktop" ? desktopRoute(h.id, w.protocol) : monitorRoute(h.id)
        if (w.tool === "monitor") {
          if (!monitors.includes(h.id)) workspaces.positionsChanged(route, { tab: w.tab })
          dispatch({ type: "monitor", id: h.id })
        } else {
          if (w.tool === "files" && !files.includes(route))
            workspaces.positionsChanged(route, { local: w.local, remote: w.remote })
          dispatch({ type: w.tool, route })
        }
        mapped.set(w.id, route)
      }
    }
    const restored = restoreSplit(layout.split, mapped)
    if (restored) setSplit(restored)
    const active = mapped.get(layout.active) ?? mapped.values().next().value
    if (active) go(active)
  }
  function showFiles(h: Host, selected?: Protocol) {
    const chosen = rememberedProtocol(h, "files", selected)
    if (!chosen || !fileProtocols.has(chosen) || !protocolsForCategory(h, "files").includes(chosen))
      return report("File browsing is not available for this protocol.")
    const route = fileRoute(h.id, chosen)
    enable(routedHost(h, chosen), () => {
      dispatch({ type: "files", route })
      go(route)
    })
  }
  function monitor(h: Host) {
    if (!protocolsForCategory(h, "monitor").length) return report("Monitoring is available for SSH servers only.")
    enable(routedHost(h, "ssh"), () => {
      dispatch({ type: "monitor", id: h.id })
      go(monitorRoute(h.id))
    })
  }
  function showDesktop(h: Host, selected?: Protocol) {
    const chosen = rememberedProtocol(h, "desktop", selected)
    if (!chosen || !desktopProtocols.has(chosen) || !protocolsForCategory(h, "desktop").includes(chosen))
      return report("Desktop sessions are not available for this protocol.")
    const selectedHost = routedHost(h, chosen)
    if (selectedHost.auth === "pending") return setupLogin(selectedHost)
    const route = desktopRoute(h.id, chosen)
    dispatch({ type: "desktop", route })
    go(route)
  }
  function selectTool(o: Owner, tool: RouteKind, selected?: Protocol) {
    const id = lastSession(
      { ...o, routes: o.routes.filter((r) => !r.shell || canReconnect(r.shell)) },
      recent,
      tool,
      selected,
    )
    if (id) go(id)
    else if (o.host) {
      const h = o.host
      if (tool === "terminal") {
        const chosen = rememberedProtocol(h, "terminal", selected)
        if (chosen) enable(routedHost(h, chosen), () => shell(h, { protocol: chosen }))
      }
      if (tool === "files") showFiles(h, selected)
      if (tool === "desktop") showDesktop(h, selected)
      if (tool === "monitor") monitor(h)
    }
  }
  function duplicateShell(o: Owner, id?: string, splitFrom?: string) {
    const host = o.host
    if (!host) {
      if (o.routes.some((r) => r.shell && !r.shell.host)) shell(undefined, { splitFrom })
      else report("Server unavailable")
      return
    }
    const route = o.routes.find((r) => r.id === (id ?? lastSession(o, recent, "terminal")))
    if (!route?.shell || !canReconnect(route.shell)) return report("Server changed.")
    const selected = (route.shell.binding?.protocol as Protocol | undefined) ?? protocol(host)
    enable(routedHost(host, selected), () =>
      shell(host, { force: true, account: route.shell?.binding?.account, protocol: selected, splitFrom }),
    )
  }
  function canReconnect(s: Shell) {
    return reconnectable(s, current.current)
  }
  function terminalLabel(s: Shell) {
    if (!s.host) return t("Local Terminal")
    if (!canReconnect(s)) return t("Server changed.")
    const host = hosts.find((h) => h.id === s.host)
    return host ? displayName(host) : t("Server unavailable")
  }
  function noteConnection(s: Shell, banner?: string, account?: string) {
    if (!canReconnect(s)) return
    if (s.binding && account && s.binding.account !== account)
      dispatch({ type: "account", id: s.id, account })
    const h = current.current.hosts.find((h) => h.id === s.host)
    if (h && (s.binding?.protocol ?? "ssh") === "ssh") touch(routedHost(h, "ssh"), banner)
  }
  function touch(h: Host, banner?: string) {
    void editBackground("touch", { id: h.id, endpoint: endpoint(h), banner }).catch(report)
  }
  function directoryChanged(h: string, path: string, account?: string) {
    const base = current.current.hosts.find((item) => item.id === h)
    const host = base && enabledProtocols(base).includes("ssh") && routedHost(base, "ssh")
    if (!host || !account || !loginAccounts(host, current.current.identities).has(account)) return
    dispatch({ type: "directory", host: h, path, account })
  }
  async function duplicate(item: Item) {
    const type: Kind =
      "address" in item ? "host" : "code" in item ? "snippet" : "destination" in item ? "forward" : "identity"
    if (
      "address" in item &&
      !(await confirm(() => ({
        title: t("Duplicate Server?"),
        body: displayName(item),
        label: t("Duplicate"),
      })))
    )
      return
    const name =
      type === "forward"
        ? item.name
        : copyName(catalog[kindsMap[type]], item.name, type === "host" ? "copy" : t("copy"))
    void edit("copy" + type, { id: item.id, newId: crypto.randomUUID(), name })
      .then(done)
      .catch(report)
  }
  function startForward(rule: Forward, next = current.current) {
    const h = next.hosts.find((h) => h.id === rule.host)
    if (!h) return report("Server unavailable")
    enable(routedHost(h, "ssh"), () => void forwards.start(rule.id).catch(report))
  }
  function toggle(rule: Forward) {
    if (forwards.active[rule.id]) void forwards.stop(rule.id).catch(report)
    else startForward(rule)
  }
  function remove(items: Item[]) {
    if (!items.length) return
    if (items.every((item): item is Host => "address" in item)) {
      void removeServers(items).catch(report)
      return
    }
    const item = items[0]
    if ("auth" in item && !("address" in item)) {
      const users = catalog.hosts.filter((h) =>
        (h.auth === "identity" && h.identity === item.id) ||
        h.connections?.some((route) => route.auth === "identity" && route.identity === item.id),
      )
      ask(() => ({
        title: t("Delete") + " · " + identityName(item, t),
        label: t("Delete"),
        danger: true,
        body: users.length
          ? [t("These servers will need a new sign-in method."), ...users.map((h) => displayName(h))].join(
              "\n",
            )
          : identityName(item, t),
        act: () =>
          void edit("removeidentity", {
            id: item.id,
            name: item.name,
            hosts: users.map((h) => ({
              id: h.id,
              name: h.name,
              username: h.username,
              endpoint: endpoint(h),
            })),
          })
            .then(done)
            .catch(report),
      }))
      return
    }
    ask(() => ({
      title: t("Delete") + (items.length > 1 ? " · " + items.length : ""),
      label: t("Delete"),
      danger: true,
      body: items
        .map((item) =>
          "destination" in item
            ? forwardDescription(item, forwards.boundPorts[item.id], prefs.redact !== "none", t)
            : item.name,
        )
        .join("\n"),
      act: () =>
        void (async () => {
          for (const item of items) if ("destination" in item) await forwards.stop(item.id)
          done(await edit("delete", items[0].id))
        })().catch(report),
    }))
  }
  async function removeServers(selected: Host[]) {
    const ids = new Set(selected.map((h) => h.id))
    const closing = new Set(owners.filter((o) => ids.has(o.id)).flatMap((o) => o.routes.map((r) => r.id)))
    const rules = catalog.forwards.filter((f) => ids.has(f.host))
    const affected = transferQueue
      .snapshot()
      .some(
        (job) =>
          activeTransfer(job) &&
          (ids.has(job.owner) ||
            (job.from.host && ids.has(job.from.host)) ||
            (job.to.host && ids.has(job.to.host))),
      )
    const ok = await confirm(() => ({
      title: t("Delete") + (selected.length > 1 ? " · " + selected.length : ""),
      label: t("Delete"),
      danger: true,
      body: [
        selected.map((h) => displayName(h)).join("\n"),
        closing.size
          ? t("{count} open sessions will close. Running programs may stop.").replace(
              "{count}",
              String(closing.size),
            )
          : "",
        affected ? t("Active file transfers involving these servers will be cancelled.") : "",
        rules.length
          ? [
              t("These port forwards will stop. Choose another server to use them again."),
              ...rules.map((f) =>
                forwardDescription(f, forwards.boundPorts[f.id], prefs.redact !== "none", t),
              ),
            ].join("\n")
          : "",
      ]
        .filter(Boolean)
        .join("\n\n"),
    }))
    if (!ok) return
    const next = await edit("removeservers", {
      hosts: selected.map((h) => ({ id: h.id, name: h.name, username: h.username, endpoint: endpoint(h) })),
      forwards: rules,
    })
    for (const id of ids) cancelTransfers(id)
    if (closing.size) finishClose(closing)
    done(next)
  }
  function preferred(h: Host) {
    const group = owners.find((o) => o.id === h.id)
    return (
      group &&
      lastSession(
        {
          ...group,
          routes: group.routes.filter((r) => r.shell && !r.shell.container && canReconnect(r.shell)),
        },
        recent,
        "terminal",
      )
    )
  }
  async function openTerminal(h: Host, another = false) {
    const selected = defaultProtocolForCategory(h, "terminal")
    if (!selected || opening.current.has(h.id)) return
    const target = routedHost(h, selected)
    if (target.auth === "pending") return setupLogin(target)
    opening.current.add(h.id)
    try {
      const active = preferred(h)
      if (active && !another) return go(active)
      if (
        active &&
        prefs.confirmClose &&
        !(await confirm(() => ({
          title: t("Open another terminal?"),
          body: t("{server} already has a terminal open.").replace("{server}", displayName(h)),
          label: t("Open Another"),
        })))
      )
        return
      if (await ensureVerified(target)) shell(h, { force: another, protocol: selected })
    } finally {
      opening.current.delete(h.id)
    }
  }
  function forget(h: Host) {
    const address = endpoint(h),
      fingerprint = catalog.known[address]
    if (!fingerprint) return
    ask(() => ({
      title: t("Forget host key?"),
      label: t("Forget"),
      danger: true,
      body: [
        address,
        fingerprint,
        t("You will need to verify the fingerprint again before reconnecting."),
      ].join("\n\n"),
      act: () => void edit("forgetKey", { endpoint: address, fingerprint }).then(setCatalog).catch(report),
    }))
  }
  const act: ServerActions = {
    open: (h) => {
      if (protocolCategory[protocol(h)] === "terminal") void openTerminal(h)
      else openSavedHost(h)
    },
    terminal: (h) => void openTerminal(h),
    files: showFiles,
    desktop: showDesktop,
    monitor,
    more: (h, event) => {
      setMenu(h)
      hostMenu.show(event, h.id)
    },
    enable,
    container: (h, container, source) =>
      enable(h, () => {
        if (
          source.host !== h.id ||
          source.address !== h.address ||
          source.port !== h.port ||
          source.username !== h.username ||
          current.current.known[endpoint(h)] !== source.pin ||
          !source.account
        )
          return report("Server changed.")
        shell(h, { container, force: true, account: source.account })
      }),
    openMany: async (hosts) => {
      for (const h of hosts) if (h.auth !== "pending") await openTerminal(h)
      pendingEdits.current = hosts.filter((h) => h.auth === "pending").map((h) => h.id)
      if (pendingEdits.current.length) closeDraft()
    },
    removeMany: remove,
  }

  async function closeSessions(ids: string[], selectedRows?: number) {
    if (document.querySelector("[data-guard-edit]")) return report("Finish editing the remote file first.")
    const closing = new Set(ids)
    const transfers = files.some((id) => closing.has(id)) && hasActiveTransfers()
    const live = shells.some((s) => closing.has(s.id) && states[s.id] !== "ended")
    const destinations = owners
      .filter((o) => o.routes.some((route) => closing.has(route.id)))
      .map((o) => (o.host ? displayName(o.host) : t("Local Terminal")))
    const count = selectedRows ?? closing.size
    if (transfers || (prefs.confirmClose && (closing.size > 1 || live))) {
      const ok = await confirm(() => ({
        title: count > 1 ? t("Close selected sessions?") + " · " + count : t("Close this session?"),
        body: [
          destinations.join(", "),
          live && t("The terminal connection will close. Running programs may stop."),
          transfers &&
            t("File transfers will continue in the background. Open any file view to check progress."),
        ]
          .filter(Boolean)
          .join("\n\n"),
        label: t("Close"),
        danger: true,
      }))
      if (!ok) return
    }
    finishClose(closing)
  }
  function finishClose(closing: Set<string>) {
    const next = partner && closing.has(page) && !closing.has(partner) ? partner : fallbackPage(page, closing, lastPlace.current)
    setSplit((old) => old && (closing.has(old.first) || closing.has(old.second)) ? undefined : old)
    dispatch({ type: "close", closing, owners })
    if (next !== page) go(next)
  }
  async function requestQuit() {
    if (quitting.current) return
    if (document.querySelector("[data-guard-edit]")) return report("Finish editing the remote file first.")
    quitting.current = true
    try {
      await workspaces.flush()
      await flushHistory().catch(report)
      const plan = plannedUpdate()
      if (plan) {
        await updateWait.install(plan)
        return
      }
      const transfers = hasActiveTransfers()
      const live = shells.length > 0 || Object.keys(forwards.active).length > 0 || !!snippet
      if (
        (transfers || (prefs.confirmClose && live)) &&
        !(await confirm(() => ({
          title: t("Quit TamioX?"),
          label: t("Quit"),
          danger: true,
          body: transfers
            ? t("Quitting will cancel active transfers and close all connections.")
            : t("Quitting will close all sessions and stop port forwarding. Running programs may stop."),
        })))
      )
        return
      await flushPreferences()
      if (transfers) {
        setBusy(t("Stopping transfers…"))
        await stopTransfersForQuit()
        setBusy("")
      }
      checkTransferRecovery()
      await call("quit_app")
    } catch (e) {
      report(e)
    } finally {
      quitting.current = false
    }
  }

  function navigate(action: string) {
    if (action.startsWith("pin:") || action.startsWith("unpin:")) {
      const h = current.current.hosts.find((h) => h.id === action.split(":")[1])
      if (h) setPin(h, action.startsWith("pin:"))
      return
    }
    const modal = topDialog()
    if (modal) {
      if (action === "close" || action === "close-window")
        modal.dispatchEvent(new Event("cancel", { cancelable: true }))
      return
    }
    if (action === "settings") {
      setSection("general")
      window.dispatchEvent(new CustomEvent("settings-section", { detail: "general" }))
    }
    if (mainPlaces.includes(action)) return go(action)
    switch (action) {
      case "about":
        return about()
      case "updates":
        void checkForUpdates()
        return
      case "terminal":
        return shell()
      case "new-server":
        return setDraft({ kind: "host" })
      case "open-terminals":
        setPicking(true)
        return
      case "toggle-sidebar":
        return toggleSidebar()
      case "find":
        if (shells.some((s) => s.id === page)) window.dispatchEvent(new Event("terminal-find"))
        else document.getElementById("search")?.focus()
        return
      case "main-window":
        return
      case "close-window":
        if (desktop && mac) void call("hide_main_window").catch(report)
        return
      case "close":
        if (owner) void closeSessions([page])
        else if (desktop && mac) void call("hide_main_window").catch(report)
        return
    }
    const [name, id] = action.split(":")
    if (name === "session" && shells.some((s) => s.id === id)) return go(id)
    const h = current.current.hosts.find((h) => h.id === id)
    if (!h) return
    if (name === "host") {
      if (protocolCategory[protocol(h)] === "terminal") void openTerminal(h, true)
      else openSavedHost(h)
    }
    if (name === "monitor") monitor(h)
  }

  useEffect(() => {
    function key(e: KeyboardEvent) {
      if (e.defaultPrevented || e.isComposing || document.querySelector("dialog[open]")) return
      const target = e.target as Element
      if (e.key === "Escape" && main && page !== "settings" && page !== "audit") {
        if (target?.closest(".search")) changeSearch("")
        else if (!target?.closest("input,textarea,select,[contenteditable=true]")) select([])
        return
      }
      if (mac && e.ctrlKey && !e.metaKey) return
      const cmd = e.metaKey || e.ctrlKey
      if (
        (page === "home" || page === "host") &&
        !target?.closest("input,textarea,select,[contenteditable=true],.session")
      ) {
        if (cmd && e.key.toLowerCase() === "a") {
          e.preventDefault()
          select(filtered.map((h) => h.id))
          return
        }
        if ((e.key === "Delete" || e.key === "Backspace") && selected.length) {
          e.preventDefault()
          remove(filtered.filter((h) => selected.includes(h.id)))
          return
        }
      }
      const shortcut = desktopShortcut(e, !!target?.closest(".termRoot"), mac && desktop)
      if (!shortcut || (shortcut === "close" && !owner && !mac)) return
      e.preventDefault()
      navigate(shortcut)
    }
    window.addEventListener("keydown", key)
    return () => window.removeEventListener("keydown", key)
  })

  const hosts = catalog.hosts
  return (
    <AlertSettings.Provider value={alertSettings}>
    <Environments.Provider value={environments}>
    <main className={"layout" + (sidebar ? "" : " collapsed")} data-management={main || undefined}>
      <UpdateDialog />
      <Sidebar
        collapsed={!sidebar}
        failed={!!failure && !loaded}
        page={page}
        catalog={catalog}
        groups={owners}
        go={go}
        session={session}
        canReconnect={canReconnect}
        toggle={toggleSidebar}
        selectTool={selectTool}
        close={closeSessions}
        duplicate={duplicateShell}
        local={() => shell()}
        palette={() => workspaces.open("commands")}
        updates={checkForUpdates}
      />
      <div className="main">
        {page !== "settings" && page !== "audit" && (
          <WorkspaceToolbar
            page={page}
            sidebar={sidebar}
            reveal={toggleSidebar}
            catalog={catalog}
            owner={owner}
            canDuplicate={!selectedShell || canReconnect(selectedShell)}
            split={visibleSplit}
            openSplit={() => setSplitting(true)}
            changeSplit={setSplit}
            selectTool={selectTool}
            duplicate={duplicateShell}
            close={(id) => void closeSessions([id])}
            pin={setPin}
            kind={kind}
            groups={groups}
            group={group}
            groupBy={groupBy}
            active={forwards.active}
            stopAll={forwards.stopAll}
            toggle={toggle}
            openMany={act.openMany}
            search={search}
            changeSearch={changeSearch}
            showImport={() => setImporting("ssh")}
            create={create}
          />
        )}
        {failure && (
          <div className="error">
            {failure} <button onClick={reload}>{t("Retry")}</button>
            {!loaded && <VaultRecovery reload={reload} />}
          </div>
        )}
        {loaded && <TemporaryVaultNotice catalog={catalog} />}
        {loaded && page === "home" && (
          <Home
            search={search}
            group={group}
            edit={(item) => setDraft({ kind: "host", item })}
            hosts={filtered as Host[]}
            act={act}
            selected={selected}
            select={select}
            catalog={catalog}
            metrics={metrics}
            poll={prefs.monitor && !background}
            create={create}
          />
        )}
        {loaded && identityVisited && (
          <div hidden={page !== "identity"} className="identityPage">
            <Manage
              kind="identity"
              newIdentityId={newIdentityId}
              list={identityList}
              catalog={catalog}
              act={act}
              metrics={metrics}
              newItem={() => setDraft({ kind: "identity" })}
              filtered={catalog.identities.length > 0}
              change={(item) => setDraft({ kind: "identity", item })}
              remove={(item) => remove([item])}
              duplicate={duplicate}
              selected={[]}
              select={select}
              done={setCatalog}
              run={run}
              toggle={toggle}
              active={forwards.active}
            />
          </div>
        )}
        {loaded && manage && kind !== "identity" && (
          <Manage
            kind={kind}
            list={filtered}
            catalog={catalog}
            act={act}
            metrics={metrics}
            newItem={create}
            filtered={items.length > 0}
            change={(item) => setDraft({ kind, item })}
            remove={(item) => remove([item])}
            duplicate={duplicate}
            selected={selected}
            select={select}
            done={setCatalog}
            run={run}
            toggle={toggle}
            active={forwards.active}
            forwardErrors={forwards.forwardErrors}
            boundPorts={forwards.boundPorts}
          />
        )}
        {page === "audit" && loaded && (
          <Suspense fallback={<p className="muted">{t("Loading…")}</p>}>
            <Audit hosts={hosts} sidebarCollapsed={!sidebar} onToggleSidebar={toggleSidebar} temporary={catalog.temporary} />
          </Suspense>
        )}
        {page === "settings" && loaded && (
          <Suspense fallback={<p className="muted">{t("Loading…")}</p>}>
            <SettingsPage
              catalog={catalog}
              update={setCatalog}
              onImport={() => setImporting("tamio")}
              ask={ask}
              report={report}
              section={section}
              onSectionChange={setSection}
              sidebarCollapsed={!sidebar}
              onToggleSidebar={toggleSidebar}
            />
          </Suspense>
        )}
        <Suspense fallback={<p className="muted">{t("Loading…")}</p>}>
          <TerminalDeck shells={shells} page={page} split={visibleSplit} update={setSplit} focus={go}
            switchDevice={(id) => { go(id); setSplitting(true) }}
            label={terminalLabel} close={(id) => void closeSessions([id])}>
            {(s, shown) => (
            <TerminalPane
              key={s.id}
              shell={s}
              active={!background && page === s.id}
              visible={!background && shown}
              canReconnect={canReconnect}
              snippets={catalog.snippets}
              font={prefs.font}
              label={terminalLabel(s)}
              metric={s.id === page && s.host && canReconnect(s) ? metrics[s.host] : undefined}
              editSnippet={(item) => setDraft({ kind: "snippet", item })}
              onReady={(banner, account) => noteConnection(s, banner, account)}
              onDirectory={(path, account) => {
                if (s.host && canReconnect(s)) directoryChanged(s.host, path, account)
              }}
              onClose={() => void closeSessions([s.id])}
              onTitle={(title) => dispatch({ type: "title", id: s.id, title })}
              onState={(state) => dispatch({ type: "state", id: s.id, state })}
            />
            )}
          </TerminalDeck>
        </Suspense>
        {splitting && selectedShell && owner && (
          <SourcePicker
            title={visibleSplit ? t("Switch device") + " · " + (page === visibleSplit.first ? 1 : 2) : undefined}
            hosts={hosts.filter((h) => protocolsForCategory(h, "terminal").length)}
            close={() => setSplitting(false)}
            shortcuts={
              <div className="splitPicker">
                {visibleSplit && <small>{t("The current session stays open in the sidebar.")}</small>}
                {shells.some((s) => s.id !== page && s.id !== partner && states[s.id] !== "ended") && (
                  <div className="splitSessions" role="group" aria-label={t("Open sessions")}>
                    <small>{t("Open sessions")}</small>
                    {shells.map((s, i) => s.id !== page && s.id !== partner && states[s.id] !== "ended" && (
                      <button key={s.id} title={terminalLabel(s)} onClick={() => {
                        setSplit((old) => pairTerminal(old, page, s.id))
                        go(s.id)
                      }}>
                        <span>{i + 1}</span><bdi>{terminalLabel(s)}</bdi>
                      </button>
                    ))}
                  </div>
                )}
                <div className="inline">
                  {selectedShell.host && <button className="border" disabled={!canReconnect(selectedShell)}
                    onClick={() => { setSplitting(false); duplicateShell(owner, page, page) }}>
                    {t("Same server")}
                  </button>}
                  <button className="border" onClick={() => { setSplitting(false); shell(undefined, { splitFrom: page }) }}>
                    {t("Local Terminal")}
                  </button>
                </div>
              </div>
            }
            choose={(id) => {
              setSplitting(false)
              const target = hosts.find((h) => h.id === id)
              const selected = target && rememberedProtocol(target, "terminal")
              if (target && selected) enable(routedHost(target, selected), () => shell(target, { protocol: selected, splitFrom: page }))
            }}
          />
        )}
        {files.map((route) => {
          const parsed = parseProtocolRoute(route, "files")
          if (!parsed) return null
          const active = page === route
          return (
          <div key={route} className="filesPage" hidden={!active}>
            <Suspense fallback={<p className="muted">{t("Loading…")}</p>}>
              <FilesPane
                start={workspaces.positions[route]}
                onFolder={(index, path) => workspaces.positionsChanged(route, index ? { remote: path } : { local: path })}
                host={parsed.host}
                protocol={parsed.protocol}
                hosts={hosts}
                identities={catalog.identities}
                known={catalog.known}
                enable={enable}
                active={active}
                openTerminal={(h, path, account?: string) =>
                  enable(h, () => shell(h, { force: true, directory: path, account }))
                }
                directories={directories}
              />
            </Suspense>
          </div>
          )
        })}
        {desktops.map((route) => {
          const parsed = parseProtocolRoute(route, "desktop")
          const host = parsed && hosts.find((item) => item.id === parsed.host)
          if (!parsed || !host || !desktopProtocols.has(parsed.protocol)) return null
          return (
            <div key={route} className="desktopPage" hidden={page !== route}>
              <Suspense fallback={<p className="muted">{t("Loading…")}</p>}>
                <DesktopPane
                  host={host}
                  protocol={parsed.protocol}
                  active={!background && page === route}
                  onClose={() => void closeSessions([route])}
                />
              </Suspense>
            </div>
          )
        })}
        {monitors.map((id) => {
          const base = hosts.find((h) => h.id === id)
          const host = base && enabledProtocols(base).includes("ssh") ? routedHost(base, "ssh") : undefined
          const pin = host && catalog.known[endpoint(host)]
          return (
            <div key={id} className="monitorRoute" hidden={page !== monitorRoute(id)}>
              {host && pin && host.auth !== "pending" ? (
                <Monitor
                  initialTab={workspaces.positions[monitorRoute(id)]?.tab}
                  onTab={tab => workspaces.positionsChanged(monitorRoute(id), { tab })}
                  key={[endpoint(host), host.username, pin].join("/")}
                  host={host}
                  onContainer={act.container}
                  active={!background && page === monitorRoute(id)}
                  onReady={(banner) => touch(host, banner)}
                />
              ) : (
                <div className="empty">
                  <p>{t("Server unavailable")}</p>
                  {host && (
                    <button className="border" onClick={() => monitor(host)}>
                      {t("Reconnect")}
                    </button>
                  )}
                </div>
              )}
            </div>
          )
        })}
      </div>
      {draft && (
        <Suspense fallback={null}>
          <EditorModal
            draft={draft}
            onIdentityCreated={setNewIdentityId}
            catalog={savedCatalog}
            done={done}
            close={closeDraft}
            onCatalogChange={setCatalog}
            startForward={startForward}
            boundPort={draft.item ? forwards.boundPorts[draft.item.id] : undefined}
          />
        </Suspense>
      )}
      {picking && <TerminalPicker hosts={hosts} openMany={act.openMany} close={() => setPicking(false)} />}
      {importing && (
        <Suspense fallback={null}>
          <ImportModal
            initialSource={importing === "ssh" ? "ssh" : undefined}
            catalog={catalog}
            done={done}
            close={() => setImporting(undefined)}
          />
        </Suspense>
      )}
      {menu && (
        <HostActions
          menu={hostMenu}
          host={menu}
          act={act}
          close={() => setMenu(undefined)}
          forget={enabledProtocols(menu).includes("ssh") && catalog.known[endpoint(routedHost(menu, "ssh"))]
            ? () => forget(routedHost(menu, "ssh"))
            : undefined}
          existing={preferred(menu)}
          go={go}
          newTerminal={() => void openTerminal(menu, true)}
          copy={clipboard.copy}
          copySSH={clipboard.copySSH}
          pin={setPin}
          change={() => setDraft({ kind: "host", item: menu })}
          duplicate={() => duplicate(menu)}
          remove={() => remove([menu])}
        />
      )}
      {snippet && (
        <Suspense fallback={null}>
          <BatchSnippetModal
            snippet={snippet}
            catalog={catalog}
            ensureVerified={ensureVerified}
            close={() => run(undefined)}
          />
        </Suspense>
      )}
      {welcome && !background && (
        <Suspense fallback={null}>
          <WelcomeModal accept={() => setWelcome(false)} />
        </Suspense>
      )}
      {clipboard.notice}
      {dialog}
      {updateWait.prompt}
      {busy && (
        <div role="status" className="notice">
          {busy}
        </div>
      )}
      {error && !nativeError && (
        <Modal title="TamioX" close={() => setError("")}>
          <p className="message">{error}</p>
          <footer>
            <button className="primary" onClick={() => setError("")}>
              {t("OK")}
            </button>
          </footer>
        </Modal>
      )}
      {workspaces.panel && workspaces.book && (
        <Workbench start={workspaces.panel} book={workspaces.book} layout={workspaces.layout}
          update={workspaces.update} blocked={workspaces.blocked} close={() => workspaces.open(undefined)}
          owners={owners} catalog={catalog} go={go} connect={openSavedHost}
          local={() => shell()} preview={item => setDraft({ kind: "snippet", item })}
          restore={(layout, selected) => void restoreWorkspace(layout, selected).catch(report)}
          tmux={(host, tmux, createTmux) => enable(routedHost(host, "ssh"), () =>
            shell(host, { protocol: "ssh", tmux: tmux || undefined, createTmux, force: true }))} />
      )}
    </main>
    </Environments.Provider>
    </AlertSettings.Provider>
  )
}

document.documentElement.dataset.platform = mac
  ? "mac"
  : navigator.platform.startsWith("Win")
    ? "windows"
    : "linux"
function render() {
  createRoot(document.getElementById("root")!).render(<AgentMode standard={<App />} />)
}
// The Chinese dictionaries load on demand. Render once the saved language is
// ready so the first paint is already translated.
void applyLanguage(getPreferences().language).then(render, render)
