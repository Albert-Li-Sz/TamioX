import type { Shell } from "./Terminal"
import type { Catalog, Host } from "./model"

export type SessionState = "connecting" | "ready" | "ended"
export type RouteKind = "terminal" | "files" | "monitor"
export interface Route {
  id: string
  tool: RouteKind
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
export const fileRoute = (id: string) => "files-" + id
export const monitorRoute = (id: string) => "monitor-" + id

export function ownersFor(catalog: Catalog, shells: Shell[], files: string[], monitors: string[]) {
  const map = new Map<string, Owner>()
  const hosts = new Map(catalog.hosts.map((h) => [h.id, h]))
  function insert(id: string, route: Route) {
    const owner = map.get(id) ?? { id, host: hosts.get(id), routes: [] as Route[] }
    owner.routes.push(route)
    map.set(id, owner)
  }
  for (const shell of shells) insert(shell.host || shell.id, { id: shell.id, tool: "terminal", shell })
  for (const id of files) insert(id, { id: fileRoute(id), tool: "files" })
  for (const id of monitors) insert(id, { id: monitorRoute(id), tool: "monitor" })
  return [...map.values()]
}

export function lastSession(owner: Owner, recent: string[], tool?: RouteKind) {
  const choices = owner.routes.filter((r) => !tool || r.tool === tool)
  return recent.find((id) => choices.some((r) => r.id === id)) ?? choices[0]?.id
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
