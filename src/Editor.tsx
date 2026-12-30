import { useEffect, useLayoutEffect, useRef, useState } from "react"
import { ChevronRight } from "lucide-react"
import { call, edit, t } from "./api"
import {
  newHost,
  presetDefaults,
  protocolPorts,
  fileProtocols,
  quick,
  type Auth,
  type Catalog,
  type Forward,
  type Host,
  type Identity,
  type Item,
  type Kind,
  type Protocol,
  type DevicePreset,
  type FtpSecurity,
  type Snippet,
  enabledProtocols,
  protocolChoices,
  protocolNames,
} from "./model"
import { CommentField, multiline, GroupField, readText, useEditorAction } from "./EditorControls"
import { ServerCredentials, authorize, readSecret } from "./EditorCredentials"
import { EditorFrame } from "./EditorFrame"
import { IdentityForm } from "./EditorIdentity"
import { ForwardEditor, SnippetEditor } from "./EditorTools"
import { validEndpoint, validPort } from "./editorCommands"
import { credentialProblem, serverAuth, serverTags, startVerification } from "./serverEditorModel"
import { isLoginFailure } from "./sshDiagnostics"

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
  onIdentityCreated?: (id: string) => void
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
          created={props.onIdentityCreated}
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

function ServerError({ message }: { message: string }) {
  const ref = useRef<HTMLElement>(null)
  useLayoutEffect(() => {
    ref.current?.scrollIntoView({ block: "nearest" })
  }, [message])
  return (
    <small ref={ref} className="error serverError" role="alert">
      {message}
    </small>
  )
}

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
  const initialAuth = original?.auth ?? initial?.auth ?? (firstKey ? "identity" : "password")
  const [auth, setAuth] = useState<Auth>(
    base.protocol !== "ssh" && ["agent", "auto", "key", "identity", "pending"].includes(initialAuth)
      ? "password"
      : initialAuth,
  )
  const [identityId, setIdentityId] = useState(base.identity || firstKey?.id || "")
  const [protocol, setProtocol] = useState<Protocol>(base.protocol ?? "ssh")
  const [protocols, setProtocols] = useState<Protocol[]>(() => enabledProtocols(base))
  const [preset, setPreset] = useState<DevicePreset>(base.preset ?? "server")
  const [ftpSecurity, setFtpSecurity] = useState<FtpSecurity>(base.ftpSecurity ?? "required")
  const [keyValid, setKeyValid] = useState(original?.auth === "key")
  const [newIdentity, setNewIdentity] = useState(false)
  const [address, setAddress] = useState(base.address)
  const [region, setRegion] = useState(base.region ?? "")
  const [username, setUsername] = useState(original?.username ?? initial?.username ?? "")
  const [port, setPort] = useState(String(base.port))
  const [connecting, setConnecting] = useState(false)
  const [problem, setProblem] = useState<{ login: boolean; message: string }>()
  const verification = useRef<ReturnType<typeof startVerification<Verification>> | undefined>(undefined)
  useEffect(
    () => () => {
      const request = verification.current
      verification.current = undefined
      if (request) void request.cancel().catch(() => {})
    },
    [],
  )
  const [open, setOpen] = useState(
    !!(base.startup || base.folder || base.comment || base.proxy || base.integration),
  )
  const identity = auth === "identity" ? identities.find((i) => i.id === identityId) : undefined
  const defaultUser = auth === "auto" ? "" : identity?.username || "root"
  const quickEntry = /@|^ssh\s|:\d+$/i.test(address.trim()) ? quick(address, Number(port)) : null
  const target = quickEntry?.address ?? address.trim().replace(/^\[([^\]]+)\]$/, "$1")
  const loginName = (address.includes("@") && quickEntry?.username) || username.trim() || defaultUser
  const valid = validEndpoint(target) && validPort(Number(port)) && (auth !== "key" || keyValid)
  const disabled = action.busy || !valid

  function chooseProtocol(next: Protocol) {
    setProtocol(next)
    setProtocols((current) => (current.includes(next) ? current : [...current, next]))
    if (!port || Number(port) === protocolPorts[protocol]) setPort(String(protocolPorts[next]))
    if (next !== "ssh" && ["agent", "auto", "key", "identity", "pending"].includes(auth)) setAuth("password")
  }

  function toggleProtocol(next: Protocol) {
    if (protocols.includes(next)) {
      if (protocols.length === 1) return
      const remaining = protocols.filter((value) => value !== next)
      setProtocols(remaining)
      if (protocol === next) chooseProtocol(remaining[0])
      return
    }
    setProtocols((current) => [...current, next])
  }

  useEffect(() => {
    const value = target
    if (!value) return
    let live = true
    const timer = window.setTimeout(() => {
      void call<string>("resolve_region", { address: value })
        .then((next) => {
          if (live && next) setRegion(next)
        })
        .catch(() => {})
    }, 350)
    return () => {
      live = false
      window.clearTimeout(timer)
    }
  }, [target])

  function parseAddress(value: string) {
    const parsed = quick(value, Number(port))
    if (!parsed?.address || !parsed.port) return false
    setAddress(parsed.address)
    if (value.includes("@")) setUsername(parsed.username ?? "")
    setPort(String(parsed.port))
    return true
  }

  async function verify(params: Record<string, unknown>) {
    const request = startVerification(
      (requestId) => call<Verification>("verify_host", { ...params, requestId }),
      (requestId) => call<boolean>("cancel_verify_host", { requestId }),
    )
    verification.current = request
    try {
      const result = await request.result
      if (request === verification.current) return result
    } catch (error) {
      if (request === verification.current) {
        const message = String(error)
        setProblem({ login: isLoginFailure(message) || credentialProblem(message), message: t(message) })
      }
    } finally {
      if (request === verification.current) verification.current = undefined
    }
  }

  async function submit(data: FormData, intent: string) {
    if (!valid) return
    setProblem(undefined)
    const secret = readSecret(data, auth)
    const method = serverAuth(auth, original?.auth, !!secret, !!identity)
    if (intent === "connect" && method === "pending") {
      setProblem({
        login: true,
        message: t(
          auth === "password"
            ? "Enter a password to connect, or save this server and set up login later."
            : auth === "identity"
              ? "Choose an identity"
              : "Choose an authentication method before connecting.",
        ),
      })
      return
    }
    // Monitoring and pinning may update the catalog while this sheet is open.
    const current = original && catalog.hosts.find((h) => h.id === original.id)
    const host: Host = {
      ...(current ?? base),
      name: readText(data, "name") || target,
      group: readText(data, "group"),
      address: target,
      tags: serverTags(readText(data, "tags")),
      username: loginName,
      port: quickEntry?.port ?? Number(port),
      protocol,
      protocols: enabledProtocols({ protocol, protocols }),
      auth: method,
      identity: identity?.id ?? "",
      preset,
      ftpSecurity,
      region,
      folder: protocol === "ssh" || fileProtocols.has(protocol) ? readText(data, "folder") : "",
      comment: multiline(data, "comment", base.comment),
      startup: protocol === "ssh" ? readText(data, "startup") : "",
      proxy: protocol === "ssh" ? readText(data, "proxy") : "",
      integration: protocol === "ssh" && data.has("integration"),
      agentSocket: readText(data, "agentSocket"),
      agentKey: readText(data, "agentKey"),
    }
    if (/PRIVATE KEY-----/i.test(host.agentKey ?? "")) throw t("Use only a public key in this field.")
    if (
      original &&
      ["key", "password"].includes(original.auth) &&
      original.auth !== method &&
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
    if (protocol !== "ssh") {
      if (intent !== "connect") {
        done(await edit("host", host, secret, false))
      } else {
        const saved = await edit("host", host, secret, false)
        done(saved, saved.hosts.find((item) => item.id === host.id))
      }
      return
    }
    if (intent !== "connect") {
      done(await edit("host", host, secret, trustProxy))
      return
    }
    setConnecting(true)
    try {
      const params = { host, secret, trustProxy }
      let result = await verify(params)
      if (!result) return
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
        result = await verify({ ...params, fingerprint })
        if (!result) return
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
        server={original ? "edit" : "new"}
        confirmClose
        changed={() => setProblem(undefined)}
        close={close}
        submit={submit}
        cancelSubmit={connecting ? async () => verification.current?.cancel() ?? false : undefined}
        submitting={connecting ? t("Connecting…") : undefined}
        footer={
          <>
            <button
              type="submit"
              disabled={disabled}
              className="border"
              title={t("Save without connecting") + (navigator.platform.startsWith("Mac") ? " (⌘S)" : " (Ctrl+S)")}
            >
              {t("Save")}
            </button>
            <button
              type="submit"
              disabled={disabled}
              value="connect"
              className="primary"
              title={t("Check the connection, save, and open a terminal") + " (↩)"}
            >
              {t("Connect")}
            </button>
          </>
        }
      >
        <input type="hidden" name="auth" value={auth} />
        <input
          name="address"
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
        {problem && !problem.login && <ServerError message={problem.message} />}
        <fieldset className="serverFields">
          <legend>{t("General")}</legend>
          <label>
            {t("Default protocol")}
            <select
              name="protocol"
              value={protocol}
              onChange={(e) => {
                chooseProtocol(e.target.value as Protocol)
              }}
            >
              {protocolChoices.map((value) => (
                <option key={value} value={value}>{t(protocolNames[value])}</option>
              ))}
            </select>
          </label>
          <fieldset className="protocolCapabilities">
            <legend>{t("Enabled connections")}</legend>
            <div className="protocolChoices">
              {protocolChoices.map((value) => (
                <label key={value} className={protocols.includes(value) ? "chosen" : ""}>
                  <input
                    type="checkbox"
                    checked={protocols.includes(value)}
                    onChange={() => toggleProtocol(value)}
                    aria-label={t(protocolNames[value])}
                  />
                  <span>{t(protocolNames[value])}</span>
                </label>
              ))}
            </div>
            <small>{t("SSH includes SFTP for the Files workspace. Enable other services here whenever this machine provides them.")}</small>
          </fieldset>
          <label>
            {t("Device preset")}
            <select
              name="preset"
              value={preset}
              onChange={(e) => {
                const next = e.target.value as DevicePreset
                setPreset(next)
                const defaults = presetDefaults[next]
                if (!protocol || protocol === presetDefaults[preset].protocol) {
                  chooseProtocol(defaults.protocol)
                  setPort(String(defaults.port))
                }
                setProtocols(defaults.protocols)
              }}
            >
              <option value="server">{t("Server")}</option>
              <option value="switch">{t("Switch")}</option>
              <option value="nas">{t("NAS")}</option>
              <option value="router">{t("Router")}</option>
              <option value="custom">{t("Custom")}</option>
            </select>
          </label>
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
            <input name="tags" placeholder="prod, tokyo" defaultValue={serverTags(base.tags)} />
          </label>
        </fieldset>
        <fieldset className="serverFields">
          <legend>{protocol.toUpperCase()}</legend>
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
        <ServerCredentials
          auth={auth}
          setAuth={setAuth}
          identity={identity}
          catalog={identityCatalog ?? catalog}
          setIdentityId={setIdentityId}
          createIdentity={() => setNewIdentity(true)}
          original={original}
          action={action}
          username={loginName}
          address={target}
          onKeyValidity={setKeyValid}
          error={problem?.login && <ServerError message={problem.message} />}
        />
        <details className="serverAdvanced" open={open} onToggle={(e) => setOpen(e.currentTarget.open)}>
          <summary>
            <ChevronRight />
            {t("Advanced")}
          </summary>
          <fieldset className="serverFields">
            <CommentField value={base.comment} compact />
            {protocol === "ssh" ? (
              <>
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
              </>
            ) : fileProtocols.has(protocol) ? (
              <>
                <label>
                  {protocol === "smb" ? t("SMB share") : t("File start folder")}
                  <input
                    name="folder"
                    placeholder={protocol === "smb" ? "documents" : "/"}
                    defaultValue={base.folder}
                    spellCheck={false}
                    autoCapitalize="none"
                  />
                </label>
                {protocol === "ftp" && (
                  <label>
                    {t("FTP security")}
                    <select value={ftpSecurity} onChange={(e) => setFtpSecurity(e.target.value as FtpSecurity)}>
                      <option value="required">{t("FTPS required")}</option>
                      <option value="preferred">{t("FTPS preferred")}</option>
                      <option value="plain">{t("Plain FTP")}</option>
                    </select>
                  </label>
                )}
                <small>{t("File protocols are limited to the Files workspace.")}</small>
              </>
            ) : (
              <small>{t("SSH advanced options are available for SSH servers only.")}</small>
            )}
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
