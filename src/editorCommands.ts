import type { Forward, Host } from "./model"

const control = /[\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]/

// Shell quotes keep the forwarding specification (including IPv6 brackets) one argument.
// In particular, an imported record must never supply another SSH option or a local command.
function quote(value: string) {
  if (/^[a-zA-Z0-9_@.:%=-]+$/.test(value)) return value
  const windows = typeof navigator !== "undefined" && /Windows/.test(navigator.userAgent)
  return "'" + value.replaceAll("'", windows ? "''" : "'\\''") + "'"
}

function target(host: Host, trustProxy: boolean) {
  const { address, port, username, proxy } = host
  if (
    !validEndpoint(address) ||
    !validPort(port) ||
    (username && !/^[\p{L}\p{N}_][\p{L}\p{N}_@.\\-]*$/u.test(username))
  )
    return ""
  const args = []
  if (port !== 22) args.push("-p", String(port))
  if (proxy) {
    if (!trustProxy || control.test(proxy)) return ""
    args.push("-o", quote("ProxyCommand=" + proxy))
  }
  args.push(quote(username ? username + "@" + address : address))
  return args.join(" ")
}

export function validEndpoint(value: string) {
  if (!value.includes(":")) return /^[\p{L}\p{N}_][\p{L}\p{N}_.-]*$/u.test(value)
  // An unbracketed colon is valid here only in an IPv6 literal. Zone identifiers
  // belong to the interface rather than the numeric address parsed by URL.
  const ip = value.match(/^([a-fA-F\d:.]+)(?:%[\w.-]+)?$/)
  if (!ip) return false
  try {
    new URL("http://[" + ip[1] + "]/")
    return true
  } catch {
    return false
  }
}

export function validPort(n: number, allowZero = false) {
  return Number.isInteger(n) && n >= (allowZero ? 0 : 1) && n <= 65535
}

export function validSmbFolder(value: string) {
  const folder = value.trim().replace(/^\/+|\/+$/g, "")
  if (!folder) return false
  const [share, ...parts] = folder.split("/")
  const unsafe = /[\\\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]/
  return !!share && !unsafe.test(share) && parts.every((part) => !unsafe.test(part))
}

export function sshCommand(host: Host, trustProxy = false) {
  const args = target(host, trustProxy)
  return args && "ssh " + args
}

export function forwardCommand(rule: Forward, host: Host, trustProxy = false, mode: "tunnel" | "shell" = "tunnel") {
  const args = target(host, trustProxy)
  // Only remote OpenSSH listeners support dynamic allocation with port 0.
  if (
    !args ||
    !validPort(rule.listen, rule.remote) ||
    !validPort(rule.port) ||
    !validEndpoint(rule.destination)
  )
    return ""
  const address = rule.destination.includes(":") ? "[" + rule.destination + "]" : rule.destination
  const spec = quote(`127.0.0.1:${rule.listen}:${address}:${rule.port}`)
  const option = mode === "tunnel" ? " -N" : ""
  return `ssh ${rule.remote ? "-R" : "-L"} ${spec}${option} -o ExitOnForwardFailure=yes ${args}`
}
