import { useState } from "react"
import { AlertTriangle, ChevronRight, FileSearch, FolderOpen, Search } from "lucide-react"
import { choosePath, t } from "./api"
import type { Catalog, Host } from "./model"

export type SSHSource = { path: string | null; text: string; system: boolean }
export const defaultSSHPath = "~/.ssh/config"
export type Candidate = {
  alias: string
  location: string
  address: string
  port: number
  username: string
  proxy: string
  identityFiles: string[]
  selectableKeys: number[]
  publicKeyPaths: string[]
  jumpCredentials: boolean
  suggestedIdentity: string | null
  agentSocket: string | null
  existing: Host | null
  warning: string | null
  error: string | null
}
export type Scan = {
  token: string
  includes: string[]
  warnings: string[]
  ignored: string[]
  hosts: Candidate[]
  nativeFiles: string[]
  native: boolean
}
export type Choice = {
  selected: boolean
  replaceExisting: boolean
  credential: string
  keyFile: string
  importKey: boolean
  agentKey: string
  useAllAgentKeys: boolean
  approveJumpCredentials: boolean
  matchedIdentities: string[]
}

const destination = (item: Pick<Host, "username" | "address" | "port">) => {
  const host = item.address.includes(":") ? `[${item.address}]` : item.address
  return `${item.username}@${host}:${item.port}`
}

export function initialChoice(item: Candidate): Choice {
  const same =
    item.existing &&
    destination(item.existing) === destination(item) &&
    (item.existing.proxy || "") === item.proxy
  return {
    selected: !item.error && !item.existing && !item.proxy,
    replaceExisting: false,
    credential: same ? "keep" : "pending",
    keyFile: "",
    importKey: false,
    agentKey: "",
    useAllAgentKeys: false,
    approveJumpCredentials: false,
    matchedIdentities: [],
  }
}

export function ready(item: Candidate, choice: Choice) {
  if (!choice.selected) return true
  if (item.error || (item.existing && !choice.replaceExisting)) return false
  if (item.jumpCredentials && !choice.approveJumpCredentials) return false
  if (choice.credential === "key") return !!choice.keyFile && choice.importKey
  if (choice.credential.startsWith("hint:")) {
    return item.selectableKeys.includes(Number(choice.credential.slice(5))) && choice.importKey
  }
  if (["system", "agent"].includes(choice.credential))
    return !!choice.agentKey.trim() || choice.useAllAgentKeys
  return true
}

export function selections(scan: Scan, choices: Choice[], form: HTMLFormElement, reviewed: boolean) {
  return scan.hosts.flatMap(({ alias }, index) => {
    const { selected, credential, matchedIdentities: _matches, ...rest } = choices[index]
    if (!selected) return []
    const field = form.elements.namedItem(`sshSecret-${index}`) as HTMLInputElement | null
    const secret = field?.value ?? ""
    if (field) field.value = ""
    const identity = credential.startsWith("identity:")
    const hint = credential.startsWith("hint:")
    return [
      {
        alias,
        ...rest,
        reviewed,
        secret,
        agentKey: rest.agentKey.trim(),
        credential: identity ? "identity" : hint ? "key" : credential,
        hintIndex: hint ? Number(credential.slice(5)) : null,
        identityId: identity ? credential.slice(9) : "",
      },
    ]
  })
}

export function PickFile({
  title,
  choose,
  error,
  disabled = false,
}: {
  title: string
  choose: (path: string) => void
  error: (message: string) => void
  disabled?: boolean
}) {
  const [picking, setPicking] = useState(false)
  return (
    <button
      type="button"
      className="border"
      disabled={picking || disabled}
      onClick={async () => {
        setPicking(true)
        try {
          const path = await choosePath("file", { title })
          if (path) choose(path)
        } catch (reason) {
          error(t(String(reason)))
        } finally {
          setPicking(false)
        }
      }}
    >
      <FolderOpen />
      {title}
    </button>
  )
}

type SourceProps = {
  input: SSHSource
  setInput: (input: SSHSource) => void
  useDefault: () => void
  busy: boolean
  error: (message: string) => void
}
export function SSHInput({ input, setInput, useDefault, busy, error }: SourceProps) {
  return (
    <>
      {input.path !== null && (
        <label className="sshSourcePath">
          {t("SSH configuration path")}
          <input
            required
            value={input.path}
            disabled={busy}
            autoCapitalize="none"
            spellCheck={false}
            placeholder={defaultSSHPath}
            onChange={(e) => setInput({ ...input, path: e.target.value })}
          />
        </label>
      )}
      <div className="inline sshSourceActions">
        <button type="button" className="border" disabled={busy} onClick={useDefault}>
          {t("Use ~/.ssh/config")}
        </button>
        <PickFile
          title={t("Choose SSH configuration")}
          choose={(path) => setInput({ ...input, path })}
          error={error}
          disabled={busy}
        />
        {input.path !== null ? (
          <button
            type="button"
            disabled={busy}
            onClick={() => setInput({ ...input, path: null, system: false })}
          >
            {t("Paste instead")}
          </button>
        ) : (
          <button type="button" disabled={busy} onClick={() => setInput({ ...input, path: "" })}>
            {t("Enter a file path")}
          </button>
        )}
      </div>
      {input.path !== null ? (
        <>
          <label className="importCheck">
            <input
              type="checkbox"
              checked={input.system}
              disabled={busy}
              onChange={(e) => setInput({ ...input, system: e.target.checked })}
            />
            {t("Apply system SSH defaults after this file")}
          </label>
          <p>
            {t(
              "Relative Includes start in the selected folder. You can review the matched files before they are opened.",
            )}
          </p>
        </>
      ) : (
        <>
          <p>{t("Paste Host blocks or choose a file to follow Includes.")}</p>
          <textarea
            rows={7}
            required
            autoCapitalize="none"
            spellCheck={false}
            aria-label={t("SSH Config")}
            value={input.text}
            disabled={busy}
            onChange={(e) => setInput({ ...input, text: e.target.value })}
            placeholder={"Host web staging\n  HostName example.org\n  User deploy\n  Port 2222"}
          />
        </>
      )}
      <small>
        {t(
          "Scanning never runs commands, reads identity files or connects to a server. Choose credentials in the next step.",
        )}
      </small>
    </>
  )
}

type ReadPublic = (index: number, hintIndex: number | null, path: string | null) => void

function PublicKeyPicker({
  item,
  index,
  read,
  error,
  reset,
}: {
  item: Candidate
  index: number
  read: ReadPublic
  error: (message: string) => void
  reset: () => void
}) {
  const [hint, setHint] = useState<number | null>(null)
  const [path, setPath] = useState<string | null>(null)
  const selected = hint === null ? path : item.publicKeyPaths[hint]
  return (
    <details className="importOptions">
      <summary>
        <ChevronRight />
        {t("Match a public key file")}
      </summary>
      <small>
        {t("Read a single .pub file to restrict the agent to its fingerprint. No private key is imported.")}
      </small>
      {!!item.publicKeyPaths?.length && (
        <select
          aria-label={t("Adjacent public key")}
          value={hint ?? ""}
          onChange={(event) => {
            setHint(event.target.value === "" ? null : Number(event.target.value))
            setPath(null)
            reset()
          }}
        >
          <option value="">{t("Choose an adjacent .pub file")}</option>
          {item.publicKeyPaths.map((file, i) => (
            <option key={i} value={i}>
              {file}
            </option>
          ))}
        </select>
      )}
      <div>
        <PickFile
          title={t("Choose public key file")}
          choose={(file) => {
            setHint(null)
            setPath(file)
            reset()
          }}
          error={error}
        />
      </div>
      {selected && (
        <>
          <code className="importPath">{selected}</code>
          <div>
            <button type="button" className="border" onClick={() => read(index, hint, path)}>
              {t("Read this public key and use its fingerprint")}
            </button>
          </div>
        </>
      )}
    </details>
  )
}

function LoginPicker({
  item,
  choice,
  catalog,
  index,
  readPublic,
  change,
  error,
}: {
  item: Candidate
  choice: Choice
  catalog: Catalog
  index: number
  readPublic: ReadPublic
  change: (diff: Partial<Choice>) => void
  error: (message: string) => void
}) {
  const { credential, keyFile, agentKey } = choice
  const hint = credential.startsWith("hint:")
  const key = credential === "key" || hint
  const selectedPath = hint ? item.identityFiles[Number(credential.slice(5))] : keyFile
  return (
    <>
      {item.existing && (
        <div className="sshExisting">
          <label className="importCheck">
            <input
              type="checkbox"
              checked={choice.replaceExisting}
              onChange={(e) => change({ replaceExisting: e.target.checked })}
            />
            <span>
              {t("Replace saved server")} · <strong>{item.existing.name}</strong>
            </span>
          </label>
          <code>{destination(item.existing)}</code>
          {!!item.existing.proxy && <code>{item.existing.proxy}</code>}
          <small>
            {t(
              "Changing the destination or route disables its startup snippet. A different login replaces the server’s private credential.",
            )}
          </small>
        </div>
      )}
      <label className="sshField">
        <span>{t("Sign in with")}</span>
        <select
          aria-label={`${item.alias} · ${t("Sign in with")}`}
          value={credential}
          onChange={(e) =>
            change({
              credential: e.target.value,
              keyFile: "",
              importKey: false,
              agentKey: "",
              useAllAgentKeys: false,
            })
          }
        >
          {item.existing && <option value="keep">{t("Keep saved login")}</option>}
          <option value="pending">{t("Set up login later")}</option>
          <option value="password">{t("Password")}</option>
          <option value="key">{t("Import a private key")}</option>
          {item.agentSocket && <option value="agent">{t("Agent from configuration")}</option>}
          <option value="system">{t("System SSH agent")}</option>
          <option value="none">{t("No credentials")}</option>
          {!!item.selectableKeys?.length && (
            <optgroup label={t("Import a private key")}>
              {item.selectableKeys.map((i) => (
                <option key={i} value={`hint:${i}`}>
                  {item.identityFiles[i]}
                </option>
              ))}
            </optgroup>
          )}
          {!!catalog.identities.length && (
            <optgroup label={t("Identities")}>
              {catalog.identities.map((identity) => (
                <option key={identity.id} value={`identity:${identity.id}`}>
                  {[identity.group, identity.name].filter(Boolean).join(" / ")}
                  {choice.matchedIdentities.includes(identity.id)
                    ? ` · ${t("Public key match")}`
                    : item.suggestedIdentity === identity.id && ` · ${t("Matches the saved key path")}`}
                </option>
              ))}
            </optgroup>
          )}
        </select>
      </label>
      {key && (
        <>
          {!hint && (
            <div>
              <PickFile
                title={t("Choose private key")}
                choose={(path) => change({ keyFile: path, importKey: false })}
                error={error}
              />
            </div>
          )}
          {selectedPath && (
            <>
              <code className="importPath">{selectedPath}</code>
              <label className="importCheck">
                <input
                  type="checkbox"
                  checked={choice.importKey}
                  onChange={(e) => change({ importKey: e.target.checked })}
                />
                {t(
                  "Read this key for preview and reuse a matching identity or save it in the encrypted vault",
                )}
              </label>
            </>
          )}
        </>
      )}
      {(key || credential === "password") && (
        <label className="sshField">
          {t(key ? "Key passphrase" : "Password")}
          <input
            key={`${credential}-${selectedPath}`}
            name={`sshSecret-${index}`}
            type="password"
            required={credential === "password"}
            autoComplete="off"
          />
        </label>
      )}
      {(credential === "agent" || credential === "system") && (
        <>
          {credential === "agent" && <code>{item.agentSocket}</code>}
          <PublicKeyPicker
            key={credential}
            item={item}
            index={index}
            read={readPublic}
            error={error}
            reset={() => change({ agentKey: "", matchedIdentities: [], useAllAgentKeys: false })}
          />
          <label className="sshField">
            {t("Agent key")}
            <input
              value={agentKey}
              spellCheck={false}
              autoCapitalize="none"
              placeholder={t("Public key or SHA256 fingerprint")}
              onChange={(e) =>
                change({ agentKey: e.target.value, matchedIdentities: [], useAllAgentKeys: false })
              }
            />
          </label>
          {!!choice.matchedIdentities.length && (
            <small>
              {t("Matching saved identities")} ·{" "}
              {catalog.identities
                .filter((id) => choice.matchedIdentities.includes(id.id))
                .map((id) => id.name)
                .join(", ")}
            </small>
          )}
          {!agentKey.trim() && (
            <label className="importCheck">
              <input
                type="checkbox"
                checked={choice.useAllAgentKeys}
                onChange={(e) => change({ useAllAgentKeys: e.target.checked })}
              />
              {t("Allow this server to try any key in the selected agent")}
            </label>
          )}
        </>
      )}
    </>
  )
}

type ReviewProps = {
  scan: Scan
  catalog: Catalog
  busy: boolean
  choices: Choice[]
  change: (choices: Choice[]) => void
  reviewed: boolean
  setReviewed: (reviewed: boolean) => void
  resolveNative: () => void
  readPublic: ReadPublic
  error: (message: string) => void
}

export function SSHReview({
  scan,
  catalog,
  busy,
  choices,
  change,
  reviewed,
  setReviewed,
  resolveNative,
  readPublic,
  error,
}: ReviewProps) {
  const [filter, setFilter] = useState("")
  const [trusted, setTrusted] = useState(false)
  const selected = choices.filter((c) => c.selected).length
  const shown = scan.hosts
    .map((item, i) => ({ item, i }))
    .filter(({ item }) =>
      [item.alias, item.address, item.username, item.location]
        .join(" ")
        .toLowerCase()
        .includes(filter.trim().toLowerCase()),
    )
  const visible = new Set(shown.map(({ i }) => i))
  const selectable = shown.filter(({ item }) => !item.error)
  const all = selectable.length > 0 && selectable.every(({ i }) => choices[i].selected)
  return (
    <>
      <div className="inline" role="status">
        <FileSearch className="accent" />
        <strong>{t("Review SSH servers")}</strong>
        <span className="grow" />
        <small>
          {selected} / {scan.hosts.length} {t("selected")}
        </small>
      </div>
      <p>
        {t(
          "Review the login and destination for each selected server. SSH host keys are verified on connection.",
        )}
      </p>
      {!!scan.warnings.length && (
        <div>
          {scan.warnings.map((message) => (
            <p key={message}>{t(message)}</p>
          ))}
        </div>
      )}
      {!!scan.ignored.length && (
        <small>
          {t("Ignored SSH settings")} · {scan.ignored.join(", ")}
        </small>
      )}
      {scan.native ? (
        <p>
          {t(
            "System OpenSSH resolved this snapshot. Generated ProxyJump routes use the reviewed settings without reloading the source file.",
          )}
        </p>
      ) : (
        !!scan.nativeFiles?.length && (
          <details className="importOptions">
            <summary>
              <ChevronRight />
              {t("Resolve with system OpenSSH")}
            </summary>
            <p>
              {t(
                "Only use this for trusted local files. OpenSSH may run Match exec commands, read files and access the network as you. This replaces all current login choices.",
              )}
            </p>
            <div className="importList">
              {scan.nativeFiles.map((file) => (
                <code key={file}>{file}</code>
              ))}
            </div>
            <label className="importCheck">
              <input
                type="checkbox"
                disabled={busy}
                checked={trusted}
                onChange={(event) => setTrusted(event.target.checked)}
              />
              {t("I trust all these files and allow OpenSSH to run their resolution commands for each host.")}
            </label>
            <button type="button" className="border" disabled={busy || !trusted} onClick={resolveNative}>
              {t("Trust and resolve")}
            </button>
          </details>
        )
      )}
      <div className="inline sshFind">
        <Search />
        <input
          type="search"
          className="grow"
          disabled={busy}
          value={filter}
          placeholder={t("Find an alias or address")}
          aria-label={t("Find an alias or address")}
          onChange={(e) => {
            setFilter(e.target.value)
            setReviewed(false)
          }}
        />
        <button
          type="button"
          className="border"
          disabled={busy || !selectable.length}
          onClick={() => {
            const updated = [...choices]
            for (const { item, i } of shown) if (!item.error) updated[i] = { ...choices[i], selected: !all }
            change(updated)
          }}
        >
          {t(all ? "Clear shown" : "Select shown")}
        </button>
      </div>
      <div className="sshCandidates">
        {scan.hosts.map((item, i) => {
          const choice = choices[i]
          const update = (diff: Partial<Choice>) =>
            change(choices.map((old, index) => (index === i ? { ...old, ...diff } : old)))
          return (
            <fieldset
              key={item.alias}
              className="sshCandidate"
              disabled={busy || !!item.error}
              hidden={!visible.has(i)}
            >
              <label className="sshAlias">
                <input
                  type="checkbox"
                  checked={choice.selected}
                  onChange={(e) => update({ selected: e.target.checked })}
                />
                <span>
                  <strong>{item.alias}</strong> {item.existing && <small>· {t("Already saved")}</small>}
                  <code>{destination(item)}</code>
                  <small>
                    {item.location.startsWith(":") ? `${t("Line")} ${item.location.slice(1)}` : item.location}
                  </small>
                </span>
              </label>
              {(item.error || item.warning) && (
                <div className="sshWarning">
                  <AlertTriangle />
                  {t(item.error || item.warning || "")}
                </div>
              )}
              {item.proxy && (
                <>
                  <code className="sshProxy">{item.proxy}</code>
                  <small>
                    {t(
                      "This route runs a local command after separate approval. Verify jump host keys in OpenSSH first.",
                    )}
                  </small>
                </>
              )}
              {choice.selected && (
                <>
                  {item.jumpCredentials && (
                    <label className="importCheck">
                      <input
                        type="checkbox"
                        checked={choice.approveJumpCredentials}
                        onChange={(event) => update({ approveJumpCredentials: event.target.checked })}
                      />
                      {t("I reviewed the key paths and agent settings OpenSSH will use on this jump route.")}
                    </label>
                  )}
                  {!!item.identityFiles.length && (
                    <small>
                      {t(item.selectableKeys?.length ? "IdentityFile" : "IdentityFile hints only")} ·{" "}
                      {item.identityFiles.join(" · ")}
                    </small>
                  )}
                  <LoginPicker
                    item={item}
                    choice={choice}
                    index={i}
                    change={update}
                    readPublic={readPublic}
                    catalog={catalog}
                    error={error}
                  />
                </>
              )}
            </fieldset>
          )
        })}
        {!shown.length && <p>{t("No matching servers")}</p>}
      </div>
      {!!filter.trim() && (
        <button type="button" className="border" disabled={busy} onClick={() => setFilter("")}>
          {t("Show all servers to finish review")}
        </button>
      )}
      <label className="importCheck">
        <input
          type="checkbox"
          checked={reviewed}
          disabled={busy || !!filter.trim() || !selected}
          onChange={(e) => setReviewed(e.target.checked)}
        />
        {t("I reviewed the selected servers, credentials and warnings.")}
      </label>
    </>
  )
}
