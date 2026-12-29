import { useEffect, useRef, useState, type ReactNode, type FormEvent } from "react"
import { ChevronRight, X } from "lucide-react"
import { t, edit } from "./api"
import {
  newHost,
  parseConfig,
  quick,
  type Auth,
  type Catalog,
  type Item,
  type Kind,
  type Host,
} from "./model"

export function Modal({
  title,
  children,
  close,
  wide = false,
}: {
  title: string
  children: ReactNode
  close: () => void
  wide?: boolean
}) {
  const ref = useRef<HTMLDialogElement>(null)
  useEffect(() => {
    const el = ref.current!
    el.showModal()
    el.querySelector<HTMLInputElement>("input:not([type=hidden]),textarea")?.focus()
    return () => el.close()
  }, [])
  return (
    <dialog
      ref={ref}
      className={wide ? "sheet" : "prompt"}
      aria-label={title}
      onCancel={(e) => {
        e.preventDefault()
        close()
      }}
    >
      <div className="sheetTitle">
        <strong>{title}</strong>
        <button aria-label={t("Close")} className="icon" onClick={close}>
          <X />
        </button>
      </div>
      {children}
    </dialog>
  )
}
export const kinds = { host: "Server", identity: "Identity", snippet: "Snippet", forward: "Port Forward" }
export type Draft = { kind: Kind; item?: Item; initial?: Partial<Host> }
type EditorProps = {
  draft: Draft
  catalog: Catalog
  close: () => void
  done: (catalog: Catalog, open?: Host) => void
}
export function Editor({ draft: { kind, item, initial }, catalog, close, done }: EditorProps) {
  const server = kind === "host",
    identity = kind === "identity",
    forward = kind === "forward"
  const h = { ...newHost(), ...initial, ...(item as Host) }
  const [auth, setAuth] = useState<Auth>(item && "auth" in item ? item.auth : identity ? "key" : "password")
  const [error, setError] = useState(""),
    [busy, setBusy] = useState(false)
  const [address, setAddress] = useState(h.address)
  const form = useRef<HTMLFormElement>(null)
  const field = (
    label: string,
    key: string,
    value: string | number = "",
    required = false,
    placeholder = "",
    port = false,
  ) => (
    <label>
      {t(label)}
      <input
        name={key}
        required={required}
        placeholder={placeholder}
        defaultValue={value}
        type={port ? "number" : "text"}
        min={port ? 1 : undefined}
        max={port ? 65535 : undefined}
      />
    </label>
  )
  const options = identity ? ["key", "password"] : ["password", "key", "identity", "agent", "none"]
  const title = t((item ? "Edit " : "New ") + kinds[kind])
  const retain = item && "auth" in item && item.auth === auth
  async function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault()
    if (busy) return
    const data = new FormData(e.currentTarget),
      get = (k: string) => String(data.get(k) ?? "").trim()
    const id = item?.id ?? crypto.randomUUID(),
      name = get("name") || address.trim(),
      group = get("group")
    const record: Item = server
      ? {
          id,
          name,
          group,
          address: address.trim().replace(/^\[|\]$/g, ""),
          tags: get("tags"),
          username: get("username"),
          port: +get("port"),
          auth,
          identity: get("identity"),
          folder: get("folder"),
          comment: get("comment"),
          startup: get("startup"),
        }
      : identity
        ? { id, name, group, auth }
        : forward
          ? {
              id,
              name,
              host: get("host"),
              remote: get("direction") === "remote",
              listen: +get("listen"),
              destination: get("destination"),
              port: +get("port"),
            }
          : { id, name, group, code: get("code") }
    const connect = (e.nativeEvent as SubmitEvent).submitter?.getAttribute("value") === "connect"
    const value = String(data.get("value") ?? "")
    setBusy(true)
    try {
      const result = await edit(
        kind,
        record,
        value
          ? {
              value: auth === "key" ? value.trim() + "\n" : value,
              passphrase: String(data.get("passphrase") ?? ""),
            }
          : undefined,
      )
      done(result, connect ? result.hosts.find((v) => v.id === id) : undefined)
    } catch (e) {
      setError(String(e))
      setBusy(false)
    }
  }
  return (
    <Modal title={title} wide close={close}>
      <form
        onSubmit={submit}
        ref={form}
        autoComplete="off"
        onKeyDown={(e) => {
          if ((e.metaKey || e.ctrlKey) && e.key === "s") {
            e.preventDefault()
            form.current?.requestSubmit()
          }
        }}
      >
        <div className="sheetBody">
          {server && (
            <input
              aria-label={t("Address")}
              required
              className="address"
              placeholder={t("IP or hostname")}
              value={address}
              onChange={(e) => {
                const text = e.target.value
                const parsed = /@|^ssh\s/i.test(text) ? quick(text) : null
                if (
                  parsed &&
                  parsed.address &&
                  parsed.username &&
                  parsed.port &&
                  text.length - address.length > 1
                ) {
                  setAddress(parsed.address)
                  const f = form.current!.elements
                  ;(f.namedItem("username") as HTMLInputElement).value = parsed.username
                  ;(f.namedItem("port") as HTMLInputElement).value = String(parsed.port)
                } else setAddress(text)
              }}
            />
          )}
          <fieldset>
            <legend>{t("General")}</legend>
            {field(
              server ? "Label" : "Name",
              "name",
              item?.name ?? "",
              !server,
              server ? address || "prod-web-01" : "",
            )}
            {!forward && (
              <label>
                {t("Group")}
                <input name="group" list="groups" placeholder={t("None")} defaultValue={h.group} />
                <datalist id="groups">
                  {[...new Set(catalog.hosts.map((s) => s.group).filter(Boolean))].map((g) => (
                    <option key={g}>{g}</option>
                  ))}
                </datalist>
              </label>
            )}
            {server && field("Tags", "tags", h.tags, false, "prod, tokyo")}
            {kind === "snippet" && (
              <label>
                {t("Command")}
                <textarea
                  rows={7}
                  required
                  name="code"
                  spellCheck={false}
                  defaultValue={item && "code" in item ? item.code : ""}
                />
              </label>
            )}
            {forward && (
              <>
                <label>
                  {t("Server")}
                  <select name="host" required defaultValue={item && "host" in item ? item.host : ""}>
                    <option value="">{t("Select a server")}</option>
                    {catalog.hosts.map((host) => (
                      <option value={host.id} key={host.id}>
                        {host.name}
                      </option>
                    ))}
                  </select>
                </label>
                <label>
                  {t("Direction")}
                  <select
                    name="direction"
                    defaultValue={item && "remote" in item && item.remote ? "remote" : "local"}
                  >
                    <option value="local">{t("Local")}</option>
                    <option value="remote">{t("Remote")}</option>
                  </select>
                </label>
                {field(
                  "Listen port",
                  "listen",
                  item && "listen" in item ? item.listen : 8080,
                  true,
                  "",
                  true,
                )}
                {field(
                  "Destination",
                  "destination",
                  item && "destination" in item ? item.destination : "127.0.0.1",
                  true,
                )}
                {field("Target port", "port", item && "port" in item ? item.port : 80, true, "", true)}
                <small>{t("Listens on the loopback address only.")}</small>
              </>
            )}
          </fieldset>
          {server && (
            <fieldset>
              <legend>SSH</legend>
              {field("Username", "username", h.username, true)}
              {field("Port", "port", h.port, true, "", true)}
            </fieldset>
          )}
          {(server || identity) && (
            <fieldset>
              <legend>{t("Credentials")}</legend>
              <div className="field">
                <span>{t("Sign in with")}</span>
                <div className="segments">
                  {options.map((mode) => (
                    <button
                      type="button"
                      className={mode === auth ? "active" : ""}
                      key={mode}
                      onClick={() => setAuth(mode as Auth)}
                    >
                      {t(
                        (
                          {
                            key: "SSH key",
                            agent: "Agent",
                            password: "Password",
                            identity: "Identity",
                            none: "None",
                          } as Record<string, string>
                        )[mode],
                      )}
                    </button>
                  ))}
                </div>
              </div>
              {auth === "password" && (
                <label>
                  {t("Password")}
                  <input
                    type="password"
                    name="value"
                    autoComplete="new-password"
                    required={!retain}
                    placeholder={retain ? t("Leave blank to keep") : t("Required")}
                  />
                </label>
              )}
              {auth === "key" && (
                <>
                  <label>
                    {t("Private key")}
                    <textarea
                      name="value"
                      rows={3}
                      autoCapitalize="none"
                      spellCheck={false}
                      required={!retain}
                      placeholder={
                        retain
                          ? t("Leave blank to keep")
                          : t("Paste a private key or enter its file path. TamioX saves an encrypted copy.")
                      }
                    />
                  </label>
                  <label>
                    {t("Passphrase")}
                    <input
                      type="password"
                      autoComplete="new-password"
                      name="passphrase"
                      placeholder={t("Optional")}
                    />
                  </label>
                </>
              )}
              {auth === "identity" && (
                <label>
                  {t("Identity")}
                  <select name="identity" defaultValue={h.identity} required>
                    <option value="">{t("Choose an identity")}</option>
                    {catalog.identities.map((i) => (
                      <option key={i.id} value={i.id}>
                        {i.name}
                      </option>
                    ))}
                  </select>
                </label>
              )}
              {auth === "agent" && <small>{t("Use the system SSH agent.")}</small>}
            </fieldset>
          )}
          {server && (
            <details>
              <summary>
                <ChevronRight />
                {t("Advanced")}
              </summary>
              <fieldset>
                {field("SFTP start folder", "folder", h.folder, false, t("Home folder"))}
                <label>
                  {t("Startup snippet")}
                  <select name="startup" defaultValue={h.startup}>
                    <option value="">{t("None")}</option>
                    {catalog.snippets.map((s) => (
                      <option key={s.id} value={s.id}>
                        {s.name}
                      </option>
                    ))}
                  </select>
                </label>
                {field("Comment", "comment", h.comment)}
              </fieldset>
            </details>
          )}
        </div>
        {error && <p className="error">{error}</p>}
        <footer>
          <button type="button" onClick={close}>
            {t("Cancel")}
          </button>
          <span className="grow" />
          <button disabled={busy} className={server ? "border" : "primary"}>
            {t("Save")}
          </button>
          {server && (
            <button disabled={busy} value="connect" className="primary">
              {t("Connect")}
            </button>
          )}
        </footer>
      </form>
    </Modal>
  )
}
export function Import({ catalog, close, done }: Omit<EditorProps, "draft">) {
  const [text, setText] = useState(""),
    [error, setError] = useState("")
  const hosts = parseConfig(text, catalog.hosts)
  return (
    <Modal wide title={t("Import from SSH Config")} close={close}>
      <div className="sheetBody">
        <p>
          {t(
            "Paste simple Host blocks. Only explicit addresses, usernames and ports are imported. Review each server before connecting with your SSH agent.",
          )}
        </p>
        <textarea
          rows={9}
          value={text}
          onChange={(e) => setText(e.target.value)}
          placeholder={"Host example\n  HostName example.org\n  User root\n  Port 22"}
        />
        {hosts.map((h) => (
          <div key={h.id}>
            {h.name} · {h.username}@{h.address} · {h.port}
          </div>
        ))}
        {error && <p className="error">{error}</p>}
      </div>
      <footer>
        <button onClick={close}>{t("Cancel")}</button>
        <span className="grow" />
        <button
          className="primary"
          disabled={!hosts.length}
          onClick={() =>
            edit("import", hosts)
              .then((v) => done(v))
              .catch((e) => setError(String(e)))
          }
        >
          {t("Import")} ({hosts.length})
        </button>
      </footer>
    </Modal>
  )
}
