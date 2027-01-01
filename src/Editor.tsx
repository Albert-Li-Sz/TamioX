import { useEffect, useLayoutEffect, useRef, useState } from "react"
import { ChevronDown, ChevronRight } from "lucide-react"
import { call, desktop, edit, t } from "./api"
import {
  newHost,
  connectionFor,
  categoryProtocols,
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
  type ProtocolConnection,
  type DevicePreset,
  type FtpSecurity,
  type Snippet,
  enabledProtocols,
  protocolChoices,
  protocolNames,
  protocolLabel,
  hostForProtocol,
} from "./model"
import { CommentField, multiline, GroupField, readText, useEditorAction } from "./EditorControls"
import { ServerCredentials, authorize, readSecret } from "./EditorCredentials"
import { EditorFrame } from "./EditorFrame"
import { IdentityForm } from "./EditorIdentity"
import { ForwardEditor, SnippetEditor } from "./EditorTools"
import { validEndpoint, validPort, validSmbFolder } from "./editorCommands"
import { credentialProblem, savedSshSettings, serverAuth, serverTags, startVerification } from "./serverEditorModel"
import { isLoginFailure } from "./sshDiagnostics"

export { Modal } from "./EditorFrame"
export { IdentityForm } from "./EditorIdentity"
export { kinds } from "./model"
export type Draft = { kind: Kind; item?: Item; initial?: Partial<Host>; protocol?: Protocol }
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

function ProtocolPicker({
  value,
  values,
  onChange,
}: {
  value: Protocol
  values: Protocol[]
  onChange: (value: Protocol) => void
}) {
  const [open, setOpen] = useState(false)
  const [popoverActive, setPopoverActive] = useState(false)
  const [menuStyle, setMenuStyle] = useState<{ left: number; top: number; width: number; maxHeight: number }>()
  const ref = useRef<HTMLDivElement>(null)
  const triggerRef = useRef<HTMLButtonElement>(null)
  const menuRef = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    if (!open) {
      setPopoverActive(false)
      setMenuStyle(undefined)
      return
    }
    const menu = menuRef.current
    const trigger = triggerRef.current
    if (!menu || !trigger) return
    let promoted = false
    // Promote into the Top Layer above the modal dialog so sheetBody scroll
    // overflow and dialog clipping can never cut off the protocol list.
    if (typeof menu.showPopover === "function") {
      try {
        if (!menu.matches(":popover-open")) menu.showPopover()
        promoted = true
      } catch {
        promoted = false
      }
    }
    setPopoverActive(promoted)
    const updatePosition = () => {
      if (!trigger.isConnected) {
        setOpen(false)
        return
      }
      if (!promoted) return
      const rect = trigger.getBoundingClientRect()
      const spaceBelow = window.innerHeight - rect.bottom - 12
      const spaceAbove = rect.top - 12
      const openUp = spaceBelow < 160 && spaceAbove > spaceBelow
      const maxHeight = Math.max(96, Math.min(320, Math.floor((openUp ? spaceAbove : spaceBelow))))
      const menuHeight = Math.min(menu.scrollHeight || maxHeight, maxHeight)
      const top = openUp ? Math.max(8, rect.top - menuHeight - 4) : rect.bottom + 4
      const left = Math.max(8, Math.min(rect.left, window.innerWidth - rect.width - 8))
      setMenuStyle({ left, top, width: rect.width, maxHeight })
    }
    updatePosition()
    menu.querySelector<HTMLButtonElement>('[role="option"][aria-selected="true"]')?.focus({ preventScroll: true })
    const onScroll = (event: Event) => {
      if (event.target instanceof Node && menu.contains(event.target)) return
      updatePosition()
    }
    window.addEventListener("resize", updatePosition)
    window.addEventListener("scroll", onScroll, true)
    return () => {
      window.removeEventListener("resize", updatePosition)
      window.removeEventListener("scroll", onScroll, true)
      if (promoted && typeof menu.hidePopover === "function") {
        try {
          if (menu.matches(":popover-open")) menu.hidePopover()
        } catch {
          /* Ignore teardown errors when the node is already detached. */
        }
      }
    }
  }, [open, values.length])
  useEffect(() => {
    if (!open) return
    const close = (event: PointerEvent) => {
      const target = event.target as Node
      if (!ref.current?.contains(target) && !menuRef.current?.contains(target)) setOpen(false)
    }
    document.addEventListener("pointerdown", close, true)
    return () => document.removeEventListener("pointerdown", close, true)
  }, [open])
  function choose(next: Protocol) {
    onChange(next)
    setOpen(false)
  }
  return (
    <div className="protocolPicker" ref={ref}>
      <input type="hidden" name="protocol" value={value} />
      <button
        ref={triggerRef}
        type="button"
        className="protocolPickerTrigger"
        aria-haspopup="listbox"
        aria-expanded={open}
        onPointerDown={(event) => {
          event.preventDefault()
          setOpen((current) => !current)
        }}
        onKeyDown={(event) => {
          if (event.key === "Escape" && open) {
            event.preventDefault()
            event.stopPropagation()
            setOpen(false)
          }
          if ((event.key === "Enter" || event.key === " ") && !open) {
            event.preventDefault()
            setOpen(true)
          }
        }}
      >
        {t(protocolNames[value])}
        <ChevronDown aria-hidden />
      </button>
      {open && (
        <div
          ref={menuRef}
          popover="manual"
          className="protocolPickerMenu"
          role="listbox"
          aria-label={t("Default protocol")}
          style={popoverActive && menuStyle ? menuStyle : undefined}
        >
          {values.map((option) => (
            <button
              type="button"
              className="protocolPickerOption"
              role="option"
              aria-selected={option === value}
              key={option}
              onPointerDown={(event) => {
                event.preventDefault()
                event.stopPropagation()
                choose(option)
              }}
              onKeyDown={(event) => {
                if (event.key === "Enter" || event.key === " ") {
                  event.preventDefault()
                  choose(option)
                } else if (event.key === "Escape") {
                  event.preventDefault()
                  event.stopPropagation()
                  setOpen(false)
                  triggerRef.current?.focus()
                } else if (["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) {
                  event.preventDefault()
                  const options = Array.from(
                    menuRef.current?.querySelectorAll<HTMLButtonElement>('[role="option"]') ?? [],
                  )
                  const index = options.indexOf(event.currentTarget)
                  const next = event.key === "Home" ? 0
                    : event.key === "End" ? options.length - 1
                    : (index + (event.key === "ArrowDown" ? 1 : -1) + options.length) % options.length
                  options[next]?.focus()
                }
              }}
            >
              {t(protocolNames[option])}
            </button>
          ))}
        </div>
      )}
    </div>
  )
}

function ServerEditor({
  original,
  draft: { initial, protocol: initialProtocol },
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
  const [protocol, setProtocol] = useState<Protocol>(initialProtocol ?? base.protocol ?? "ssh")
  const [protocols, setProtocols] = useState<Protocol[]>(() => enabledProtocols(base))
  const [defaultProtocol, setDefaultProtocol] = useState<Protocol>(
    base.protocol ?? enabledProtocols(base)[0] ?? "ssh",
  )
  const [ports, setPorts] = useState<Partial<Record<Protocol, string>>>(() => {
    const values = Object.fromEntries(
      protocolChoices.map((value) => {
        const configured = connectionFor(base, value)
        return [value, String(value === base.protocol ? base.port : configured.port ?? protocolPorts[value])]
      }),
    ) as Partial<Record<Protocol, string>>
    return values
  })
  const [usernames, setUsernames] = useState<Partial<Record<Protocol, string>>>(() => {
    const values = Object.fromEntries(
      protocolChoices.map((value) => {
        const configured = connectionFor(base, value)
        return [value, configured.username ?? (value === base.protocol ? base.username : "")]
      }),
    ) as Partial<Record<Protocol, string>>
    return values
  })
  const [auths, setAuths] = useState<Partial<Record<Protocol, Auth>>>(() => {
    const values = Object.fromEntries(
      protocolChoices.map((value) => {
        const configured = connectionFor(base, value)
        return [
          value,
          configured.auth ??
            (value === base.protocol ? base.auth : value === "serial" || value === "nfs" ? "none" : "password"),
        ]
      }),
    ) as Partial<Record<Protocol, Auth>>
    return values
  })
  const [identityIds, setIdentityIds] = useState<Partial<Record<Protocol, string>>>(() => {
    const values = Object.fromEntries(
      protocolChoices.map((value) => {
        const configured = connectionFor(base, value)
        return [value, configured.identity ?? (value === base.protocol ? base.identity || firstKey?.id || "" : "")]
      }),
    ) as Partial<Record<Protocol, string>>
    return values
  })
  const port = ports[protocol] ?? String(protocolPorts[protocol])
  const username = usernames[protocol] ?? ""
  const auth = auths[protocol] ?? (protocol === "serial" ? "none" : "password")
  const identityId = identityIds[protocol] ?? ""
  const setPort = (value: string) => setPorts((current) => ({ ...current, [protocol]: value }))
  const setUsername = (value: string) => setUsernames((current) => ({ ...current, [protocol]: value }))
  const setAuth = (value: Auth) => setAuths((current) => ({ ...current, [protocol]: value }))
  const setIdentityId = (value: string) => setIdentityIds((current) => ({ ...current, [protocol]: value }))
  const [folders, setFolders] = useState<Partial<Record<Protocol, string>>>(() => {
    const values = Object.fromEntries(
      protocolChoices.map((value) => {
        const configured = connectionFor(base, value)
        return [value, configured.folder ?? (value === base.protocol ? base.folder : "")]
      }),
    ) as Partial<Record<Protocol, string>>
    return values
  })
  const folder = folders[protocol] ?? ""
  const updateFolder = (value: string) => {
    setFolders((current) => ({ ...current, [protocol]: value }))
  }
  const serial = connectionFor(base, "serial")
  const [serialDevice, setSerialDevice] = useState(serial.device ?? (base.protocol === "serial" ? base.address : ""))
  const [serialBaudRate, setSerialBaudRate] = useState(String(serial.baudRate ?? 115200))
  const [serialDataBits, setSerialDataBits] = useState(String(serial.dataBits ?? 8))
  const [serialParity, setSerialParity] = useState(serial.parity ?? "none")
  const [serialStopBits, setSerialStopBits] = useState(serial.stopBits ?? "1")
  const [serialFlowControl, setSerialFlowControl] = useState(serial.flowControl ?? "none")
  const [serialDevices, setSerialDevices] = useState<string[]>([])
  const smb = connectionFor(base, "smb")
  const [smbWorkgroup, setSmbWorkgroup] = useState(smb.workgroup ?? "")
  const webdav = connectionFor(base, "webdav")
  const [webdavScheme, setWebdavScheme] = useState<"http" | "https">(webdav.webdavScheme ?? "https")
  const [preset, setPreset] = useState<DevicePreset>(base.preset ?? "server")
  const [ftpSecurity, setFtpSecurity] = useState<FtpSecurity>(base.ftpSecurity ?? "required")
  const [keyValid, setKeyValid] = useState(original?.auth === "key")
  const [newIdentity, setNewIdentity] = useState(false)
  const [address, setAddress] = useState(
    base.protocol === "serial" && (!serial.device || serial.device === base.address) ? "" : base.address,
  )
  const protocolTabs = useRef<HTMLDivElement>(null)
  const [sshDraft, setSshDraft] = useState<ReturnType<typeof savedSshSettings>>()
  const sshFields = sshDraft ?? {
    startup: base.startup ?? "",
    proxy: base.proxy ?? "",
    integration: base.integration ?? false,
  }
  useLayoutEffect(() => {
    const bar = protocolTabs.current
    const selected = bar?.querySelector<HTMLElement>("[aria-selected=true]")
    if (!bar || !selected) return
    const bounds = bar.getBoundingClientRect()
    const tab = selected.getBoundingClientRect()
    if (tab.left < bounds.left) bar.scrollLeft += Math.floor(tab.left - bounds.left)
    else if (tab.right > bounds.right) bar.scrollLeft += Math.ceil(tab.right - bounds.right)
  }, [protocol, protocols])
  const [region, setRegion] = useState(base.region ?? "")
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
    !!(
      base.startup ||
      base.folder ||
      base.comment ||
      base.proxy ||
      base.integration ||
      base.connections?.some((connection) => connection.folder || connection.workgroup) ||
      serial.device ||
      serial.baudRate ||
      serial.dataBits ||
      serial.parity ||
      serial.stopBits ||
      serial.flowControl
    ),
  )
  const identity = auth === "identity" ? identities.find((i) => i.id === identityId) : undefined
  const credentialOriginal = original && enabledProtocols(original).includes(protocol)
    ? hostForProtocol(original, protocol)
    : undefined
  const defaultUser = auth === "auto" ? "" : identity?.username || "root"
  const quickEntry = /@|^ssh\s|:\d+$/i.test(address.trim()) ? quick(address, Number(port)) : null
  const serialMode = protocol === "serial"
  useEffect(() => {
    if (!serialMode || !desktop) return
    let active = true
    void call<string[]>("serial_devices")
      .then((devices) => {
        if (active) setSerialDevices(devices)
      })
      .catch(() => {
        if (active) setSerialDevices([])
      })
    return () => {
      active = false
    }
  }, [serialMode])
  const networkAddress = quickEntry?.address ?? address.trim().replace(/^\[([^\]]+)\]$/, "$1")
  const target = serialMode ? serialDevice.trim() : networkAddress
  const hasNetwork = protocols.some((value) => value !== "serial")
  const hostAddress = hasNetwork ? networkAddress : serialDevice.trim()
  const validSmbFolderValue = protocol !== "smb" || validSmbFolder(folder)
  const loginName = (address.includes("@") && quickEntry?.username) || username.trim() || defaultUser
  const valid =
    (serialMode
      ? !!target && !/[\u0000-\u001f\u007f]/.test(target)
      : validEndpoint(target)) &&
    (serialMode || validPort(Number(port))) &&
    (serialMode || auth !== "key" || keyValid) &&
    validSmbFolderValue
  const disabled = action.busy || !valid

  function chooseProtocol(next: Protocol) {
    if (protocols.includes(next) && next !== protocol) setProtocol(next)
  }

  function toggleProtocol(next: Protocol) {
    if (protocols.includes(next)) {
      if (protocols.length === 1) return
      const remaining = protocols.filter((value) => value !== next)
      setProtocols(remaining)
      if (protocol === next) setProtocol(remaining[0])
      if (defaultProtocol === next) setDefaultProtocol(remaining[0])
      return
    }
    setProtocols((current) => [...current, next])
    setProtocol(next)
  }

  useEffect(() => {
    const value = hasNetwork ? networkAddress : ""
    if (!value) {
      setRegion("")
      return
    }
    const cacheKey = `tamiox-region:${value.toLowerCase()}`
    const cached = (() => {
      try {
        const item = JSON.parse(localStorage.getItem(cacheKey) || "null") as
          | { value?: string; expires?: number }
          | null
        return item?.expires && item.expires > Date.now() && item.value ? item.value : ""
      } catch {
        return ""
      }
    })()
    setRegion(cached || (value.toLowerCase() === base.address.toLowerCase() ? base.region ?? "" : ""))
    let live = true
    const timer = window.setTimeout(() => {
      void call<string>("resolve_region", { address: value })
        .then((next) => {
          if (live && next) {
            setRegion(next)
            try {
              localStorage.setItem(cacheKey, JSON.stringify({ value: next, expires: Date.now() + 30 * 86400000 }))
            } catch {
              // A full or privacy-restricted storage must not block editing.
            }
          }
        })
        .catch(() => {})
    }, 350)
    return () => {
      live = false
      window.clearTimeout(timer)
    }
  }, [hasNetwork, networkAddress])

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
    const secret = serialMode ? undefined : readSecret(data, auth)
    const originalConnection = original ? connectionFor(original, protocol) : undefined
    const originalAuth = originalConnection?.auth ?? (protocol === original?.protocol ? original?.auth : undefined)
    const method = serialMode ? "none" : serverAuth(auth, originalAuth, !!secret, !!identity)
    // Monitoring and pinning may update the catalog while this sheet is open.
    const current = original && catalog.hosts.find((h) => h.id === original.id)
    const existingConnections = new Map((base.connections ?? []).map((connection) => [connection.protocol, connection]))
    const defaultProfile = connectionFor(base, defaultProtocol)
    const defaultIdentityId = identityIds[defaultProtocol] ?? defaultProfile.identity ?? ""
    const defaultIdentity = identities.find((item) => item.id === defaultIdentityId)
    const defaultOriginalAuth = original
      ? connectionFor(original, defaultProtocol).auth ??
        (defaultProtocol === original.protocol ? original.auth : undefined)
      : undefined
    const defaultRawAuth = auths[defaultProtocol] ?? (defaultProtocol === "serial" ? "none" : "password")
    const defaultMethod =
      defaultProtocol === protocol
        ? method
        : serverAuth(defaultRawAuth, defaultOriginalAuth, false, !!defaultIdentity)
    const defaultUsername = usernames[defaultProtocol] ?? defaultProfile.username ?? ""
    const defaultLoginName =
      defaultMethod === "auto"
        ? ""
        : (defaultProtocol === protocol && address.includes("@") && quickEntry?.username) ||
          defaultUsername.trim() ||
          defaultIdentity?.username ||
          "root"
    const defaultPort =
      defaultProtocol === "serial"
        ? 0
        : defaultProtocol === protocol && quickEntry?.port
          ? quickEntry.port
          : Number(ports[defaultProtocol]) || protocolPorts[defaultProtocol]
    const defaultFolder = folders[defaultProtocol] ?? ""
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
    const connections: ProtocolConnection[] = protocols.map((value) => {
      const prior = existingConnections.get(value)
      let profileAuth = serverAuth(auths[value] ?? "password", prior?.auth, false, !!identityIds[value])
      if (value === defaultProtocol) profileAuth = defaultMethod
      if (value === protocol) profileAuth = method
      if (value === "serial") profileAuth = "none"
      return {
        ...(prior ?? {}),
        protocol: value,
        port: Number(ports[value]) || (value === "serial" ? 0 : protocolPorts[value]),
        folder: value === protocol ? folder : folders[value] ?? prior?.folder ?? "",
        username: value === "serial" ? "" : value === protocol ? loginName : (usernames[value] ?? "").trim(),
        auth: profileAuth,
        identity: profileAuth === "identity" ? identityIds[value] ?? "" : "",
        ...(value === "serial"
          ? {
              device: serialDevice.trim(),
              baudRate: Number(serialBaudRate) || 115200,
              dataBits: Number(serialDataBits) as 5 | 6 | 7 | 8,
              parity: serialParity as ProtocolConnection["parity"],
              stopBits: serialStopBits as ProtocolConnection["stopBits"],
              flowControl: serialFlowControl as ProtocolConnection["flowControl"],
            }
          : {}),
        ...(value === "smb" ? { workgroup: smbWorkgroup.trim() } : {}),
        ...(value === "webdav" ? { webdavScheme } : {}),
      }
    })
    const sshSettings = savedSshSettings(protocol === "ssh" || !!sshDraft, current ?? base, {
      ...sshFields,
      proxy: sshFields.proxy.trim(),
    })
    if (hasNetwork && !validEndpoint(networkAddress)) {
      setProblem({ login: false, message: t("Enter an IP address or hostname.") })
      return
    }
    const host: Host = {
      ...(current ?? base),
      name: readText(data, "name") || hostAddress,
      group: readText(data, "group"),
      address: hostAddress,
      tags: serverTags(readText(data, "tags")),
      username: defaultProtocol === "serial" ? "" : defaultLoginName,
      port: defaultPort,
      protocol: defaultProtocol,
      protocols: enabledProtocols({ protocol: defaultProtocol, protocols }),
      connections,
      auth: defaultProtocol === "serial" ? "none" : defaultMethod,
      identity: defaultMethod === "identity" ? defaultIdentityId : "",
      preset,
      ftpSecurity,
      region,
      folder: defaultProtocol === "ssh" || fileProtocols.has(defaultProtocol) ? defaultFolder : "",
      comment: multiline(data, "comment", base.comment),
      startup: sshSettings.startup,
      proxy: sshSettings.proxy,
      integration: sshSettings.integration,
      agentSocket: protocol === "ssh" ? readText(data, "agentSocket") : base.agentSocket,
      agentKey: protocol === "ssh" ? readText(data, "agentKey") : base.agentKey,
    }
    if (/PRIVATE KEY-----/i.test(host.agentKey ?? "")) throw t("Use only a public key in this field.")
    if (
      original &&
      ["key", "password"].includes(originalAuth ?? "") &&
      originalAuth !== method &&
      !(await action.ask({
        title: t("Replace the saved credential?"),
        body: t("The previous credential will be removed from this server when you save."),
        action: t("Replace"),
        destructive: true,
      }))
    )
      return
    const permissionRoute = (item: Host) =>
      item.protocol !== "ssh" && enabledProtocols(item).includes("ssh") ? hostForProtocol(item, "ssh") : item
    const trustProxy = await authorize(action, permissionRoute(host), original && permissionRoute(original), !!secret)
    if (trustProxy === null) return
    // verify_host authenticates the primary SSH route. An attached profile
    // must save its own credential first, then open that specific route.
    if (intent !== "connect" || defaultProtocol !== "ssh" || protocol !== "ssh") {
      const saved = await edit("host", host, secret, trustProxy, protocol)
      const item = saved.hosts.find((item) => item.id === host.id)
      done(saved, intent === "connect" && item ? hostForProtocol(item, protocol) : undefined)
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
        serverDraft={JSON.stringify([
          address, defaultProtocol, protocols, ports, usernames, auths, identityIds, folders, sshFields,
          serialDevice, serialBaudRate, serialDataBits, serialParity, serialStopBits, serialFlowControl,
          ftpSecurity, smbWorkgroup, webdavScheme,
        ])}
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
              title={
                (protocol === "ssh" && defaultProtocol === "ssh"
                  ? t("Check the connection, save, and open a terminal")
                  : t("Save and connect using the selected protocol")) + " (↩)"
              }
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
          value={serialMode ? serialDevice : address}
          onBlur={() => {
            if (!serialMode && quickEntry) parseAddress(address)
          }}
          onPaste={(e) => {
            const text = e.clipboardData.getData("text")
            if (!serialMode && /@|^ssh\s|:\d+$/i.test(text.trim()) && parseAddress(text)) e.preventDefault()
          }}
          onChange={(e) => {
            const text = e.target.value
            if (!serialMode && text.length - address.length > 1 && /@|^ssh\s/i.test(text) && parseAddress(text)) return
            if (serialMode) setSerialDevice(text)
            else setAddress(text)
          }}
          onKeyDown={(e) => {
            if (e.key !== "Enter" || e.nativeEvent.isComposing) return
            e.preventDefault()
            if (!serialMode && /@|^ssh\s/i.test(address) && parseAddress(address)) return
            const button = e.currentTarget.form?.querySelector<HTMLButtonElement>('button[value="connect"]')
            if (!disabled && button) e.currentTarget.form?.requestSubmit(button)
          }}
        />
        {target && !serialMode && !validEndpoint(target) && (
          <small className="danger">{t("Enter an IP address or hostname.")}</small>
        )}
        {problem && !problem.login && <ServerError message={problem.message} />}
        <fieldset className="serverFields">
          <legend>{t("General")}</legend>
          <label>
            {t("Default protocol")}
            <ProtocolPicker
              value={defaultProtocol}
              values={protocols}
              onChange={(next) => {
                setDefaultProtocol(next)
                chooseProtocol(next)
              }}
            />
          </label>
          <fieldset className="protocolCapabilities">
            <legend>{t("Enabled connections")}</legend>
            <div className="protocolGroups">
              {([
                ["Terminal", categoryProtocols.terminal],
                ["Files", categoryProtocols.files],
                ["Desktop", categoryProtocols.desktop],
              ] as const).map(([category, values]) => (
                <div className="protocolGroup" key={category}>
                  <strong>{t(category)}</strong>
                  <div className="protocolChoices">
                    {values
                      .filter((value) => category !== "Files" || value !== "ssh")
                      .map((value) => (
                        <div
                          key={value}
                          className={`${protocols.includes(value) ? "chosen" : ""} ${protocol === value ? "active" : ""}`}
                        >
                          <input
                            type="checkbox"
                            checked={protocols.includes(value)}
                            onChange={() => toggleProtocol(value)}
                            aria-label={t(protocolLabel(value, category.toLowerCase() as "terminal" | "files" | "desktop"))}
                          />
                          <button
                            type="button"
                            className="protocolChoiceLabel"
                            aria-current={protocol === value ? "true" : undefined}
                            onClick={() => chooseProtocol(value)}
                          >
                            {t(protocolLabel(value, category.toLowerCase() as "terminal" | "files" | "desktop"))}
                          </button>
                        </div>
                      ))}
                    {category === "Files" && protocols.includes("ssh") && (
                      <div className="protocolIncluded" title={t("SSH + SFTP")}>SFTP · {t("Included with SSH")}</div>
                    )}
                  </div>
                </div>
              ))}
            </div>
            <div ref={protocolTabs} className="protocolTabs" role="tablist" aria-label={t("Protocol settings")}>
              {protocols.map((value) => (
                <button
                  key={value}
                  type="button"
                  role="tab"
                  aria-selected={protocol === value}
                  className={protocol === value ? "active" : ""}
                  onPointerDown={() => chooseProtocol(value)}
                  onClick={(event) => {
                    if (event.detail === 0) chooseProtocol(value)
                  }}
                >
                  {t(protocolLabel(value, value === "ssh" ? "terminal" : fileProtocols.has(value) ? "files" : "desktop"))}
                </button>
              ))}
            </div>
            <small>
              {t("Choose a protocol below to edit its connection settings. SSH and SFTP share one profile.")}
              {protocols.length > 1 && " " + t("Save passwords and keys before switching protocols.")}
            </small>
          </fieldset>
          <label>
            {t("Device tag")}
            <select
              name="preset"
              value={preset}
              onChange={(e) => setPreset(e.target.value as DevicePreset)}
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
        <fieldset className="serverFields protocolSettingsPanel">
          <legend>{t("Protocol settings")} · {t(protocolNames[protocol])}</legend>
          {!serialMode && (
            <>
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
            </>
          )}
          {serialMode && (
            <>
              <label>
                {t("Serial device")}
                <select
                  name="serialDevice"
                  value={serialDevice}
                  onChange={(e) => setSerialDevice(e.target.value)}
                >
                  <option value="">{t("Choose a serial device")}</option>
                  {serialDevice && !serialDevices.includes(serialDevice) && <option value={serialDevice}>{serialDevice}</option>}
                  {serialDevices.map((device) => <option key={device} value={device}>{device}</option>)}
                </select>
              </label>
              <label>
                {t("Baud rate")}
                <input type="number" min={1} value={serialBaudRate} onChange={(e) => setSerialBaudRate(e.target.value)} />
              </label>
              <label>
                {t("Data bits")}
                <select value={serialDataBits} onChange={(e) => setSerialDataBits(e.target.value)}>
                  {[5, 6, 7, 8].map((value) => <option key={value}>{value}</option>)}
                </select>
              </label>
              <label>
                {t("Parity")}
                  <select value={serialParity} onChange={(e) => setSerialParity(e.target.value as "none" | "odd" | "even") }>
                  <option value="none">{t("None")}</option>
                  <option value="odd">{t("Odd")}</option>
                  <option value="even">{t("Even")}</option>
                </select>
              </label>
              <label>
                {t("Stop bits")}
                <select value={serialStopBits} onChange={(e) => setSerialStopBits(e.target.value)}>
                  <option value="1">1</option>
                  <option value="2">2</option>
                </select>
              </label>
              <label>
                {t("Flow control")}
                <select value={serialFlowControl} onChange={(e) => setSerialFlowControl(e.target.value as "none" | "software" | "hardware") }>
                  <option value="none">{t("None")}</option>
                  <option value="software">{t("Software")}</option>
                  <option value="hardware">{t("Hardware")}</option>
                </select>
              </label>
            </>
          )}
          {protocol === "smb" && (
            <>
              <label>
                {t("SMB share name or folder")}
                <input
                  name="folder"
                  required
                  aria-invalid={!validSmbFolderValue}
                  placeholder="documents or documents/projects"
                  value={folder}
                  onChange={(e) => updateFolder(e.target.value)}
                  spellCheck={false}
                  autoCapitalize="none"
                />
              </label>
              <small className={validSmbFolderValue ? undefined : "danger"}>
                {validSmbFolderValue
                  ? t("Enter the SMB share name, optionally followed by a folder.")
                  : t("Enter an SMB share name before connecting.")}
              </small>
            </>
          )}
          {protocol === "ssh" && (
            <label>
              {t("SFTP start folder")}
              <input
                name="folder"
                placeholder={t("Home folder")}
                value={folder}
                onChange={(e) => updateFolder(e.target.value)}
              />
            </label>
          )}
          {fileProtocols.has(protocol) && protocol !== "ssh" && protocol !== "smb" && (
            <label>
              {t("File start folder")}
              <input
                name="folder"
                placeholder="/"
                value={folder}
                onChange={(e) => updateFolder(e.target.value)}
                spellCheck={false}
                autoCapitalize="none"
              />
            </label>
          )}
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
          {protocol === "smb" && (
            <label>
              {t("SMB workgroup")}
              <input
                value={smbWorkgroup}
                onChange={(e) => setSmbWorkgroup(e.target.value)}
                placeholder="WORKGROUP"
                spellCheck={false}
                autoCapitalize="characters"
              />
            </label>
          )}
          {protocol === "webdav" && (
            <label>
              {t("WebDAV transport")}
              <select value={webdavScheme} onChange={(e) => setWebdavScheme(e.target.value as "http" | "https")}>
                <option value="http">HTTP</option>
                <option value="https">HTTPS</option>
              </select>
            </label>
          )}
        </fieldset>
        {!serialMode && (
          <ServerCredentials
            key={protocol}
            auth={auth}
            setAuth={setAuth}
            identity={identity}
            catalog={identityCatalog ?? catalog}
            setIdentityId={setIdentityId}
            createIdentity={() => setNewIdentity(true)}
            original={credentialOriginal}
            action={action}
            username={loginName}
            address={target}
            protocol={protocol}
            onKeyValidity={setKeyValid}
            error={problem?.login && <ServerError message={problem.message} />}
          />
        )}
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
                  {t("Startup snippet")}
                  <select
                    name="startup"
                    value={sshFields.startup}
                    onChange={(e) => setSshDraft({ ...sshFields, startup: e.target.value })}
                  >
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
                    value={sshFields.proxy}
                    onChange={(e) => setSshDraft({ ...sshFields, proxy: e.target.value })}
                  />
                </label>
                <small>
                  {t(
                    "This command runs locally. Use %h for the address and %p for the port. Leave blank to connect directly.",
                  )}
                </small>
                <label>
                  {t("Shell integration")}
                  <input
                    type="checkbox"
                    role="switch"
                    name="integration"
                    checked={sshFields.integration}
                    onChange={(e) => setSshDraft({ ...sshFields, integration: e.target.checked })}
                  />
                </label>
                <small>
                  {t(
                    "Files follows the terminal folder. New terminals ask bash, zsh or fish to report the folder at each prompt.",
                  )}
                </small>
              </>
            ) : fileProtocols.has(protocol) ? (
              <small>{t("File protocols are limited to the Files workspace.")}</small>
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
