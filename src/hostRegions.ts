import { countryFlag, type Catalog } from "./model.ts"

// Ignore old saved regions for private addresses as well as avoiding IPC.
// The backend independently checks that the target is safe to look up.
function ipv4Key(value: string) {
  const parts = value.split(".").map(Number)
  if (parts.some((part) => part > 255) || parts.join(".") !== value) return ""
  const [a, b] = parts
  if (a === 0 || a === 10 || a === 127 || a >= 224 ||
      (a === 100 && b >= 64 && b <= 127) || (a === 169 && b === 254) ||
      (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168) ||
      (a === 198 && (b === 18 || b === 19))) return ""
  return value
}

// Use the address as the cache key. A saved server can change addresses or
// share an IP with another profile, and a name is not evidence of location.
export function addressKey(address: string) {
  const value = address.trim().toLowerCase()
  if (/^\d{1,3}(\.\d{1,3}){3}$/.test(value)) return ipv4Key(value)
  if (!value.includes(":")) return ""
  const literal = value.startsWith("[") ? value : "[" + value + "]"
  if (!/^\[[a-f0-9:.]+\]$/.test(literal)) return ""
  try {
    const ip = new URL("http://" + literal).hostname.slice(1, -1)
    const mapped = /^::ffff:([a-f0-9]+):([a-f0-9]+)$/.exec(ip)
    if (mapped) {
      const high = parseInt(mapped[1], 16)
      const low = parseInt(mapped[2], 16)
      return ipv4Key([high >> 8, high & 255, low >> 8, low & 255].join("."))
    }
    return /^[23][a-f0-9]{3}:/.test(ip) && !ip.startsWith("2001:db8:") ? ip : ""
  } catch {
    return ""
  }
}

export function regionCode(value?: string) {
  const code = value?.trim().toUpperCase()
  return code && /^[A-Z]{2}$/.test(code) && countryFlag(code) ? code : ""
}

export function makeRegionLookup(resolve: (address: string) => Promise<string>, now = Date.now) {
  // Share concurrent calls and short-lived results. The encrypted native
  // cache controls freshness across launches and longer sessions.
  const requests = new Map<string, { result: Promise<string>; expires: number }>()
  return (address: string): Promise<string> => {
    const key = addressKey(address)
    if (!key) return Promise.resolve("")
    const existing = requests.get(key)
    if (existing && existing.expires > now()) return existing.result
    const result = resolve(key)
      .then(regionCode)
      .catch(() => "")
      .then((code) => {
        if (!code && requests.get(key)?.result === result) requests.delete(key)
        return code
      })
    if (requests.size >= 1024) requests.delete(requests.keys().next().value!)
    requests.set(key, { result, expires: now() + 5 * 60_000 })
    return result
  }
}

export function withRegions(catalog: Catalog, regions: ReadonlyMap<string, string>): Catalog {
  let changed = false
  const hosts = catalog.hosts.map((host) => {
    const address = addressKey(host.address)
    const region = address && (regionCode(host.region) || regions.get(address) || "")
    if (region === (host.region ?? "")) return host
    changed = true
    return { ...host, region }
  })
  return changed ? { ...catalog, hosts } : catalog
}
