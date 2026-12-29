import { useState } from "react"
import { ChevronRight, Plus } from "lucide-react"
import { call, edit, t } from "./api"
import {
  newHost,
  quick,
  type Auth,
  type Catalog,
  type Forward,
  type Host,
  type Identity,
  type Item,
  type Kind,
  type Snippet,
} from "./model"
import {
  Choices,
  CommentField,
  multiline,
  CopyButton,
  GroupField,
  SecretField,
  readText,
  useEditorAction,
} from "./EditorControls"
import {
  AgentFields,
  KeyFields,
  authorize,
  copyablePublicKey,
  inspectKey,
  readSecret,
} from "./EditorCredentials"
import { EditorFrame } from "./EditorFrame"
import { IdentityForm } from "./EditorIdentity"
import { ForwardEditor, SnippetEditor } from "./EditorTools"
import { validEndpoint, validPort } from "./editorCommands"

export { Modal } from "./EditorFrame"
export { IdentityForm } from "./EditorIdentity"
export const kinds = { host: "Server", identity: "Identity", snippet: "Snippet", forward: "Port Forward" }
export type Draft = { kind: Kind; item?: Item; initial?: Partial<Host> }
export type EditorProps = {
  draft: Draft
  catalog: Catalog
  close: () => void
  done: (catalog: Catalog, open?: Host) => void
  startForward?: (rule: Forward, catalog: Catalog) => void
  boundPort?: number
  onCatalogChange?: (catalog: Catalog) => void
}
export function Editor(props: EditorProps) {
  const {
    draft: { kind, item },
    catalog,
    close,
    done,
  } = props
  switch (kind) {
    case "identity":
      return (
        <IdentityForm
          identity={item as Identity | undefined}
          close={close}
          catalog={catalog}
          done={(next) => done(next)}
        />
      )
    case "snippet":
      return <SnippetEditor key={item?.id} {...props} snippet={item as Snippet | undefined} />
    case "forward":
      return <ForwardEditor key={item?.id} {...props} rule={item as Forward | undefined} />
    case "host":
      return <ServerEditor key={item?.id} {...props} original={item as Host | undefined} />
  }
}

type Verification = { fingerprint: string; banner: string; catalog?: Catalog }

function ServerEditor({
  original,
  draft: { initial },
  catalog,
  close,
  done,
  onCatalogChange,
}: EditorProps & { original?: Host }) {
  const action = useEditorAction()
  const [base] = useState(() => original ?? { ...newHost(), ...initial })
  const [identityCatalog, setIdentityCatalog] = useState<Catalog>()
  const identities = (identityCatalog ?? catalog).identities
  const firstKey = identities.find((i) => i.auth === "key" || i.auth === "agent")
  const [auth, setAuth] = useState<Auth>(
    original?.auth ?? initial?.auth ?? (firstKey ? "identity" : "password"),
  )
  const [identityId, setIdentityId] = useState(base.identity || firstKey?.id || "")
  const [newIdentity, setNewIdentity] = useState(false)
  const [address, setAddress] = useState(base.address)
  const [username, setUsername] = useState(original?.username ?? initial?.username ?? "")
  const [port, setPort] = useState(String(base.port))
  const [connecting, setConnecting] = useState(false)
  const [open, setOpen] = useState(
    !!(base.startup || base.folder || base.comment || base.proxy || base.integration),
  )
  const identity = auth === "identity" ? identities.find((i) => i.id === identityId) : undefined
  const defaultUser = auth === "auto" ? "" : identity?.username || "root"
  const quickEntry = /@|^ssh\s|^[^:]+:\d+$/i.test(address.trim()) ? quick(address) : null
  const target = quickEntry?.address ?? address.trim().replace(/^\[([^\]]+)\]$/, "$1")
  const valid =
    validEndpoint(target) &&
    validPort(Number(port)) &&
    auth !== "pending" &&
    (auth !== "identity" || identity)
  const disabled = action.busy || !valid
  const automatic = identities
    .filter((i) => i.automatic)
    .map((i) => i.name)
    .sort((a, b) => a.localeCompare(b))

  function parseAddress(value: string) {
    const parsed = quick(value)
    if (!parsed?.address || !parsed.port) return false
    setAddress(parsed.address)
    if (value.includes("@")) setUsername(parsed.username ?? "")
    setPort(String(parsed.port))
    return true
  }

  async function submit(data: FormData, intent: string) {
    if (!valid) return
    // Monitoring and pinning may update the catalog while this sheet is open.
    const current = original && catalog.hosts.find((h) => h.id === original.id)
    const host: Host = {
      ...(current ?? base),
      name: readText(data, "name") || target,
      group: readText(data, "group"),
      address: target,
      tags: readText(data, "tags"),
      username: (address.includes("@") && quickEntry?.username) || username.trim() || defaultUser,
      port: quickEntry?.port ?? Number(port),
      auth,
      identity: identity?.id ?? "",
      folder: readText(data, "folder"),
      comment: multiline(data, "comment", base.comment),
      startup: readText(data, "startup"),
      proxy: readText(data, "proxy"),
      integration: data.has("integration"),
      agentSocket: readText(data, "agentSocket"),
      agentKey: readText(data, "agentKey"),
    }
    if (host.address !== base.address || host.port !== base.port) {
      host.banner = ""
      host.lastUsed = 0
    }
    if (/PRIVATE KEY-----/i.test(host.agentKey ?? "")) throw t("Use only a public key in this field.")
    const secret = readSecret(data, auth)
    if (
      original &&
      ["key", "password"].includes(original.auth) &&
      original.auth !== auth &&
      !(await action.ask({
        title: t("Replace the saved credential?"),
        body: t("The previous credential will be removed from this server when you save."),
        action: t("Replace"),
        destructive: true,
      }))
    )
      return
    const trustProxy = await authorize(action, host, original, !!secret)
    if (trustProxy === null) return
    if (intent !== "connect") {
      done(await edit("host", host, secret, trustProxy))
      return
    }
    setConnecting(true)
    try {
      const params = { host, secret, trustProxy }
      let result = await call<Verification>("verify_host", params)
      if (!result.catalog) {
        const { fingerprint } = result
        if (!fingerprint) throw t("No server fingerprint")
        const yes = await action.ask({
          title: t("Verify host key"),
          body: (
            <>
              <strong>
                {host.address} · {host.port}
              </strong>
              <pre>{fingerprint}</pre>
              <p>
                {t(
                  "Check this fingerprint with the server owner before you continue. A changed key will block future connections.",
                )}
              </p>
            </>
          ),
          action: t("Trust and connect"),
        })
        if (!yes) return
        result = await call<Verification>("verify_host", { ...params, fingerprint })
      }
      const saved = result.catalog?.hosts.find((h) => h.id === host.id)
      if (!result.catalog || !saved)
        throw t("Could not save the verified server. Check for changes and try again.")
      done(result.catalog, saved)
    } finally {
      setConnecting(false)
    }
  }

  return (
    <>
      <EditorFrame
        title={t(original ? "Edit Server" : "New Server")}
        action={action}
        confirmClose
        close={close}
        submit={submit}
        submitting={connecting ? t("Connecting…") : undefined}
        footer={
          <>
            <button type="submit" disabled={disabled} className="border" title={t("Save without connecting")}>
              {t("Save")}
            </button>
            <button
              type="submit"
              disabled={disabled}
              value="connect"
              className="primary"
              title={t("Check the connection, save, and open a terminal")}
            >
              {t("Connect")}
            </button>
          </>
        }
      >
        <input
          aria-label={t("Address")}
          required
          className="address"
          placeholder={t("IP or hostname")}
          autoCapitalize="none"
          spellCheck={false}
          value={address}
          onBlur={() => {
            if (quickEntry) parseAddress(address)
          }}
          onPaste={(e) => {
            const text = e.clipboardData.getData("text")
            if (/@|^ssh\s|:\d+$/i.test(text.trim()) && parseAddress(text)) e.preventDefault()
          }}
          onChange={(e) => {
            const text = e.target.value
            if (text.length - address.length > 1 && /@|^ssh\s/i.test(text) && parseAddress(text)) return
            setAddress(text)
          }}
          onKeyDown={(e) => {
            if (e.key !== "Enter" || e.nativeEvent.isComposing) return
            e.preventDefault()
            if (/@|^ssh\s/i.test(address) && parseAddress(address)) return
            const button = e.currentTarget.form?.querySelector<HTMLButtonElement>('button[value="connect"]')
            if (!disabled && button) e.currentTarget.form?.requestSubmit(button)
          }}
        />
        {target && !validEndpoint(target) && (
          <small className="danger">{t("Enter an IP address or hostname.")}</small>
        )}
        <fieldset className="serverFields">
          <legend>{t("General")}</legend>
          <label>
            {t("Label")}
            <input
              name="name"
              placeholder={address || "prod-web-01"}
              defaultValue={base.name === base.address ? "" : base.name}
            />
          </label>
          <GroupField items={catalog.hosts} value={base.group} placeholder="None" />
          <label>
            {t("Tags")}
            <input name="tags" placeholder="prod, tokyo" defaultValue={base.tags} />
          </label>
        </fieldset>
        <fieldset className="serverFields">
          <legend>SSH</legend>
          <label>
            {t("Username")}
            <input
              name="username"
              value={username}
              onChange={(e) => setUsername(e.target.value)}
              autoCapitalize="none"
              spellCheck={false}
              placeholder={defaultUser || t("Use identity username")}
            />
          </label>
          <label>
            {t("Port")}
            <span className="editorLine">
              <input
                name="port"
                required
                type="number"
                min={1}
                max={65535}
                value={port}
                onChange={(e) => setPort(e.target.value)}
              />
              {!validPort(Number(port)) && <span className="danger">1–65535</span>}
            </span>
          </label>
        </fieldset>
        <fieldset className="serverFields">
          <legend>{t("Credentials")}</legend>
          {auth === "pending" && (
            <p className="danger">{t("Choose an authentication method before connecting.")}</p>
          )}
          <div className="editorControl">
            <span>{t("Sign in with")}</span>
            <Choices
              label="Sign in with"
              options={[
                ["password", "Password"],
                ["key", "SSH key"],
                ["identity", "Identity"],
                ["agent", "Agent"],
                ["auto", "Auto"],
                ["none", "None"],
              ]}
              selected={auth}
              select={(value) => setAuth(value)}
            />
          </div>
          {auth === "password" && (
            <>
              <SecretField retain={original?.auth === "password"} />
              <small>{t("Kept with this server only.")}</small>
            </>
          )}
          {auth === "key" && (
            <>
              <KeyFields original={original} action={action} />
              <div className="editorIndent">
                <button type="button" className="border" onClick={() => setNewIdentity(true)}>
                  <Plus />
                  {t("New Key…")}
                </button>
              </div>
            </>
          )}
          {auth === "identity" && (
            <>
              <div className="editorControl">
                <span>{t("Identity")}</span>
                <div className="editorLine">
                  <select
                    aria-label={t("Identity")}
                    className="grow"
                    required
                    value={identity?.id ?? ""}
                    onChange={(e) => setIdentityId(e.target.value)}
                  >
                    <option value="">{t("Choose an identity")}</option>
                    {identities.map((i) => (
                      <option value={i.id} key={i.id}>
                        {i.name} · {t(i.auth)}
                      </option>
                    ))}
                  </select>
                  <button type="button" className="border" onClick={() => setNewIdentity(true)}>
                    <Plus />
                    {t("New Key…")}
                  </button>
                </div>
              </div>
              {identity && (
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
            </>
          )}
          {auth === "agent" && <AgentFields original={original} action={action} />}
          {auth === "none" && (
            <small>
              {t("Use only if the server lets you sign in without a password or key, such as Tailscale SSH.")}
            </small>
          )}
          {auth === "auto" && (
            <div className="editorIndent editorStack">
              <small>
                {t(
                  "Try approved identities in name order. Leave the username blank to use each identity’s username.",
                )}
              </small>
              <div>{automatic.join(", ") || t("No identities allow automatic sign-in.")}</div>
            </div>
          )}
        </fieldset>
        <details className="serverAdvanced" open={open} onToggle={(e) => setOpen(e.currentTarget.open)}>
          <summary>
            <ChevronRight />
            {t("Advanced")}
          </summary>
          <fieldset className="serverFields">
            <label>
              {t("SFTP start folder")}
              <input name="folder" placeholder={t("Home folder")} defaultValue={base.folder} />
            </label>
            <label>
              {t("Startup snippet")}
              <select name="startup" defaultValue={base.startup}>
                <option value="">{t("None")}</option>
                {catalog.snippets.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.name}
                  </option>
                ))}
              </select>
            </label>
            <CommentField value={base.comment} />
            <label>
              {t("Proxy command")}
              <input
                name="proxy"
                placeholder="cloudflared access ssh --hostname %h"
                spellCheck={false}
                autoCapitalize="none"
                defaultValue={base.proxy}
              />
            </label>
            <small>
              {t(
                "This command runs locally. Use %h for the address and %p for the port. Leave blank to connect directly.",
              )}
            </small>
            <label>
              {t("Shell integration")}
              <input type="checkbox" role="switch" name="integration" defaultChecked={base.integration} />
            </label>
            <small>
              {t(
                "Files follows the terminal folder. New terminals ask bash, zsh or fish to report the folder at each prompt.",
              )}
            </small>
            {original && (
              <div className="editorControl">
                <span>{t("Last banner")}</span>
                <pre>{base.banner || t("None")}</pre>
              </div>
            )}
          </fieldset>
        </details>
      </EditorFrame>
      {newIdentity && (
        <IdentityForm
          catalog={identityCatalog ?? catalog}
          close={() => setNewIdentity(false)}
          done={(next) => {
            if (onCatalogChange) onCatalogChange(next)
            else setIdentityCatalog(next)
          }}
          created={(id) => {
            setIdentityId(id)
            setAuth("identity")
            setNewIdentity(false)
          }}
        />
      )}
    </>
  )
}
