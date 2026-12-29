import type { Host, Identity } from "./model"

export const serverChanged = "The server or its trusted key changed. Reconnect before continuing."
export const accountChanged = "The SSH account changed. Reopen the connection."
export function sessionRejected(error: unknown) {
  return String(error) === serverChanged || String(error) === accountChanged
}
// Compare the same login options as ssh::same_connection locally. A symbol
// keeps these client-only details out of serialized Tauri command arguments.
const connectionOptions = Symbol("connectionOptions")
const eligibleAccounts = Symbol("eligibleAccounts")
export function loginOptions(host: Host) {
  return JSON.stringify([host.address, host.auth, host.identity, host.proxy, host.agentSocket, host.agentKey])
}

// A server username overrides the identity's default. Otherwise each enabled
// identity may lead to a different home directory on the same server.
export function loginAccounts(host: Host, identities: Identity[]) {
  const accounts = new Set<string>()
  if (host.auth === "pending") return accounts
  const explicit = host.username.trim() ? host.username : undefined
  if (host.auth === "auto" || host.auth === "identity") {
    for (const identity of identities) {
      if (host.auth === "auto" ? !identity.automatic : host.identity !== identity.id) continue
      const user = explicit ?? identity.username
      if (user?.trim()) accounts.add(user)
      if (explicit) break
    }
  } else if (explicit) accounts.add(explicit)
  return accounts
}

export type Binding = {
  [connectionOptions]?: string
  [eligibleAccounts]?: ReadonlySet<string>
  host: string
  endpoint: string
  username: string
  fingerprint: string
  session?: string
  account?: string
}
export type TerminalDirectory = { path: string; serial: number; account?: string }
export type FileLocation =
  | { host: null; path: string; binding?: never }
  | {
      host: string
      path: string
      binding: Binding
    }
export type VerifiedTargets = ReadonlyMap<string, Binding>

export function fileTargets(
  hosts: Host[],
  known: Record<string, string>,
  endpoint: (host: Host) => string,
  identities: Identity[],
): VerifiedTargets {
  const targets = new Map<string, Binding>()
  for (const host of hosts) {
    const key = endpoint(host)
    const fingerprint = known[key]
    if (!fingerprint) continue
    const accounts = loginAccounts(host, identities)
    if (!accounts.size) continue
    targets.set(host.id, {
      host: host.id,
      endpoint: key,
      username: host.username,
      fingerprint,
      [connectionOptions]: loginOptions(host),
      [eligibleAccounts]: accounts,
    })
  }
  return targets
}

export function sameServer(a?: Binding, b?: Binding) {
  return (
    !!a &&
    !!b &&
    a.host === b.host &&
    a.endpoint === b.endpoint &&
    a.username === b.username &&
    a.fingerprint === b.fingerprint
  )
}

function matchesAccount(binding: Binding, account?: string): account is string {
  return (
    !!account?.trim() &&
    (!binding.username.trim() || binding.username === account) &&
    (!binding[eligibleAccounts] || binding[eligibleAccounts].has(account)) &&
    (binding.account === undefined || binding.account === account)
  )
}

// An automatic login can resolve to different accounts on the same server.
// Constrain the first read to the terminal user, then require an exact match.
export function terminalFolder(
  location?: FileLocation,
  directory?: TerminalDirectory,
): FileLocation | undefined {
  if (!location?.binding || !directory || !directory.path.startsWith("/") || /\p{Cc}/u.test(directory.path))
    return
  const { binding } = location
  if ((binding.session && !binding.account) || !matchesAccount(binding, directory.account)) return
  return { host: location.host, path: directory.path, binding: { ...binding, account: directory.account } }
}

// The SFTP pool accepts one bound login at a time for each catalog ID.
export function replacedSession(previous: FileLocation, next: FileLocation) {
  return (
    previous.host !== null &&
    previous.host === next.host &&
    (previous.binding.session !== next.binding?.session || previous.binding.account !== next.binding?.account)
  )
}

// ID alone cannot distinguish a server restored from a backup under the
// same ID, a different login, or a replacement host key.
export function validLocation(location: FileLocation, targets: VerifiedTargets, initial = false) {
  if (location.host === null) return location.binding === undefined
  const target = targets.get(location.host)
  const binding = location.binding
  return (
    !!target &&
    sameServer(binding, target) &&
    binding[connectionOptions] === target[connectionOptions] &&
    (binding.account === undefined || matchesAccount(target, binding.account)) &&
    (binding.session
      ? matchesAccount(binding, binding.account)
      : initial && (binding.account === undefined || matchesAccount(binding, binding.account)))
  )
}

// Only the first listing may establish a session. Keep the same binding on
// every navigation and write, including requests originating in a dialog.
export function listedFolder(location: FileLocation, listing: Listing): FileLocation {
  if (location.host === null) return { host: null, path: listing.path }
  if (
    !listing.binding?.session ||
    !sameServer(location.binding, listing.binding) ||
    !matchesAccount(location.binding, listing.binding.account) ||
    listing.binding.host !== location.host ||
    (location.binding.session &&
      (!location.binding.account || location.binding.session !== listing.binding.session))
  )
    throw serverChanged
  return {
    host: location.host,
    path: listing.path,
    binding: { ...location.binding, session: listing.binding.session, account: listing.binding.account },
  }
}

export type FileEntry = {
  name: string
  dir: boolean
  link: boolean
  size: number
  modified: number
  hidden: boolean
  permissions: string
}
export type Listing = { path: string; parent: string | null; entries: FileEntry[]; binding?: Binding }
export type FileSource = { from: FileLocation; entry: FileEntry }
export type SortKey = "name" | "modified" | "size" | "kind"
export type History = { paths: string[]; index: number }
export const emptyHistory: History = { paths: [], index: -1 }

// Commit the backend's canonical folder only on success. A failed Back must leave
// the current folder and the Forward stack intact.
export function visited(history: History, path: string, offset = 0): History {
  const { paths, index } = history
  if (offset && paths[index + offset] != null) {
    const updated = [...paths]
    updated[index + offset] = path
    return { paths: updated, index: index + offset }
  }
  if (path === paths[index]) return history
  return { paths: [...paths.slice(0, index + 1), path], index: index + 1 }
}

function windowsPath({ host, path }: FileLocation) {
  return host === null && /^(?:[a-z]:[\\/]|\\\\)/i.test(path)
}

export function child(folder: FileLocation, name: string) {
  const sep = windowsPath(folder) ? "\\" : "/"
  const base = folder.path.replaceAll("/", sep)
  return base + (base.endsWith(sep) ? "" : sep) + name
}

export function crumbs(folder: FileLocation) {
  let path = folder.path
  const root = [{ name: "/", path: "/" }]
  let sep = "/"
  if (windowsPath(folder)) {
    sep = "\\"
    path = path.replaceAll("/", sep)
    // UNC shares and extended-length path prefixes are indivisible roots.
    const prefix = /^(?:\\\\\?\\(?:UNC\\[^\\]+\\[^\\]+|[a-z]:)|\\\\[^\\]+\\[^\\]+|[a-z]:)\\?/i.exec(path)?.[0]
    if (!prefix) return [{ name: path, path }]
    root[0] = { name: prefix.replace(/\\$/, ""), path: prefix }
    path = path.slice(prefix.length)
  }
  for (const name of path.split(sep).filter(Boolean)) {
    const previous = root[root.length - 1].path
    root.push({ name, path: previous + (previous.endsWith(sep) ? "" : sep) + name })
  }
  return root
}

export function fileKind(item: FileEntry) {
  if (item.link) return "Link"
  if (item.dir) return "Folder"
  const ext = item.name.lastIndexOf(".") > 0 ? item.name.split(".").pop()!.toLowerCase() : ""
  if (/^(sh|bash|zsh|py|rb|js|ts|go|rs|swift|c|h|cpp|java|php|ps1|bat)$/.test(ext)) return "Script"
  if (/^(png|jpg|jpeg|gif|webp|heic|svg|bmp|avif)$/.test(ext)) return "Image"
  if (/^(zip|gz|tgz|bz2|xz|zst|tar|7z|rar)$/.test(ext)) return "Archive"
  if (/^(mp4|mov|mkv|webm|avi)$/.test(ext)) return "Video"
  if (/^(mp3|flac|wav|m4a|ogg)$/.test(ext)) return "Audio"
  return ext || "File"
}

const compare = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" }).compare

export function visibleEntries(
  entries: FileEntry[],
  filter: string,
  hidden: boolean,
  key: SortKey,
  ascending: boolean,
) {
  const needle = filter.trim().toLocaleLowerCase()
  return entries
    .filter(
      (e) =>
        (hidden || (!e.hidden && !e.name.startsWith("."))) &&
        (!needle || e.name.toLocaleLowerCase().includes(needle)),
    )
    .sort((a, b) => {
      if (a.dir !== b.dir) return a.dir ? -1 : 1
      const order = key === "kind" ? compare(fileKind(a), fileKind(b)) : key === "name" ? 0 : a[key] - b[key]
      return (ascending ? 1 : -1) * (order || compare(a.name, b.name))
    })
}

export function selectRows(
  items: FileEntry[],
  previous: Set<string>,
  name: string,
  anchor: string | undefined,
  toggle: boolean,
  range: boolean,
) {
  const index = items.findIndex((e) => e.name === name)
  if (index < 0) return previous
  const next = toggle ? new Set(previous) : new Set<string>()
  const start = range && anchor ? items.findIndex((e) => e.name === anchor) : -1
  if (start >= 0) {
    for (let i = Math.min(start, index); i <= Math.max(start, index); i++) next.add(items[i].name)
  } else if (next.has(name)) next.delete(name)
  else next.add(name)
  return next
}

export function sameFolder(a: FileLocation, b: FileLocation) {
  return (
    a.host === b.host &&
    (a.host === null || (sameServer(a.binding, b.binding) && a.binding.account === b.binding?.account)) &&
    (a.path === b.path || (windowsPath(a) && a.path.toLowerCase() === b.path.toLowerCase()))
  )
}

export type Collision = "keepBoth" | "skip" | "replace" | "merge" | "fail"
export type TransferRequest = FileSource & {
  owner: string
  to: FileLocation
  moveItem: boolean
  collision: Collision
  exported?: boolean
}

export function validTransfer(request: TransferRequest, targets: VerifiedTargets) {
  return (
    validLocation(request.from, targets) &&
    validLocation(request.to, targets) &&
    !replacedSession(request.from, request.to)
  )
}

export function planTransfers(
  sources: FileSource[],
  target: FileLocation,
  entries: FileEntry[],
  active: TransferRequest[],
  moveItem: boolean,
) {
  const key = (name: string) => (windowsPath(target) ? name.toLowerCase() : name)
  const existing = new Map(entries.map((e) => [key(e.name), e]))
  const reserved = new Set(active.filter((e) => sameFolder(e.to, target)).map((e) => key(e.entry.name)))
  const plan = sources.map((source) => {
    const { entry, from } = source
    const name = key(entry.name)
    const taken = existing.get(name)
    const pending = reserved.has(name)
    reserved.add(name)
    const conflict = !!taken || pending
    const same = sameFolder(from, target)
    const replaceable = !!taken && !pending && !same && !taken.link
    const mergeable = replaceable && !moveItem && entry.dir && taken.dir
    return { source, conflict, replaceable, mergeable }
  })
  const conflicts = plan.filter((row) => row.conflict)
  return {
    plan,
    conflicts,
    replace: conflicts.length > 0 && conflicts.every((row) => row.replaceable),
    merge: conflicts.length > 0 && conflicts.every((row) => row.mergeable),
  }
}

export function transferRequests(
  plan: ReturnType<typeof planTransfers>["plan"],
  target: FileLocation,
  owner: string,
  moveItem: boolean,
  choices: Collision | Collision[],
  exported = false,
): TransferRequest[] {
  return plan.map(({ source, conflict, replaceable, mergeable }, index) => {
    const choice = Array.isArray(choices) ? choices[index] : choices
    let collision: Collision = "fail"
    // Never authorize replacing an item which wasn't in the confirmation.
    if (choice === "keepBoth") collision = choice
    else if (
      conflict &&
      (choice === "skip" || (choice === "replace" && replaceable) || (choice === "merge" && mergeable))
    )
      collision = choice
    return { from: source.from, entry: source.entry, to: target, owner, moveItem, collision, exported }
  })
}
