import { useEffect, useRef, useState, type ReactNode } from "react"
import { FolderOpen, KeyRound, LockKeyhole, Plus, RefreshCw } from "lucide-react"
import { call, choosePath, t } from "./api"
import { automaticIdentities, type Auth, type Catalog, type Host, type Identity, type Protocol } from "./model"
import { Choices, CopyButton, SecretField, type EditorAction } from "./EditorControls"
import { identityName, identityOption, privateKeyIssue, readSecret } from "./identityModel"

export { readSecret } from "./identityModel"

type KeyInfo = { publicKey: string; algorithm: string; fingerprint: string; comment: string }
type LocalPermissions = { proxy: boolean; socket: boolean; auto: boolean }
const privateMaterial = /-----BEGIN [^-]*PRIVATE KEY-----/i

export function copyablePublicKey(value?: string): value is string {
  if (!value || privateMaterial.test(value) || /[\u0000-\u001f\u007f-\u009f\u2028\u2029]/.test(value))
    return false
  // Do not offer a legacy multiline value for pasting into authorized_keys.
  return /^(?:ssh-|ecdsa-|sk-)[\w.+@-]+ +[A-Za-z0-9+/]+={0,2}(?: |$)/.test(value.trim())
}

export function useProxyPermission(host?: Host) {
  const [approved, setApproved] = useState<Host>()
  useEffect(() => {
    if (!host?.proxy) return
    let current = true
    call<LocalPermissions>("local_permissions", { id: host.id })
      .then((p) => {
        if (current) setApproved(p.proxy ? host : undefined)
      })
      .catch(() => {
        if (current) setApproved(undefined)
      })
    return () => {
      current = false
    }
  }, [host])
  return !host?.proxy || host === approved
}

// One approval covers the complete set of local permissions on this record.
// Recheck even when a user edits a previously imported or synced configuration.
export async function authorize(
  action: EditorAction,
  record: Host | Identity,
  original: Host | Identity | undefined,
  newSecret: boolean,
) {
  const host = "address" in record
  const proxy = host && record.proxy
  const socket = record.auth === "agent" && record.agentSocket
  const auto = host ? record.auth === "auto" : record.automatic
  if (!proxy && !socket && !auto) return false
  if (original) {
    const permitted = await call<LocalPermissions>("local_permissions", { id: original.id })
    const sameTarget =
      !host ||
      ("address" in original &&
        original.address === record.address &&
        original.port === record.port &&
        original.username === record.username &&
        (original.proxy ?? "") === (record.proxy ?? ""))
    const sameAgent =
      original.auth === record.auth &&
      (original.agentSocket ?? "") === (record.agentSocket ?? "") &&
      (original.agentKey ?? "") === (record.agentKey ?? "")
    if (
      sameTarget &&
      (!proxy || (permitted.proxy && "proxy" in original && original.proxy === proxy)) &&
      (!socket || (permitted.socket && sameAgent)) &&
      (!auto ||
        (permitted.auto &&
          original.auth === record.auth &&
          (host || (!newSecret && sameAgent && original.username === record.username))))
    )
      return false
  }
  const approved = await action.ask({
    title: t("Approve on this device?"),
    body: (
      <>
        <strong>
          {host
            ? `${record.username ? record.username + "@" : ""}${record.address} · ${record.port}`
            : identityName(record, t)}
        </strong>
        {proxy && (
          <>
            <p>
              {t(
                "TamioX will run this command on this computer whenever it connects, including during background monitoring.",
              )}
            </p>
            <pre>{proxy}</pre>
          </>
        )}
        {socket && (
          <>
            <p>{t("TamioX will request signatures from this SSH agent.")}</p>
            <pre>{socket === "1password" ? "1Password" : socket}</pre>
          </>
        )}
        {auto && (
          <p>
            {t(
              host
                ? "This server can receive credentials from all identities enabled for automatic sign-in, including passwords."
                : "Servers approved for automatic sign-in can use this identity, including its password if set.",
            )}
          </p>
        )}
      </>
    ),
    action: t("Approve"),
    checkbox: t("I trust these settings on this device."),
  })
  return approved ? true : null
}

export function PublicKey({ value }: { value: string }) {
  return (
    <div className="editorPublic">
      <pre>{value}</pre>
      <CopyButton value={value} label="Copy Public Key" />
    </div>
  )
}

export async function inspectKey(action: EditorAction, identityId: string) {
  const info = await call<KeyInfo>("inspect_private_key", { identityId })
  await action.ask({
    title: t("Public key"),
    body: (
      <>
        <code>{info.fingerprint}</code>
        <PublicKey value={info.publicKey} />
      </>
    ),
    action: t("Done"),
    info: true,
  })
}

async function chooseKeyFile(title: string) {
  const directory = await call<string | null>("ssh_key_directory").catch(() => null)
  return choosePath("file", { title, defaultPath: directory ?? undefined })
}

async function choosePublicKey() {
  const path = await chooseKeyFile(t("Public key"))
  if (path) return call<KeyInfo>("load_public_key", { path })
}

type CredentialProps = {
  auth: Auth
  original?: Host | Identity
  action: EditorAction
  onKeyValidity: (valid: boolean) => void
}

export function ServerCredentials({
  auth,
  setAuth,
  identity,
  catalog,
  setIdentityId,
  createIdentity,
  original,
  action,
  username,
  address,
  protocol,
  onKeyValidity,
  error,
}: CredentialProps & {
  setAuth: (auth: Auth) => void
  identity?: Identity
  catalog: Catalog
  setIdentityId: (id: string) => void
  createIdentity: () => void
  username: string
  address: string
  protocol?: Protocol
  error?: ReactNode
}) {
  const automatic = auth === "auto" ? automaticIdentities(catalog, username) : []
  const authOptions: [Auth, string][] =
    protocol === "nfs"
      ? [["password", "Password"], ...(auth === "none" ? [["none", "AUTH_SYS"] as [Auth, string]] : [])]
      : [
          ["password", "Password"],
          ["key", "Private key"],
          ["identity", "Shared identity"],
          ["agent", "Agent"],
          ["auto", "Auto"],
          ["none", "None"],
        ]
  return (
    <fieldset className="serverFields">
      <legend>{t("Credentials")}</legend>
      {error}
      {auth === "pending" && (
        <p className="danger">{t("Choose an authentication method before connecting.")}</p>
      )}
      <div className="editorControl serverAuthMethods">
        <span>{t("Sign in with")}</span>
        <Choices
          label="Sign in with"
          options={authOptions}
          selected={auth}
          select={setAuth}
        />
      </div>
      <CredentialFields auth={auth} original={original} action={action} onKeyValidity={onKeyValidity} />
      {auth === "identity" && (
        <div className="editorControl">
          <span>{t("Identity")}</span>
          <div className="editorLine">
            <select
              aria-label={t("Identity")}
              className="grow"
              name="identity"
              value={identity?.id ?? ""}
              onChange={(e) => setIdentityId(e.target.value)}
            >
              <option value="">{t("Choose an identity")}</option>
              {catalog.identities.map((item) => (
                <option value={item.id} key={item.id}>
                  {identityOption(item, catalog, t)}
                </option>
              ))}
            </select>
            <button type="button" className="border" onClick={createIdentity}>
              <Plus />
              {t("New Key…")}
            </button>
          </div>
        </div>
      )}
      {identity && auth === "identity" && (
        <div className="editorLine editorIndent wrap">
          <small>{t("Shared across servers.")}</small>
          {copyablePublicKey(identity.publicKey) ? (
            <CopyButton value={identity.publicKey} label="Copy Public Key" />
          ) : (
            identity.auth === "key" && (
              <button
                type="button"
                className="border"
                onClick={() => void action.run(() => inspectKey(action, identity.id))}
              >
                {t("Show public key")}
              </button>
            )
          )}
        </div>
      )}
      {auth === "none" && (
        <small>
          {t("Use only if the server lets you sign in without a password or key, such as Tailscale SSH.")}
        </small>
      )}
      {protocol === "nfs" && (
        <small className="danger">
          {t("NFS account/password login requires Kerberos. The current NFS transport cannot use this credential.")}
        </small>
      )}
      {auth === "auto" ? (
        <div className="editorIndent editorStack">
          <small>
            {t(
              "Try approved identities in name order. Leave the username blank to use each identity’s username.",
            )}
          </small>
          {automatic.map((item) => (
            <div key={item.id}>
              {identityName(item, t)} · {username || item.username}
            </div>
          ))}
          {!automatic.length && (
            <small>{t("No usable identities. Check usernames and device approvals.")}</small>
          )}
        </div>
      ) : auth !== "pending" && username && (auth !== "identity" || identity) ? (
        <small className="credentialTarget">
          {t("Sign in as")}{" "}
          <bdi>
            {username}
            {address && "@" + address}
          </bdi>
          {identity && " · " + identityOption(identity, catalog, t)}
        </small>
      ) : null}
    </fieldset>
  )
}

export function CredentialFields({
  auth,
  original,
  action,
  onKeyValidity,
  identity = false,
}: CredentialProps & { identity?: boolean }) {
  // Keep drafts in their own inputs. Disabled fieldsets exclude inactive methods from
  // both native validation and FormData, including fields that share the same name.
  return (
    <>
      <fieldset className="credentialFields" hidden={auth !== "password"} disabled={auth !== "password"}>
        <SecretField optional={!identity} retain={original?.auth === "password"} />
        {!identity && <small>{t("Kept with this server only.")}</small>}
      </fieldset>
      <fieldset className="credentialFields" hidden={auth !== "key"} disabled={auth !== "key"}>
        <KeyFields original={original} action={action} identity={identity} onKeyValidity={onKeyValidity} />
        {!identity && <small>{t("Kept with this server only.")}</small>}
      </fieldset>
      <fieldset className="credentialFields" hidden={auth !== "agent"} disabled={auth !== "agent"}>
        <AgentFields original={original} action={action} active={auth === "agent"} />
      </fieldset>
    </>
  )
}

type PrivateDraft = { handle: string; info?: KeyInfo }

function releaseDraft(handle: string) {
  // A closing window can race the IPC response. The backend also expires drafts.
  void call("discard_private_key", { handle }).catch(() => {})
}

function KeyFields({
  original,
  action,
  identity,
  onKeyValidity,
}: Omit<CredentialProps, "auth"> & { identity: boolean }) {
  const saved = original?.auth === "key"
  const [replace, setReplace] = useState(false)
  const [pasted, setPasted] = useState(false)
  const [problem, setProblem] = useState("")
  const [entered, setEntered] = useState(false)
  const [clear, setClear] = useState(false)
  const [draft, setDraft] = useState<PrivateDraft>()
  const sealed = saved && !replace
  const [publicKey, setPublicKey] = useState(
    saved && "publicKey" in original ? (original.publicKey ?? "") : "",
  )
  const [fingerprint, setFingerprint] = useState("")
  const keyInput = useRef<HTMLTextAreaElement>(null)
  const marker = useRef<HTMLInputElement>(null)
  const valid = sealed || !!draft || (entered && !problem)
  useEffect(() => onKeyValidity(valid), [valid, onKeyValidity])
  useEffect(() => {
    if (draft) return () => releaseDraft(draft.handle)
  }, [draft])

  function markChanged() {
    marker.current?.dispatchEvent(new Event("input", { bubbles: true }))
  }
  function showKey(info?: KeyInfo) {
    setPublicKey(info?.publicKey ?? "")
    setFingerprint(info?.fingerprint ?? "")
  }
  function replaceKey() {
    setReplace(true)
    setDraft(undefined)
    setClear(false)
    if (keyInput.current) keyInput.current.value = ""
    setPasted(false)
    setEntered(false)
    setProblem("")
    showKey()
    markChanged()
  }
  async function prepareDraft(params: { comment: string } | { path: string }) {
    const next = await call<PrivateDraft>("draft_private_key", params)
    if (!marker.current) return releaseDraft(next.handle)
    setDraft(next)
    setPasted(false)
    setProblem("")
    showKey(next.info)
    markChanged()
  }
  return (
    <>
      <input ref={marker} type="hidden" name="privateKeyDraft" value={draft?.handle ?? ""} />
      <div className="editorControl">
        <span>{t("Private key")}</span>
        {sealed ? (
          <div className="editorLine sealedKey">
            <input type="hidden" name="sealedKey" value="1" />
            <LockKeyhole />
            <span className="grow">
              •••••• {original && "publicKey" in original && original.publicKey?.split(" ")[0]}
            </span>
            <button
              type="button"
              className="border"
              onClick={() =>
                void action.run(async () => {
                  if (
                    await action.ask({
                      title: t("Replace this private key?"),
                      body: t("The saved key is discarded when you save."),
                      action: t("Replace"),
                      destructive: true,
                    })
                  )
                    replaceKey()
                })
              }
            >
              {t("Replace…")}
            </button>
          </div>
        ) : (
          <div className="editorStack">
            {(pasted || draft) && (
              <div className="editorLine sealedKey">
                <LockKeyhole />
                <span className="grow">•••••• {draft?.info ? t("Ed25519 key") : t("Private key")}</span>
                <button
                  type="button"
                  className="border"
                  onClick={() => {
                    if (!draft?.info) return replaceKey()
                    void action.run(async () => {
                      if (
                        await action.ask({
                          title: t("Discard the generated key?"),
                          body: t("You cannot recover this unsaved key, even if you copied its public key."),
                          action: t("Discard"),
                          destructive: true,
                        })
                      )
                        replaceKey()
                    })
                  }}
                >
                  {t("Replace…")}
                </button>
              </div>
            )}
            {!draft && (
              <textarea
                ref={keyInput}
                hidden={pasted}
                name="value"
                aria-label={t("Private key")}
                aria-invalid={!!problem}
                autoCapitalize="none"
                spellCheck={false}
                rows={identity ? 5 : 3}
                required
                placeholder={t("Paste a private key or enter its file path. TamioX saves an encrypted copy.")}
                onChange={(e) => {
                  const value = e.target.value
                  // Only the input holds the pasted key. Do not put private data in React state.
                  const issue = privateKeyIssue(value)
                  setEntered(true)
                  setProblem(issue ?? "")
                  setPasted(
                    privateMaterial.test(value) &&
                      value.includes("\n") &&
                      (!issue || (e.nativeEvent as InputEvent).inputType === "insertFromPaste"),
                  )
                  showKey()
                }}
              />
            )}
            {problem && (
              <small className="danger" role="alert">
                {t(problem)}
              </small>
            )}
            {draft && <small>{t("Save within 30 minutes. Unsaved keys expire.")}</small>}
            {!pasted && !draft && (
              <>
                <small>
                  {t("Ed25519, RSA and ECDSA keys work in OpenSSH or PEM format.")}{" "}
                  {t("Up to 1 MiB. Encrypted OpenSSH keys support 1 to 4,096 bcrypt rounds.")}
                </small>
                <div className="editorLine wrap">
                  <button
                    type="button"
                    className="border"
                    onClick={() =>
                      void action.run(async () => {
                        const path = await chooseKeyFile(t("Private key"))
                        if (path && marker.current) await prepareDraft({ path })
                      })
                    }
                  >
                    <FolderOpen />
                    {t("Load from File…")}
                  </button>
                  <button
                    type="button"
                    className="border"
                    onClick={(e) => {
                      const name = e.currentTarget.form?.elements.namedItem("name")
                      const comment = name instanceof HTMLInputElement ? name.value.trim() : ""
                      void action.run(() => prepareDraft({ comment }))
                    }}
                  >
                    <KeyRound />
                    {t("Generate Ed25519 Key")}
                  </button>
                </div>
              </>
            )}
          </div>
        )}
      </div>
      {!clear && <SecretField key={sealed ? "saved" : "new"} passphrase retain={sealed} />}
      {sealed && (
        <label className="editorCheck">
          <input
            name="clearPassphrase"
            type="checkbox"
            checked={clear}
            onChange={(e) => setClear(e.target.checked)}
          />
          {t("Clear the saved passphrase")}
        </label>
      )}
      <div className="editorControl">
        <span>{t("Public key")}</span>
        <div className="editorStack">
          {identity && (
            <textarea
              name="publicKey"
              aria-label={t("Public key")}
              rows={2}
              spellCheck={false}
              autoCapitalize="none"
              placeholder={t("Derived from the private key on save.")}
              value={publicKey}
              onChange={(e) => {
                setFingerprint("")
                setPublicKey(e.target.value)
              }}
            />
          )}
          {!identity && publicKey && <pre>{publicKey}</pre>}
          {fingerprint && <code>{fingerprint}</code>}
          <div className="editorLine wrap">
            <button
              className="border"
              type="button"
              disabled={!valid}
              onClick={(e) => {
                const secret = readSecret(new FormData(e.currentTarget.form!), "key")
                void action.run(async () => {
                  if (!sealed && !secret) throw t("Enter a private key first.")
                  const info =
                    draft?.info ??
                    (await call<KeyInfo>(
                      "inspect_private_key",
                      sealed
                        ? identity
                          ? { identityId: original.id, secret }
                          : { hostId: original.id, secret }
                        : { secret },
                    ))
                  if (identity && publicKey !== info.publicKey) markChanged()
                  showKey(info)
                })
              }}
            >
              {t("Show public key")}
            </button>
            {identity && (
              <button
                type="button"
                className="border"
                onClick={() =>
                  void action.run(async () => {
                    const info = await choosePublicKey()
                    if (info) {
                      if (publicKey !== info.publicKey) markChanged()
                      showKey(info)
                    }
                  })
                }
              >
                {t("Load from File…")}
              </button>
            )}
            {copyablePublicKey(publicKey) && <CopyButton value={publicKey.trim()} label="Copy Public Key" />}
          </div>
          <small>{t("Add the public key to ~/.ssh/authorized_keys on the server.")}</small>
        </div>
      </div>
    </>
  )
}

function AgentFields({
  original,
  action,
  active,
}: {
  original?: Host | Identity
  action: EditorAction
  active: boolean
}) {
  const saved = original?.auth === "agent" ? original : undefined
  const initial = saved?.agentSocket ?? ""
  const [kind, setKind] = useState(!initial || initial === "1password" ? initial : "other")
  const defaultPath = /Windows/.test(navigator.userAgent)
    ? "\\\\.\\pipe\\openssh-ssh-agent"
    : "~/.ssh/agent.sock"
  const [path, setPath] = useState(kind === "other" ? initial : defaultPath)
  const [keys, setKeys] = useState<KeyInfo[]>()
  const [loading, setLoading] = useState(false)
  const [problem, setProblem] = useState("")
  const [refresh, setRefresh] = useState<{ socket: string }>()
  const pinInput = useRef<HTMLInputElement>(null)
  const [pub, setPub] = useState(saved && "publicKey" in saved ? (saved.publicKey ?? "") : "")
  const [pin, setPin] = useState(saved?.agentKey || pub)
  const [manual, setManual] = useState(false)
  const socket = kind === "other" ? path.trim() : kind
  const savedId = saved?.id
  useEffect(() => {
    if (!active) return
    setProblem("")
    setKeys(undefined)
    if (kind === "other" && !socket) {
      setLoading(false)
      return
    }
    let current = true
    const manual = refresh?.socket === socket
    setLoading(true)
    async function loadKeys() {
      try {
        // Imported socket paths must never cause a local connection just by opening a form.
        if (socket && savedId && socket === initial && !manual) {
          const permission = await call<LocalPermissions>("local_permissions", { id: savedId })
          if (!current) return
          if (!permission.socket) {
            setProblem("Review this agent socket and choose Refresh to list its keys.")
            return
          }
        }
        const list = await call<KeyInfo[]>("list_agent_keys", { socket })
        if (current) setKeys(list)
      } catch (error) {
        if (current) setProblem(String(error))
      } finally {
        if (current) setLoading(false)
      }
    }
    const timer = window.setTimeout(loadKeys, kind === "other" && !manual ? 500 : 0)
    return () => {
      current = false
      clearTimeout(timer)
    }
  }, [active, socket, initial, kind, savedId, refresh])
  const matching = keys?.find((info) => info.fingerprint === pin || info.publicKey === pin)
  // A different socket must not silently switch a pinned identity to any key.
  const publicKey = pub || matching?.publicKey || ""
  return (
    <>
      <label>
        {t("Agent")}
        <select
          value={kind}
          onChange={(e) => {
            setKind(e.target.value)
            setKeys(undefined)
          }}
        >
          <option value="">{t("System agent (SSH_AUTH_SOCK)")}</option>
          <option value="1password">1Password</option>
          <option value="other">{t("Other socket")}</option>
        </select>
      </label>
      {kind === "other" && (
        <label>
          {t("Socket")}
          <input
            required
            value={path}
            spellCheck={false}
            pattern=".*\S.*"
            placeholder={defaultPath}
            onChange={(e) => {
              setPath(e.target.value)
              setKeys(undefined)
            }}
          />
        </label>
      )}
      <div className="editorControl">
        <span>{t("Key")}</span>
        <div className="editorStack">
          <div className="editorLine">
            <select
              className="grow"
              aria-label={t("Key")}
              title={pin || t("Any key the agent holds")}
              value={manual ? "manual" : (matching?.fingerprint ?? pin)}
              onChange={(e) => {
                const value = e.target.value
                setManual(value === "manual")
                if (value === "manual") return
                const info = keys?.find((k) => k.fingerprint === value)
                if (value && !info) return
                setPin(value)
                setPub(info?.publicKey ?? "")
              }}
            >
              <option value="">{t("Any key the agent holds")}</option>
              {keys?.map((k) => (
                <option value={k.fingerprint} key={k.fingerprint}>
                  {[k.comment, k.algorithm, k.fingerprint].filter(Boolean).join(" · ")}
                </option>
              ))}
              {pin && !matching && !manual && (
                <option value={pin}>
                  {pin} {keys && t("(not in the agent now)")}
                </option>
              )}
              <option value="manual">{t("Specify a public key…")}</option>
            </select>
            <button
              type="button"
              className="border"
              disabled={loading || (kind === "other" && !socket)}
              onClick={() => setRefresh({ socket })}
            >
              <RefreshCw />
              {t(loading ? "Loading…" : "Refresh")}
            </button>
          </div>
          {problem && (
            <small role="status" className="danger">
              {t(problem)}
            </small>
          )}
          {keys?.length === 0 && <small>{t("The agent holds no keys yet.")}</small>}
          {manual && (
            <>
              <input
                aria-label={t("Public key or SHA256 fingerprint")}
                placeholder={t("Public key or SHA256 fingerprint")}
                autoCapitalize="none"
                spellCheck={false}
                value={pin}
                required
                pattern=".*\S.*"
                onChange={(e) => {
                  setPin(e.target.value)
                  setPub(e.target.value.trim().startsWith("SHA256:") ? "" : e.target.value.trim())
                }}
              />
              <div className="editorLine">
                <button
                  type="button"
                  className="border"
                  onClick={() =>
                    void action.run(async () => {
                      const selected = await choosePublicKey()
                      if (selected) {
                        setPub(selected.publicKey)
                        setPin(selected.fingerprint)
                        pinInput.current?.dispatchEvent(new Event("input", { bubbles: true }))
                      }
                    })
                  }
                >
                  {t("Load from File…")}
                </button>
              </div>
            </>
          )}
          {!manual && pin && <code>{pin}</code>}
          {copyablePublicKey(publicKey) && (
            <div className="editorLine">
              <CopyButton value={publicKey} label="Copy Public Key" />
            </div>
          )}
          <small>{t("Select one key to limit sign-in to that key.")}</small>
        </div>
      </div>
      <input type="hidden" name="agentSocket" value={socket} />
      <input ref={pinInput} type="hidden" name="agentKey" value={pin.trim()} />
      <input type="hidden" name="publicKey" value={publicKey} />
    </>
  )
}
