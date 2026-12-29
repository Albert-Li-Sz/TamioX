import type { Auth, Catalog, Identity } from "./model"

export function matchesIdentity(item: Identity, search: string) {
  const needle = search.trim().toLowerCase()
  return [item.name, item.group, item.comment].some((field) => field?.toLowerCase().includes(needle))
}

export function identityName(item: Identity, t: (key: string) => string) {
  if (item.name.trim()) return item.name
  if (item.auth === "agent") return item.agentSocket === "1password" ? "1Password" : t("SSH agent")
  return t(item.auth === "password" ? "Password" : "SSH key")
}

export function identitySource(item: Identity, catalog: Catalog, t: (key: string) => string) {
  if (item.auth === "password") return t("Password")
  const known = catalog.keyAlgorithms?.[item.id]
  const raw =
    (typeof known === "string" && known) ||
    /^(?:ssh-|ecdsa-|sk-)[\w.+@-]+(?= )/.exec(item.publicKey || item.agentKey || "")?.[0]
  const algorithm = raw
    ?.replace(/^ssh-ed25519$/, "Ed25519")
    .replace(/^ssh-rsa$/, "RSA")
    .replace(/^ssh-dss$/, "DSA")
    .replace(/^ecdsa$/, "ECDSA")
    .replace(/^ecdsa-sha2-nistp/, "ECDSA P-")
  if (item.auth !== "agent") return algorithm || t("SSH key")
  const source =
    item.agentSocket === "1password"
      ? "1Password"
      : item.agentSocket
        ? t("Other socket")
        : t("System agent (SSH_AUTH_SOCK)")
  return [source, algorithm].filter(Boolean).join(" · ")
}

export function identityOption(item: Identity, catalog: Catalog, t: (key: string) => string) {
  const name = identityName(item, t)
  const source = identitySource(item, catalog, t)
  return source === name || source.startsWith(name + " · ") ? source : name + " · " + source
}

export function nextIdentityIndex(index: number, count: number, key: string) {
  if (!count || index < 0) return
  switch (key) {
    case "ArrowDown":
      return Math.min(index + 1, count - 1)
    case "ArrowUp":
      return Math.max(index - 1, 0)
    case "Home":
      return 0
    case "End":
      return count - 1
  }
}

export function affectedIdentityPins(
  catalog: Catalog,
  previous: Identity | undefined,
  next: Identity,
  hasSecret: boolean,
) {
  // A replacement may equal the saved secret. Only the backend can make that comparison.
  const loginChanged =
    hasSecret ||
    previous?.auth !== next.auth ||
    (previous.username ?? "") !== (next.username ?? "") ||
    (previous.agentSocket ?? "") !== (next.agentSocket ?? "") ||
    (previous.agentKey ?? "") !== (next.agentKey ?? "")
  const autoChanged =
    !!previous?.automatic !== !!next.automatic ||
    (previous?.automatic && (loginChanged || previous.name !== next.name))
  return catalog.hosts.filter(
    (host) =>
      host.pinned &&
      ((host.auth === "identity" && host.identity === next.id && loginChanged) ||
        (host.auth === "auto" && autoChanged)),
  )
}

const privateHeader = /^-----BEGIN ((?:(?:OPENSSH|RSA|EC|ENCRYPTED) )?PRIVATE KEY)-----\r?\n/
const publicHeader =
  /^(?:(?:ssh-|ecdsa-|sk-)[\w.+@-]+[ \t]|-----BEGIN (?:RSA )?PUBLIC KEY-----|---- BEGIN SSH2 PUBLIC KEY ----)/

// This check catches paste mistakes. Real parsing and passphrase validation happen in Rust.
export function privateKeyIssue(input: string) {
  const value = input.trim()
  if (!value) return "Enter a private key first."
  if (publicHeader.test(value)) return "This is a public key. Paste the private key instead."
  if (new TextEncoder().encode(value).length + 1 > 1024 * 1024) return "Private keys must be at most 1 MiB."
  if (!/[\0\r\n]/.test(value) && /^(?:~?\/|[A-Za-z]:[\\/]|\\\\)[^\0]+/.test(value)) return
  const header = privateHeader.exec(value)
  const footer = header && "\n-----END " + header[1] + "-----"
  if (header && footer && value.endsWith(footer)) {
    // Encrypted PEM may also include Proc-Type and DEK-Info headers.
    const body = value
      .slice(header[0].length, -footer.length)
      .replace(/^Proc-Type:[^\r\n]*\r?\nDEK-Info:[^\r\n]*\r?\n/i, "")
      .replace(/[\r\n\t ]/g, "")
    if (/^[A-Za-z0-9+/]+={0,2}$/.test(body)) return
  }
  return "Paste one complete OpenSSH or PEM private key, or enter its absolute path."
}

export function readSecret(data: FormData, auth: Auth) {
  if (auth !== "key" && auth !== "password") return
  const value = String(data.get("value") ?? "")
  if (auth === "password") return value ? { value, passphrase: "" } : undefined
  const passphrase = data.has("clearPassphrase") ? "" : String(data.get("passphrase") ?? "")
  const draft = String(data.get("privateKeyDraft") ?? "")
  if (draft) return { value: draft, passphrase }
  if (value.trim()) return { value: value.trim() + "\n", passphrase }
  if (data.has("sealedKey") && (passphrase || data.has("clearPassphrase"))) return { value: "", passphrase }
}
