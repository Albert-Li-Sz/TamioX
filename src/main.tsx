import "./style.css"
import { lazy, Suspense, useEffect, useRef, useState } from "react"
import { createRoot } from "react-dom/client"
import { flushSync } from "react-dom"
import { AgentMode } from "./Agent"
import { call, desktop, edit, load, t } from "./api"
import { BatchSnippet } from "./BatchSnippet"
import { topDialog } from "./EditorFrame"
import { useForwards, useNativeEvent, useQuestions } from "./desktopHooks"
import { Editor, Modal, type Draft } from "./Editor"
import {
  cancelTransfers,
  Files,
  hasActiveTransfers,
  reconcileFileTransfers,
  stopTransfersForQuit,
} from "./Files"
import { transfers as transferQueue } from "./FileTransfers"
import { loginAccounts, loginOptions } from "./fileOperations"
import { activeTransfer } from "./fileQueue"
import { Home, Manage, useMetrics } from "./Home"
import { Import } from "./Import"
import { useCopy, type ServerActions } from "./ManagementControls"
import { matchesHost } from "./managementModel"
import {
  empty,
  endpoint,
  quick,
  type Catalog,
  type Forward,
  type Host,
  type Item,
  type Kind,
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
  ownersFor,
  type Owner,
  type RouteKind,
  type SessionState,
} from "./sessionModel"
import { Sidebar } from "./Sidebar"
import type { SettingsSection } from "./Settings"
import type { Shell } from "./Terminal"
import { checkForUpdates, useUpdateChecks } from "./Updates"
import { useTray } from "./useTray"
import { HostActions, WorkspaceToolbar } from "./WorkspaceToolbar"

const TerminalPane = lazy(() => import("./Terminal").then((m) => ({ default: m.TerminalPane })))
const SettingsPage = lazy(() => import("./Settings").then((m) => ({ default: m.SettingsPage })))
const mac = navigator.platform.startsWith("Mac")
const mainPlaces = ["home", ...Object.keys(kindsMap), "settings"]

function App() {
  const [catalog, renderCatalog] = useState<Catalog>(empty)
  const current = useRef(catalog)
  const [loaded, setLoaded] = useState(false),
    [failure, setFailure] = useState("")
  const [error, setError] = useState(""),
    [busy, setBusy] = useState("")
  const [page, setPage] = useState("home"),
    [sidebar, setSidebar] = useState(true)
  const [section, setSection] = useState<SettingsSection>("general")
  const [search, setSearch] = useState(""),
    [groupsByPage, setGroups] = useState<Record<string, string>>({})
  const [selected, select] = useState<string[]>([]),
    [draft, setDraft] = useState<Draft>()
  const [importing, setImporting] = useState(false),
    [menu, setMenu] = useState<Host>()
  const [snippet, run] = useState<Snippet>()
  const [shells, setShells] = useState<Shell[]>([]),
    [files, setFiles] = useState<string[]>([]),
    [monitors, setMonitors] = useState<string[]>([])
  const [recent, setRecent] = useState<string[]>([]),
    lastPlace = useRef("home")
  const [states, setStates] = useState<Record<string, SessionState>>({})
  const [titles, setTitles] = useState<Record<string, string>>({})
  const [directories, setDirectories] = useState<
    Record<string, { path: string; serial: number; account?: string }>
  >({})
  const quitting = useRef(false)
  const prefs = usePreferences()
  const [background, setBackground] = useState(desktop)
  const readings = useMetrics(catalog, prefs.monitor, background, touch)
  const metrics = prefs.monitor && !background ? readings : {}
  const clipboard = useCopy()
  const { ask, confirm, dialog } = useQuestions()
  const report = (e: unknown) => {
    setBusy("")
    setError(t(String(e)))
  }
  const forwards = useForwards(report)
  useTray(catalog, readings, shells, !background && shells.some((s) => s.id === page))
  useUpdateChecks(loaded)
  const owners = ownersFor(catalog, shells, files, monitors)
  const owner = owners.find((o) => o.routes.some((r) => r.id === page))
  const selectedShell = shells.find((s) => s.id === page)
  const main = mainPlaces.includes(page)
  const manage = Object.hasOwn(kindsMap, page)
  const kind = manage ? (page as Kind) : "host"
  const items: Item[] = catalog[kindsMap[kind]]
  const groups = main
    ? [...new Set(items.map((item) => ("group" in item ? item.group : "")).filter(Boolean))].sort((a, b) =>
        a.localeCompare(b),
      )
    : []
  const group = groups.includes(groupsByPage[page]) ? groupsByPage[page] : ""
  const filtered = items.filter((item) => {
    if (group && "group" in item && item.group !== group) return false
    if (!search.trim()) return true
    if ("address" in item) return matchesHost(item, search)
    const linked = "host" in item ? catalog.hosts.find((h) => h.id === item.host) : undefined
    const haystack = [...Object.values(item), linked?.name, linked?.address, forwards.boundPorts[item.id]]
      .join(" ")
      .toLowerCase()
    return search
      .toLowerCase()
      .trim()
      .split(/\s+/)
      .every((word) => haystack.includes(word))
  })

  function setCatalog(data: Catalog) {
    if ((data.generation ?? 0) < (current.current.generation ?? 0)) return
    reconcileFileTransfers(data)
    const dirty = new Set<string>()
    const next = new Map(data.hosts.map((h) => [h.id, h]))
    for (const h of current.current.hosts) {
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
    setDirectories((old) => {
      const retired = new Set(dirty)
      for (const [id, { account }] of Object.entries(old)) {
        const host = next.get(id)
        if (!host || !account || !loginAccounts(host, data.identities).has(account)) retired.add(id)
      }
      return retired.size ? without(old, retired) : old
    })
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
    if (!background || !(files.length || monitors.length)) return
    const closeIdle = () => {
      const closing = monitors.map(monitorRoute)
      if (!hasActiveTransfers()) closing.push(...files.map(fileRoute))
      if (closing.length) finishClose(new Set(closing))
    }
    closeIdle()
    if (files.length && hasActiveTransfers()) return transferQueue.subscribe(closeIdle)
  }, [background, files, monitors])
  useNativeEvent("app-quit", () => void requestQuit())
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
    if (mainPlaces.includes(next)) lastPlace.current = next
    else setRecent((old) => [next, ...old.filter((id) => id !== next)])
    setPage(next)
    setSearch("")
    select([])
  }

  function changeSearch(value: string) {
    select([])
    setSearch(value)
  }
  function groupBy(value: string) {
    select([])
    setGroups((prev) => ({ ...prev, [page]: value }))
  }
  function toggleSidebar() {
    setSidebar((open) => !open)
  }
  function about() {
    setSection("about")
    go("settings")
  }
  function create() {
    const initial = kind === "host" ? { group, ...(search ? quick(search) : undefined) } : undefined
    setDraft({ kind, initial })
  }
  function done(next: Catalog, open?: Host) {
    setCatalog(next)
    setDraft(undefined)
    groupBy("")
    changeSearch("")
    if (open) enable(open, () => shell(open))
  }
  async function editBackground(kind: string, data: unknown) {
    const before = current.current
    const next = await edit(kind, data)
    setCatalog(next.generation != null || before === current.current ? next : await load())
  }
  function setPin(host: Host, pinned = !host.pinned) {
    void editBackground("pin", { id: host.id, pinned }).catch(report)
  }

  const checking = useRef(new Map<string, Promise<boolean>>())
  const opening = useRef(new Set<string>())
  function currentHost(h: Host) {
    const target = current.current.hosts.find((host) => host.id === h.id)
    return target &&
      endpoint(target) === endpoint(h) &&
      target.username === h.username &&
      loginOptions(h) === loginOptions(target)
      ? target
      : undefined
  }
  async function verify(h: Host) {
    const key = endpoint(h)
    const target = currentHost(h)
    if (!target) {
      report("Server changed.")
      return false
    }
    if (target.auth === "pending") {
      setDraft({ kind: "host", item: target })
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
  function enable(h: Host, fn: () => void) {
    setMenu(undefined)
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
    }: { force?: boolean; directory?: string; container?: Shell["container"]; account?: string } = {},
  ) {
    const id = crypto.randomUUID()
    const binding = h
      ? {
          host: h.id,
          endpoint: endpoint(h),
          username: h.username,
          pin: current.current.known[endpoint(h)],
          account,
        }
      : undefined
    if (h && (!currentHost(h) || !binding?.pin)) return report("Server changed.")
    const next: Shell = {
      id,
      binding,
      loginOptions: h && loginOptions(h),
      host: h?.id,
      name: h?.name ?? t("Local Terminal"),
      container,
      directory,
    }
    setShells((old) => [...old, next])
    if (!h || force || getPreferences().openSession) go(id)
  }
  function showFiles(h: Host) {
    enable(h, () => {
      setFiles((prev) => (prev.includes(h.id) ? prev : [...prev, h.id]))
      go(fileRoute(h.id))
    })
  }
  function monitor(h: Host) {
    enable(h, () => {
      setMonitors((prev) => (prev.includes(h.id) ? prev : [...prev, h.id]))
      go(monitorRoute(h.id))
    })
  }
  function selectTool(o: Owner, tool: RouteKind) {
    const id = lastSession(
      { ...o, routes: o.routes.filter((r) => !r.shell || canReconnect(r.shell)) },
      recent,
      tool,
    )
    if (id) go(id)
    else if (o.host) {
      const h = o.host
      if (tool === "terminal") enable(h, () => shell(h, { force: true }))
      if (tool === "files") showFiles(h)
      if (tool === "monitor") monitor(h)
    }
  }
  function duplicateShell(o: Owner, id?: string) {
    const host = o.host
    if (!host) {
      if (o.routes.some((r) => r.shell && !r.shell.host)) shell()
      else report("Server unavailable")
      return
    }
    const route = o.routes.find((r) => r.id === (id ?? lastSession(o, recent, "terminal")))
    if (route?.shell && !canReconnect(route.shell)) return report("Server changed.")
    enable(host, () =>
      shell(host, {
        force: true,
        directory: route?.shell?.directory,
        container: route?.shell?.container,
        account: route?.shell?.binding?.account,
      }),
    )
  }
  function canReconnect(s: Shell) {
    if (!s.host) return true
    const host = current.current.hosts.find((h) => h.id === s.host)
    const prior = s.binding
    return (
      !!host &&
      !!prior &&
      prior.host === s.host &&
      s.loginOptions === loginOptions(host) &&
      host.auth !== "pending" &&
      host.username === prior.username &&
      (!prior.account || loginAccounts(host, current.current.identities).has(prior.account)) &&
      endpoint(host) === prior.endpoint &&
      current.current.known[prior.endpoint] === prior.pin
    )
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
      setShells((old) =>
        old.map((item) =>
          item.id === s.id && item.binding ? { ...item, binding: { ...item.binding, account } } : item,
        ),
      )
    const h = current.current.hosts.find((h) => h.id === s.host)
    if (h) touch(h, banner)
  }
  function touch(h: Host, banner?: string) {
    void editBackground("touch", { id: h.id, endpoint: endpoint(h), banner }).catch(report)
  }
  function directoryChanged(h: string, path: string, account?: string) {
    const host = current.current.hosts.find((item) => item.id === h)
    if (!host || !account || !loginAccounts(host, current.current.identities).has(account)) return
    setDirectories((old) =>
      old[h]?.path === path && old[h].account === account
        ? old
        : { ...old, [h]: { path, account, serial: (old[h]?.serial ?? 0) + 1 } },
    )
  }
  function duplicate(item: Item) {
    const type: Kind =
      "address" in item ? "host" : "code" in item ? "snippet" : "destination" in item ? "forward" : "identity"
    const name = copyName(catalog[kindsMap[type]], item.name, t("copy"))
    void edit("copy" + type, { id: item.id, newId: crypto.randomUUID(), name })
      .then(done)
      .catch(report)
  }
  function startForward(rule: Forward, next = current.current) {
    const h = next.hosts.find((h) => h.id === rule.host)
    if (!h) return report("Server unavailable")
    enable(h, () => void forwards.start(rule.id).catch(report))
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
    ask(() => ({
      title: t("Delete") + (items.length > 1 ? " · " + items.length : ""),
      label: t("Delete"),
      danger: true,
      body: items.map((item) => ("address" in item ? displayName(item) : item.name)).join("\n"),
      act: () =>
        void (async () => {
          for (const item of items) if (forwards.active[item.id]) await forwards.stop(item.id)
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
      label: rules.length ? t("Delete Servers and Forwards") : t("Delete"),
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
              t(
                "These port forwards will also be deleted. To keep a rule, assign it to another server first.",
              ),
              ...rules.map((f) =>
                [f.name, t(f.remote ? "Remote" : "Local"), String(f.listen)].filter(Boolean).join(" · "),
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
    if (opening.current.has(h.id)) return
    opening.current.add(h.id)
    try {
      const active = preferred(h)
      if (active && !another) return go(active)
      if (
        active &&
        !(await confirm(() => ({
          title: t("Open another terminal?"),
          body: t("{server} already has a terminal open.").replace("{server}", displayName(h)),
          label: t("Open Another"),
        })))
      )
        return
      if (await ensureVerified(h)) shell(h)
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
    open: (h) => void openTerminal(h),
    files: showFiles,
    monitor,
    more: setMenu,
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
      for (const h of hosts) if (h.auth !== "pending") await openTerminal(h, true)
      const pending = hosts.find((h) => h.auth === "pending")
      if (pending) setDraft({ kind: "host", item: pending })
    },
    removeMany: remove,
  }

  async function closeSessions(ids: string[]) {
    const closing = new Set(ids)
    const transfers = files.filter((id) => closing.has(fileRoute(id)) && hasActiveTransfers(id))
    const live = shells.some((s) => closing.has(s.id) && states[s.id] !== "ended")
    if (transfers.length || (prefs.confirmClose && live)) {
      const ok = await confirm(() => ({
        title: t(ids.length > 1 ? "Close selected sessions?" : "Close this session?"),
        body: transfers.length
          ? t("Closing will cancel the active transfers in these file views.")
          : t("The terminal connection will close. Running programs may stop."),
        label: t("Close"),
        danger: true,
      }))
      if (!ok) return
    }
    for (const id of transfers) cancelTransfers(id)
    finishClose(closing)
  }
  function finishClose(closing: Set<string>) {
    const next = fallbackPage(page, closing, owners, recent, lastPlace.current)
    setShells((old) => old.filter((s) => !closing.has(s.id)))
    setFiles((old) => old.filter((id) => !closing.has(fileRoute(id))))
    setMonitors((old) => old.filter((id) => !closing.has(monitorRoute(id))))
    setStates((old) => without(old, closing))
    setTitles((old) => without(old, closing))
    setRecent((old) => old.filter((id) => !closing.has(id)))
    if (next !== page) go(next)
  }
  async function requestQuit() {
    if (quitting.current) return
    quitting.current = true
    try {
      const transfers = hasActiveTransfers()
      const live =
        shells.some((s) => states[s.id] !== "ended") || Object.keys(forwards.active).length > 0 || !!snippet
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
      await call("quit_app")
    } catch (e) {
      report(e)
    } finally {
      quitting.current = false
    }
  }

  function navigate(action: string) {
    const modal = topDialog()
    if (modal) {
      if (action === "close" || action === "close-window")
        modal.dispatchEvent(new Event("cancel", { cancelable: true }))
      return
    }
    if (mainPlaces.includes(action)) return go(action)
    switch (action) {
      case "about":
        return about()
      case "updates":
        flushSync(about)
        void checkForUpdates()
        return
      case "terminal":
        return shell()
      case "new-server":
        return setDraft({ kind: "host" })
      case "open-terminals":
        flushSync(() => go("host"))
        window.dispatchEvent(new Event("open-terminals"))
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
    if (name === "host") act.open(h)
    if (name === "monitor") monitor(h)
    if (name === "pin" || name === "unpin") setPin(h, name === "pin")
  }

  useEffect(() => {
    function key(e: KeyboardEvent) {
      if (e.defaultPrevented || e.isComposing || document.querySelector("dialog[open]")) return
      const target = e.target as Element
      if (e.key === "Escape" && main && page !== "settings") {
        changeSearch("")
        return
      }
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
    <main className={"layout" + (sidebar ? "" : " collapsed")}>
      {sidebar && (
        <Sidebar
          page={page}
          catalog={catalog}
          groups={owners}
          go={go}
          recent={recent}
          titles={titles}
          states={states}
          canReconnect={canReconnect}
          toggle={toggleSidebar}
          selectTool={selectTool}
          close={closeSessions}
          duplicate={duplicateShell}
          local={() => shell()}
          updates={about}
        />
      )}
      <div className="main">
        {page !== "settings" && (
          <WorkspaceToolbar
            page={page}
            sidebar={sidebar}
            reveal={toggleSidebar}
            catalog={catalog}
            owner={owner}
            canDuplicate={!selectedShell || canReconnect(selectedShell)}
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
            showImport={() => setImporting(true)}
            create={create}
            enter={() => {
              if (kind === "host" && search) {
                if (filtered.length === 1) act.open(filtered[0] as Host)
                else if (quick(search)) create()
              }
            }}
          />
        )}
        {failure && (
          <div className="error">
            {failure} <button onClick={reload}>{t("Retry")}</button>
          </div>
        )}
        {loaded && page === "home" && (
          <Home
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
        {loaded && manage && (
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
        {page === "settings" && loaded && (
          <Suspense fallback={<p className="muted">{t("Loading…")}</p>}>
            <SettingsPage
              catalog={catalog}
              update={setCatalog}
              onImport={() => setImporting(true)}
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
          {shells.map((s) => (
            <TerminalPane
              key={s.id}
              shell={s}
              active={!background && page === s.id}
              canReconnect={canReconnect}
              snippets={catalog.snippets}
              font={prefs.font}
              label={terminalLabel(s)}
              metric={s.host && canReconnect(s) ? metrics[s.host] : undefined}
              editSnippet={(item) => setDraft({ kind: "snippet", item })}
              onReady={(banner, account) => noteConnection(s, banner, account)}
              onDirectory={(path, account) => {
                if (s.host && canReconnect(s)) directoryChanged(s.host, path, account)
              }}
              onClose={() => void closeSessions([s.id])}
              onTitle={(title) => setTitles((old) => (old[s.id] === title ? old : { ...old, [s.id]: title }))}
              onState={(state) => setStates((old) => (old[s.id] === state ? old : { ...old, [s.id]: state }))}
            />
          ))}
        </Suspense>
        {files.map((id) => (
          <div key={id} className="filesPage" hidden={page !== fileRoute(id)}>
            <Files
              host={id}
              hosts={hosts}
              identities={catalog.identities}
              known={catalog.known}
              enable={enable}
              active={page === fileRoute(id)}
              openTerminal={(h, path, account?: string) =>
                enable(h, () => shell(h, { force: true, directory: path, account }))
              }
              directories={directories}
            />
          </div>
        ))}
        {monitors.map((id) => {
          const host = hosts.find((h) => h.id === id)
          const pin = host && catalog.known[endpoint(host)]
          return (
            <div key={id} className="monitorRoute" hidden={page !== monitorRoute(id)}>
              {host && pin && host.auth !== "pending" ? (
                <Monitor
                  key={[endpoint(host), host.username, pin].join("/")}
                  host={host}
                  onContainer={act.container}
                  onReady={() => touch(host)}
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
        <Editor
          draft={draft}
          catalog={catalog}
          done={done}
          close={() => setDraft(undefined)}
          onCatalogChange={setCatalog}
          startForward={startForward}
          boundPort={draft.item ? forwards.boundPorts[draft.item.id] : undefined}
        />
      )}
      {importing && <Import catalog={catalog} done={done} close={() => setImporting(false)} />}
      {menu && (
        <HostActions
          host={menu}
          act={act}
          close={() => setMenu(undefined)}
          forget={catalog.known[endpoint(menu)] ? () => forget(menu) : undefined}
          existing={preferred(menu)}
          go={go}
          newTerminal={() => enable(menu, () => shell(menu, { force: true }))}
          copy={clipboard.copy}
          copySSH={clipboard.copySSH}
          pin={setPin}
          change={() => setDraft({ kind: "host", item: menu })}
          duplicate={() => duplicate(menu)}
          remove={() => remove([menu])}
        />
      )}
      {snippet && (
        <BatchSnippet
          snippet={snippet}
          catalog={catalog}
          ensureVerified={ensureVerified}
          close={() => run(undefined)}
        />
      )}
      {clipboard.notice}
      {dialog}
      {busy && (
        <div role="status" className="notice">
          {busy}
        </div>
      )}
      {error && (
        <Modal title="TamioX" close={() => setError("")}>
          <p className="message">{error}</p>
          <footer>
            <button className="primary" onClick={() => setError("")}>
              {t("OK")}
            </button>
          </footer>
        </Modal>
      )}
    </main>
  )
}

function without<T>(record: Record<string, T>, closed: Set<string>) {
  return Object.fromEntries(Object.entries(record).filter(([id]) => !closed.has(id)))
}

document.documentElement.dataset.platform = mac
  ? "mac"
  : navigator.platform.startsWith("Win")
    ? "windows"
    : "linux"
createRoot(document.getElementById("root")!).render(<AgentMode standard={<App />} />)
