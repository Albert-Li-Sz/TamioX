import type { Auth, Protocol } from "./model"

export function serverTags(tags: string) {
  return tags.split(",").map((tag) => tag.trim()).filter(Boolean).join(", ")
}

// Credential checks may fail before the SSH worker has tried an account.
export function credentialProblem(message: string) {
  const reason = message.split("\n", 1)[0]
  return /\b(?:password|passphrase|private key|SSH agent|identity|authentication|credential|username)\b/i.test(reason)
}

// A missing login is distinct from an explicit request to authenticate without credentials.
export function serverAuth(auth: Auth, original: Auth | undefined, hasSecret: boolean, hasIdentity: boolean): Auth {
  if (auth === "password" && !hasSecret && original !== "password") return "pending"
  if (auth === "identity" && !hasIdentity) return "pending"
  return auth
}

export function savedSshSettings(
  editingSsh: boolean,
  existing: { startup?: string; proxy?: string; integration?: boolean },
  submitted: { startup: string; proxy: string; integration: boolean },
) {
  return editingSsh
    ? submitted
    : {
        startup: existing.startup ?? "",
        proxy: existing.proxy ?? "",
        integration: existing.integration ?? false,
      }
}

export function serverAuthOptions(protocol: Protocol): [Auth, string][] {
  if (protocol === "nfs") return [["password", "Password"], ["none", "AUTH_SYS"]]
  return [
    ["password", "Password"],
    ["key", "Private key"],
    ["identity", "Shared identity"],
    ["agent", "Agent"],
    ["auto", "Auto"],
    ["none", "None"],
  ]
}

// Inputs for saved secrets always start empty. Their presence is enough to
// detect a change, without retaining another copy of any new login material.
export function serverSnapshot(data: FormData, profiles?: string) {
  if (profiles !== undefined) {
    // Compare controlled fields across all tabs. The mounted tab alone cannot
    // tell whether the user changed an inactive profile.
    const common = ["name", "group", "tags", "comment", "preset"]
    const credentials = ["value", "passphrase", "privateKeyDraft", "clearPassphrase"]
    return JSON.stringify([
      profiles,
      common.map((key) => data.get(key)),
      credentials.map((key) => Boolean(data.get(key))),
      data.get("agentSocket") ?? "",
      data.get("agentKey") ?? "",
    ])
  }
  return JSON.stringify(
    Array.from(data, ([field, value]) => [
      field,
      field === "value" || field === "passphrase" || field === "privateKeyDraft" ? Boolean(value) : value,
    ]),
  )
}

// Committing and cancelling race in the native worker. Release the editor as
// soon as cancellation wins, even if a network call is still unwinding.
export function startVerification<T>(
  verify: (requestId: string) => Promise<T>,
  cancel: (requestId: string) => Promise<boolean>,
) {
  const id = crypto.randomUUID()
  let abandon!: () => void
  const abandoned = new Promise<undefined>((resolve) => {
    abandon = () => resolve(undefined)
  })
  return {
    result: Promise.race([verify(id), abandoned]),
    async cancel() {
      if (!(await cancel(id))) return false
      abandon()
      return true
    },
  }
}
