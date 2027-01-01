import type { Shell } from "./Terminal"
import { endpoint, enabledProtocols, hostForProtocol, type Catalog, type Host, type Protocol } from "./model.ts"
import { loginAccounts, loginOptions } from "./fileOperations.ts"

export type SessionState = "connecting" | "ready" | "ended"
export type RouteKind = "terminal" | "files" | "desktop" | "monitor"
export interface Route {
  id: string
  tool: RouteKind
  protocol?: Protocol
  shell?: Shell
}
export interface Owner {
  id: string
  host?: Host
  routes: Route[]
}
export const kindsMap = {
  host: "hosts",
  identity: "identities",
  snippet: "snippets",
  forward: "forwards",
} as const
// Keep the original SSH route stable so restored workspaces and existing
// transfer records continue to resolve. Other file protocols carry their
// protocol in the route because the same host may have several file services.
export const fileRoute = (id: string, protocol?: Protocol) =>
  !protocol || protocol === "ssh" ? "files-" + id : `files:${id}:${protocol}`
export const desktopRoute = (id: string, protocol: Protocol = "vnc") => `desktop:${id}:${protocol}`
export const monitorRoute = (id: string) => "monitor-" + id

export function parseProtocolRoute(id: string, kind: "files" | "desktop") {
  const prefix = kind + ":"
  if (!id.startsWith(prefix)) {
    if (kind === "files" && id.startsWith("files-")) return { host: id.slice("files-".length), protocol: "ssh" as Protocol }
    return undefined
  }
  const value = id.slice(prefix.length)
  const separator = value.lastIndexOf(":")
  if (separator < 1) return undefined
  return { host: value.slice(0, separator), protocol: value.slice(separator + 1) as Protocol }
}

export function ownersFor(
  catalog: Catalog,
  shells: Shell[],
  files: string[],
  monitors: string[],
  desktops: string[] = [],
) {
  const map = new Map<string, Owner>()
  const hosts = new Map(catalog.hosts.map((h) => [h.id, h]))
  function insert(id: string, route: Route) {
    const owner = map.get(id) ?? { id, host: hosts.get(id), routes: [] as Route[] }
    owner.routes.push(route)
    map.set(id, owner)
  }
  for (const shell of shells)
    insert(shell.host || shell.id, {
      id: shell.id,
      tool: "terminal",
      protocol: (shell.binding?.protocol as Protocol | undefined) ?? "ssh",
      shell,
    })
  for (const id of files) {
    const route = parseProtocolRoute(id, "files")
    if (route) insert(route.host, { id, tool: "files", protocol: route.protocol })
    else insert(id, { id: fileRoute(id), tool: "files", protocol: "ssh" })
  }
  for (const id of desktops) {
    const route = parseProtocolRoute(id, "desktop")
    if (route) insert(route.host, { id, tool: "desktop", protocol: route.protocol })
    else insert(id, { id: desktopRoute(id), tool: "desktop", protocol: "vnc" })
  }
  for (const id of monitors) insert(id, { id: monitorRoute(id), tool: "monitor" })
  return [...map.values()]
}

export function lastSession(owner: Owner, recent: string[], tool?: RouteKind, protocol?: Protocol) {
  const choices = owner.routes.filter(
    (r) => (!tool || r.tool === tool) && (!protocol || r.protocol === protocol),
  )
  return recent.find((id) => choices.some((r) => r.id === id)) ?? choices[0]?.id
}

export function reconnectable(shell: Shell, catalog: Catalog) {
  if (!shell.host) return true
  const prior = shell.binding
  const base = catalog.hosts.find((host) => host.id === shell.host)
  const selected = (prior?.protocol as Protocol | undefined) ?? "ssh"
  if (!base || !prior || !enabledProtocols(base).includes(selected)) return false
  const host = hostForProtocol(base, selected)
  return (
    prior.host === shell.host &&
    shell.loginOptions === loginOptions(host) &&
    host.auth !== "pending" &&
    host.username === prior.username &&
    (!prior.account || loginAccounts(host, catalog.identities).has(prior.account)) &&
    endpoint(host) === prior.endpoint &&
    (selected !== "ssh" || catalog.known[prior.endpoint] === prior.pin)
  )
}

export function selectionRows(owners: Owner[]) {
  return owners.flatMap((owner) => {
    const terminals = owner.routes.filter((r) => r.shell)
    const group = {
      key: "group-" + owner.id,
      owner,
      route: undefined as Route | undefined,
      ids: owner.routes.map((r) => r.id),
    }
    if (terminals.length < 2) return [group]
    return [group, ...terminals.map((route) => ({ key: route.id, owner, route, ids: [route.id] }))]
  })
}

export function selectedSessions(owners: Owner[], keys: string[]) {
  const selection = new Set(keys)
  return [
    ...new Set(
      selectionRows(owners)
        .filter((r) => selection.has(r.key))
        .flatMap((r) => r.ids),
    ),
  ]
}

export function fallbackPage(page: string, closing: Set<string>, lastPlace: string) {
  return closing.has(page) ? lastPlace : page
}

// A group remembers one active route. Once it closes, selecting the group
// uses its first remaining tool without affecting other groups' choices.
export function recentAfterClose(owners: Owner[], recent: string[], closing: Set<string>) {
  const byRoute = new Map<string, Owner>()
  for (const owner of owners) {
    for (const route of owner.routes) byRoute.set(route.id, owner)
  }
  const reset = new Map<Owner, boolean>()
  return recent.filter((id) => {
    const owner = byRoute.get(id)
    if (!owner) return !closing.has(id)
    if (!reset.has(owner)) reset.set(owner, closing.has(id))
    return !reset.get(owner) && !closing.has(id)
  })
}

export function copyName(items: { name: string }[], name: string, suffix: string) {
  const initial = [name.trim(), suffix].filter(Boolean).join(" ")
  const names = new Set(items.map((item) => item.name))
  if (!names.has(initial)) return initial
  let n = 2
  while (names.has(initial + " " + n)) n++
  return initial + " " + n
}

// Shift changes printed punctuation and digits. Use their physical key codes for
// application shortcuts so Ctrl+Shift+1 still works on a US keyboard.
export function desktopShortcut(
  key: Pick<KeyboardEvent, "key" | "code" | "ctrlKey" | "metaKey" | "altKey" | "shiftKey">,
  terminal: boolean,
  nativeMac: boolean,
) {
  const { ctrlKey, metaKey, altKey, shiftKey, code } = key
  if (!ctrlKey && !metaKey) return
  if (terminal && !metaKey && !shiftKey) return
  const letter =
    code === "Comma"
      ? ","
      : /^Digit[1-5]$/.test(code)
        ? code.slice(-1)
        : /^Key[A-Z]$/.test(code)
          ? code.slice(3).toLowerCase()
          : key.key.toLowerCase()
  // Cocoa owns these shortcuts while its application menu is present.
  if (nativeMac) return
  if (altKey) return ctrlKey && shiftKey && letter === "t" ? "open-terminals" : undefined
  if (letter === "t") return shiftKey && (!terminal || metaKey) ? "open-terminals" : "terminal"
  if (letter === "s" && shiftKey) return "toggle-sidebar"
  const actions: Record<string, string> = {
    n: "new-server",
    ",": "settings",
    f: "find",
    w: "close",
    "1": "home",
    "2": "host",
    "3": "identity",
    "4": "snippet",
    "5": "forward",
  }
  return Object.hasOwn(actions, letter) ? actions[letter] : undefined
}

export interface Split {
  first: string
  second: string
  stacked: boolean
  ratio: number
}

export function splitRatio(value: number) {
  return Math.min(80, Math.max(20, Math.round(value)))
}

export function otherPane(split: Split | undefined, page: string) {
  if (page === split?.first) return split.second
  if (page === split?.second) return split.first
}

export type SplitEdge = "left" | "right" | "top" | "bottom"

// Distances are relative to the workspace so all four edges remain reachable in a wide window.
export function splitEdge(x: number, y: number): SplitEdge | undefined {
  if (x < 0 || x > 1 || y < 0 || y > 1) return
  const closest = Math.min(x, 1 - x, y, 1 - y)
  if (closest > 0.38) return
  if (closest === x) return "left"
  if (closest === 1 - x) return "right"
  return closest === y ? "top" : "bottom"
}

export function positionPane(pair: Split, id: string, edge?: SplitEdge): Split {
  const other = otherPane(pair, id)
  if (!edge || !other) return pair
  const first = edge === "left" || edge === "top" ? id : other
  const stacked = edge === "top" || edge === "bottom"
  if (pair.first === first) return { ...pair, stacked }
  return { first, second: pair.first, stacked, ratio: 100 - pair.ratio }
}

export function pairTerminal(pair: Split | undefined, from: string, next: string): Split {
  if (!pair || !otherPane(pair, from)) return { first: from, second: next, stacked: false, ratio: 50 }
  if (pair.first === next || pair.second === next) return pair
  return pair.first === from ? { ...pair, first: next } : { ...pair, second: next }
}

export function draggedRatio(start: number, delta: number, available: number) {
  if (available <= 0) return start
  return Math.min(80, Math.max(20, start + (100 * delta) / available))
}
