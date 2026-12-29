import { useEffect, useRef, useState } from "react"
import { FolderOpen, KeyRound, LockKeyhole, RefreshCw } from "lucide-react"
import { call, choosePath, t } from "./api"
import type { Auth, Host, Identity } from "./model"
import { CopyButton, SecretField, type EditorAction } from "./EditorControls"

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
            : record.name}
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

export function readSecret(data: FormData, auth: Auth) {
  if (auth !== "key" && auth !== "password") return
  const value = String(data.get("value") ?? "")
  if (!value) return
  return {
    value: auth === "key" ? value.trim() + "\n" : value,
    passphrase: auth === "key" ? String(data.get("passphrase") ?? "") : "",
  }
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

async function choosePublicKey() {
  const path = await choosePath("file", { title: t("Public key") })
  if (path) return call<KeyInfo>("load_public_key", { path })
}

export function KeyFields({
  original,
  action,
  identity = false,
  generate,
  setGenerate,
  changed,
}: {
  original?: Host | Identity
  action: EditorAction
  identity?: boolean
  generate?: boolean
  setGenerate?: (value: boolean) => void
  changed?: () => void
}) {
  const saved = original?.auth === "key"
  const [replace, setReplace] = useState(false)
  const [pasted, setPasted] = useState(false)
  const sealed = saved && !replace
  const [publicKey, setPublicKey] = useState(
    saved && "publicKey" in original ? (original.publicKey ?? "") : "",
  )
  const [fingerprint, setFingerprint] = useState("")
  const keyInput = useRef<HTMLTextAreaElement>(null)
  function showKey(info?: KeyInfo) {
    setPublicKey(info?.publicKey ?? "")
    setFingerprint(info?.fingerprint ?? "")
  }
  const replaceKey = () => {
    setReplace(true)
    showKey()
    changed?.()
  }
  return (
    <>
      <div className="editorControl">
        <span>{t("Private key")}</span>
        {sealed ? (
          <div className="editorLine sealedKey">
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
        ) : generate ? (
          <div className="editorLine sealedKey">
            <KeyRound />
            <span className="grow">{t("Generate a new Ed25519 key when saving.")}</span>
            <button className="border" type="button" onClick={() => setGenerate?.(false)}>
              {t("Import")}
            </button>
          </div>
        ) : (
          <div className="editorStack">
            {pasted && (
              <div className="editorLine sealedKey">
                <LockKeyhole />
                <span className="grow">•••••• {t("Private key")}</span>
                <button
                  type="button"
                  className="border"
                  onClick={() => {
                    if (keyInput.current) keyInput.current.value = ""
                    setPasted(false)
                    showKey()
                  }}
                >
                  {t("Replace…")}
                </button>
              </div>
            )}
            <textarea
              ref={keyInput}
              hidden={pasted}
              name="value"
              aria-label={t("Private key")}
              autoCapitalize="none"
              spellCheck={false}
              rows={identity ? 5 : 3}
              required
              placeholder={t("Paste a private key or enter its file path. TamioX saves an encrypted copy.")}
              onChange={(e) => {
                // Leave the pasted secret in the input until submission, outside React state.
                setPasted(privateMaterial.test(e.target.value) && e.target.value.includes("\n"))
                showKey()
              }}
            />
            <div className="editorLine wrap" hidden={pasted}>
              <button
                type="button"
                className="border"
                onClick={() =>
                  void action.run(async () => {
                    const path = await choosePath("file", { title: t("Private key") })
                    if (!path || !keyInput.current) return
                    setPasted(false)
                    keyInput.current.value = path
                    keyInput.current.dispatchEvent(new Event("input", { bubbles: true }))
                    showKey()
                  })
                }
              >
                <FolderOpen />
                {t("Load from File…")}
              </button>
              {identity && (
                <button
                  type="button"
                  className="border"
                  onClick={() => {
                    showKey()
                    setGenerate?.(true)
                  }}
                >
                  <KeyRound />
                  {t("Generate Ed25519 Key")}
                </button>
              )}
            </div>
          </div>
        )}
      </div>
      {!sealed && <SecretField passphrase />}
      {!generate && (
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
                onClick={(e) => {
                  const secret = readSecret(new FormData(e.currentTarget.form!), "key")
                  void action.run(async () => {
                    if (!sealed && !secret) throw t("Enter a private key first.")
                    const info = await call<KeyInfo>(
                      "inspect_private_key",
                      sealed
                        ? identity
                          ? { identityId: original.id }
                          : { hostId: original.id }
                        : { secret },
                    )
                    if (identity && publicKey !== info.publicKey) changed?.()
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
                        if (publicKey !== info.publicKey) changed?.()
                        showKey(info)
                      }
                    })
                  }
                >
                  {t("Load from File…")}
                </button>
              )}
              {copyablePublicKey(publicKey) && <CopyButton value={publicKey.trim()} />}
            </div>
            <small>{t("Add the public key to ~/.ssh/authorized_keys on the server.")}</small>
          </div>
        </div>
      )}
    </>
  )
}

export function AgentFields({ original, action }: { original?: Host | Identity; action: EditorAction }) {
  const saved = original?.auth === "agent" ? original : undefined
  const initial = saved?.agentSocket ?? ""
  const [kind, setKind] = useState(!initial || initial === "1password" ? initial : "other")
  const [path, setPath] = useState(kind === "other" ? initial : "")
  const [keys, setKeys] = useState<KeyInfo[]>()
  const [pub, setPub] = useState(saved && "publicKey" in saved ? (saved.publicKey ?? "") : "")
  const [pin, setPin] = useState(saved?.agentKey || pub)
  const [manual, setManual] = useState(false)
  const socket = kind === "other" ? path.trim() : kind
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
            placeholder={
              /Windows/.test(navigator.userAgent) ? "\\\\.\\pipe\\openssh-ssh-agent" : "~/.ssh/agent.sock"
            }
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
              disabled={kind === "other" && !socket}
              onClick={() =>
                void action.run(async () => {
                  setKeys(undefined)
                  setKeys(await call<KeyInfo[]>("list_agent_keys", { socket }))
                })
              }
            >
              <RefreshCw />
              {t("Refresh")}
            </button>
          </div>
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
          <small>{t("Refresh to list keys. Select one to limit sign-in to that key.")}</small>
        </div>
      </div>
      <input type="hidden" name="agentSocket" value={socket} />
      <input type="hidden" name="agentKey" value={pin.trim()} />
      <input type="hidden" name="publicKey" value={publicKey} />
    </>
  )
}
