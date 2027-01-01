export type Auth = "agent" | "auto" | "password" | "key" | "identity" | "none" | "pending"
export type Protocol = "ssh" | "telnet" | "serial" | "vnc" | "rdp" | "ftp" | "smb" | "webdav" | "nfs"
export type SessionCategory = "terminal" | "files" | "desktop" | "monitor"
export interface ProtocolConnection {
  protocol: Protocol
  port?: number
  folder?: string
  username?: string
  auth?: Auth
  identity?: string
  webdavScheme?: "http" | "https"
  device?: string
  baudRate?: number
  dataBits?: 5 | 6 | 7 | 8
  parity?: "none" | "odd" | "even" | "mark" | "space"
  stopBits?: 1 | 1.5 | 2
  flowControl?: "none" | "software" | "hardware"
  workgroup?: string
}
export type DevicePreset = "server" | "switch" | "nas" | "router" | "custom"
export type FtpSecurity = "required" | "preferred" | "plain"
export interface Host {
  id: string
  name: string
  group: string
  tags: string
  address: string
  port: number
  protocol?: Protocol
  /** Enabled connection capabilities. `protocol` remains the default route for legacy sessions. */
  protocols?: Protocol[]
  /** Per-protocol endpoint settings. Legacy hosts derive these from port/folder. */
  connections?: ProtocolConnection[]
  preset?: DevicePreset
  ftpSecurity?: FtpSecurity
  region?: string
  username: string
  auth: Auth
  identity: string
  folder: string
  comment: string
  startup: string
  proxy?: string
  integration?: boolean
  lastUsed?: number
  pinned?: boolean
  banner?: string
  agentSocket?: string
  agentKey?: string
}
export interface Identity {
  id: string
  name: string
  group: string
  auth: Auth
  username?: string
  comment?: string
  publicKey?: string
  agentSocket?: string
  agentKey?: string
  automatic?: boolean
}
export interface Snippet {
  id: string
  name: string
  group: string
  code: string
  comment?: string
  symbol?: string
}
export interface Forward {
  id: string
  name: string
  host: string
  remote: boolean
  listen: number
  destination: string
  port: number
}
export type Item = Host | Identity | Snippet | Forward
export type Kind = "host" | "identity" | "snippet" | "forward"
export const kinds: Record<Kind, string> = {
  host: "Server",
  identity: "Identity",
  snippet: "Snippet",
  forward: "Port Forward",
}
export interface Catalog {
  temporary?: boolean
  generation?: number
  pinOrder?: string[]
  keyAlgorithms?: Record<string, string>
  automaticIdentities?: string[]
  activity?: {
    id: string
    task: string
    tool: string
    client: string
    detail: string
    hosts: string[]
    time: number
    outcome: string
    device?: string
    summary?: string
    hostNames?: string[]
    results?: { host: string; exitCode: number | null; tail: string }[]
  }[]
  hosts: Host[]
  identities: Identity[]
  snippets: Snippet[]
  forwards: Forward[]
  known: Record<string, string>
}
export const empty: Catalog = { hosts: [], identities: [], snippets: [], forwards: [], known: {} }

// A server username overrides every identity. Without one, the SSH backend
// can only use identities that have their own account name.
export function automaticIdentities(catalog: Catalog, username: string): Identity[] {
  const byId = new Map(catalog.identities.map((identity) => [identity.id, identity]))
  const ordered = catalog.automaticIdentities
    ? catalog.automaticIdentities.map((id) => byId.get(id))
    : [...catalog.identities].sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0))
  return ordered.filter(
    (i): i is Identity =>
      !!i?.automatic &&
      (i.auth === "agent" || i.auth === "key" || i.auth === "password") &&
      !!(username.trim() || i.username?.trim()),
  )
}

export const endpoint = (h: Host) => `[${h.address.toLowerCase()}]:${h.port}`
export const newHost = (): Host => ({
  id: crypto.randomUUID(),
  address: "",
  port: 22,
  protocol: "ssh",
  protocols: ["ssh"],
  preset: "server",
  ftpSecurity: "required",
  username: "root",
  name: "",
  group: "",
  tags: "",
  auth: "password",
  identity: "",
  folder: "",
  comment: "",
  startup: "",
})

export const protocolPorts: Record<Protocol, number> = {
  ssh: 22,
  telnet: 23,
  serial: 0,
  vnc: 5900,
  rdp: 3389,
  ftp: 21,
  smb: 445,
  webdav: 443,
  nfs: 2049,
}

export const protocolChoices: Protocol[] = ["ssh", "telnet", "serial", "vnc", "rdp", "ftp", "smb", "webdav", "nfs"]

export const fileProtocols = new Set<Protocol>(["ssh", "ftp", "smb", "webdav", "nfs"])
export const terminalProtocols = new Set<Protocol>(["ssh", "telnet", "serial"])
export const desktopProtocols = new Set<Protocol>(["vnc", "rdp"])
export const monitorProtocols = new Set<Protocol>(["ssh"])

export const protocolCategory: Record<Protocol, SessionCategory> = {
  ssh: "terminal",
  telnet: "terminal",
  serial: "terminal",
  vnc: "desktop",
  rdp: "desktop",
  ftp: "files",
  smb: "files",
  webdav: "files",
  nfs: "files",
}

export const presetDefaults: Record<DevicePreset, { protocols: Protocol[]; protocol: Protocol; port: number }> = {
  // SSH includes the SFTP workspace, so a Linux server starts with the two
  // commonly expected capabilities enabled without exposing insecure extras.
  server: { protocols: ["ssh"], protocol: "ssh", port: 22 },
  switch: { protocols: ["ssh", "telnet"], protocol: "ssh", port: 22 },
  nas: { protocols: ["smb", "webdav", "nfs", "ftp", "ssh"], protocol: "smb", port: 445 },
  router: { protocols: ["ssh", "telnet"], protocol: "ssh", port: 22 },
  custom: { protocols: ["ssh", "telnet", "serial", "ftp", "smb", "webdav", "nfs", "vnc", "rdp"], protocol: "ssh", port: 22 },
}

/** Return the enabled capabilities while keeping legacy single-protocol hosts valid. */
export function enabledProtocols(host: Pick<Host, "protocol" | "protocols">): Protocol[] {
  const values = host.protocols?.length ? [...host.protocols] : [host.protocol ?? "ssh"]
  const primary = host.protocol ?? values[0] ?? "ssh"
  if (!values.includes(primary)) values.unshift(primary)
  return [...new Set(values)]
}

export const protocolNames: Record<Protocol, string> = {
  ssh: "SSH + SFTP",
  telnet: "Telnet",
  serial: "Serial",
  vnc: "VNC",
  rdp: "RDP",
  ftp: "FTP",
  smb: "SMB",
  webdav: "WebDAV",
  nfs: "NFS",
}

export const categoryNames: Record<SessionCategory, string> = {
  terminal: "Terminal",
  files: "Files",
  desktop: "Desktop",
  monitor: "Monitor",
}

export const categoryProtocols: Record<SessionCategory, Protocol[]> = {
  terminal: ["ssh", "telnet", "serial"],
  files: ["ssh", "ftp", "smb", "nfs", "webdav"],
  desktop: ["vnc", "rdp"],
  monitor: ["ssh"],
}

export function protocolLabel(protocol: Protocol, category: SessionCategory) {
  if (category === "files" && protocol === "ssh") return "SFTP"
  return protocolNames[protocol]
}

export function connectionsFor(host: Pick<Host, "protocol" | "protocols" | "connections">) {
  const enabled = enabledProtocols(host)
  const configured = new Map((host.connections ?? []).map((connection) => [connection.protocol, connection]))
  return enabled.map((protocol) => configured.get(protocol) ?? { protocol, port: protocolPorts[protocol] })
}

export function connectionFor(host: Pick<Host, "protocol" | "protocols" | "connections">, protocol: Protocol) {
  return connectionsFor(host).find((connection) => connection.protocol === protocol) ?? {
    protocol,
    port: protocolPorts[protocol],
  }
}

export function hostForProtocol(host: Host, protocol: Protocol): Host {
  const primary = protocol === (host.protocol ?? "ssh")
  const connection = host.connections?.find((item) => item.protocol === protocol)
  return {
    ...host,
    protocol,
    port: connection?.port || (primary ? host.port : protocolPorts[protocol]),
    folder: connection?.folder ?? (primary ? host.folder : ""),
    username: connection?.username ?? (primary ? host.username : ""),
    auth: connection?.auth ?? (primary ? host.auth : protocol === "serial" ? "none" : "password"),
    identity: connection?.identity ?? (primary ? host.identity : ""),
  }
}

export function protocolsForCategory(
  host: Pick<Host, "protocol" | "protocols" | "connections">,
  category: SessionCategory,
) {
  const enabled = new Set(enabledProtocols(host))
  return categoryProtocols[category].filter((protocol) => enabled.has(protocol))
}

export function categoriesFor(host: Pick<Host, "protocol" | "protocols" | "connections">) {
  return (["terminal", "files", "desktop", "monitor"] as SessionCategory[]).filter(
    (category) => protocolsForCategory(host, category).length > 0,
  )
}

export function defaultProtocolForCategory(
  host: Pick<Host, "protocol" | "protocols" | "connections">,
  category: SessionCategory,
) {
  const available = protocolsForCategory(host, category)
  const primary = host.protocol ?? "ssh"
  return available.includes(primary) ? primary : available[0]
}
export interface Metric {
  error?: string
  history?: import("./monitorModel").TrendPoint[]
  os?: string
  cpu?: number
  memory?: number
  cache?: number
  disk?: number
  load?: number
  load5?: number
  load15?: number
  uptime?: number
  cores?: number
  ram?: number
  ramUsed?: number
  capacity?: number
  diskUsed?: number
  rx?: number
  tx?: number
  time?: number
  down?: number
  up?: number
}
export function metric(text: string, previous?: Metric, time = Date.now()): Metric {
  const m: Metric = { time }
  for (const line of text.split(/\r?\n/)) {
    const i = line.indexOf("="),
      k = line.slice(0, i),
      v = line.slice(i + 1)
    if (k === "os") m.os = v
    if (
      [
        "cpu",
        "memory",
        "cache",
        "disk",
        "load",
        "load5",
        "load15",
        "uptime",
        "cores",
        "ram",
        "ramUsed",
        "capacity",
        "diskUsed",
        "down",
        "up",
        "rx",
        "tx",
      ].includes(k) &&
      Number.isFinite(+v)
    )
      Object.assign(m, { [k]: +v })
  }
  if (previous?.time && time > previous.time) {
    const dt = (time - previous.time) / 1000
    if (m.rx != null && previous.rx != null) m.down ??= Math.max(0, m.rx - previous.rx) / dt
    if (m.tx != null && previous.tx != null) m.up ??= Math.max(0, m.tx - previous.tx) / dt
  }
  return m
}
export function bytes(n?: number): string {
  if (n == null || !Number.isFinite(n)) return "—"
  let unit = 0
  while (n >= 1024 && unit < 4) {
    n /= 1024
    unit++
  }
  return `${unit ? n.toFixed(1) : n} ${["B", "KB", "MB", "GB", "TB"][unit]}`
}
export const pct = (n?: number) => (n == null ? "—" : Math.round(n) + "%")
export function quick(input: string, defaultPort = 22): Partial<Host> | null {
  const parts = input
    .trim()
    .replace(/^ssh\s+/i, "")
    .split(/\s+/)
  let port: string | undefined
  const flag = parts.indexOf("-p")
  if (flag !== -1) {
    port = parts[flag + 1]
    if (!port) return null
    parts.splice(flag, 2)
  }
  if (parts.length !== 1) return null
  const target = parts[0].match(/^(?:([^@\s]+)@)?(\[[^\]]+\]|[^:@\s]+)(?::(\d+))?$/)
  if (!target || target[2].startsWith("-") || (port && target[3])) return null
  const p = port ?? target[3] ?? String(defaultPort)
  if (!/^\d+$/.test(p) || +p < 1 || +p > 65535) return null
  return { username: target[1] || "root", address: target[2].replace(/^\[|\]$/g, ""), port: +p }
}
// Import literal hosts only. Local commands and external includes must never run on paste.
export function parseConfig(text: string, existing: Host[]): Host[] {
  const result: Host[] = []
  let current: Host[] = []
  for (const line of text.split(/\r?\n/)) {
    const [key, ...values] = line
      .replace(/#.*/, "")
      .trim()
      .split(/\s*=\s*|\s+/)
    const val = values[0]
    switch (key.toLowerCase()) {
      case "match":
        current = []
        break
      case "host":
        current = values
          .filter((n) => /^[a-zA-Z0-9_.:-]+$/.test(n))
          .map((name) => ({ ...newHost(), auth: "agent" as const, name, address: name }))
        result.push(...current)
        break
      case "hostname":
        if (val) current.forEach((h) => (h.address = val))
        break
      case "user":
        if (val) current.forEach((h) => (h.username = val))
        break
      case "port":
        current.forEach((h) => (h.port = Number(val)))
        break
      case "proxyjump":
      case "proxycommand":
        current.forEach((h) => (h.address = ""))
        break
    }
  }
  const seen = new Set(existing.map((h) => h.username + endpoint(h)))
  return result.filter((h) => {
    const key = h.username + endpoint(h)
    if (
      !/^[a-zA-Z0-9_.:-]+$/.test(h.address) ||
      !Number.isInteger(h.port) ||
      h.port < 1 ||
      h.port > 65535 ||
      seen.has(key)
    )
      return false
    seen.add(key)
    return true
  })
}

// Keep the same region list as RDMachine+Flag across webviews.
const regions = new Set(
  "AC AD AE AF AG AI AL AM AO AQ AR AS AT AU AW AX AZ BA BB BD BE BF BG BH BI BJ BL BM BN BO BQ BR BS BT BV BW BY BZ CA CC CD CF CG CH CI CK CL CM CN CO CP CQ CR CU CV CW CX CY CZ DE DG DJ DK DM DO DZ EA EC EE EG EH ER ES ET EU EZ FI FJ FK FM FO FR GA GB GD GE GF GG GH GI GL GM GN GP GQ GR GS GT GU GW GY HK HM HN HR HT HU IC ID IE IL IM IN IO IQ IR IS IT JE JM JO JP KE KG KH KI KM KN KP KR KW KY KZ LA LB LC LI LK LR LS LT LU LV LY MA MC MD ME MF MG MH MK ML MM MN MO MP MQ MR MS MT MU MV MW MX MY MZ NA NC NE NF NG NI NL NO NP NR NU NZ OM PA PE PF PG PH PK PL PM PN PR PS PT PW PY QA QO RE RO RS RU RW SA SB SC SD SE SG SH SI SJ SK SL SM SN SO SR SS ST SV SX SY SZ TA TC TD TF TG TH TJ TK TL TM TN TO TR TT TV TW TZ UA UG UM UN US UY UZ VA VC VE VG VI VN VU WF WS XK YE YT ZA ZM ZW".split(
    " ",
  ),
)
export function countryFlag(label: string) {
  const words = label.match(/\p{L}+/gu) ?? []
  for (const [i, word] of words.entries()) {
    if (!/^[A-Za-z]{2}$/.test(word) || (i !== 0 && word !== word.toUpperCase())) continue
    const code = word.toUpperCase() === "UK" ? "GB" : word.toUpperCase()
    if (regions.has(code))
      return String.fromCodePoint(...[...code].map((c) => c.charCodeAt(0) + 0x1f1e6 - 65))
  }
  return ""
}

const logos: Record<string, string> = {
  macos: "apple",
  "mac os": "apple",
  darwin: "apple",
  ubuntu: "ubuntu",
  debian: "debian",
  fedora: "fedora",
  arch: "archlinux",
  alpine: "alpinelinux",
  nixos: "nixos",
  rocky: "rockylinux",
  centos: "centos",
  freebsd: "freebsd",
  windows: "windows",
}
export function osLogo(release: string) {
  return Object.entries(logos).find(([key]) => release.toLowerCase().includes(key))?.[1] ?? "linux"
}
