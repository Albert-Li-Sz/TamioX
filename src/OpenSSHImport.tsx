import { useState } from "react"
import { AlertTriangle, ChevronRight, FileSearch, FolderOpen, Search } from "lucide-react"
import { call, choosePath, t } from "./api"
import type { Catalog, Host } from "./model"

export type SSHSource = {
  path: string | null
  text: string
  system: boolean
  checkSaved?: boolean
  preferNative?: boolean
  options: { selectedFolder?: boolean; includeFolder?: string; inspectKeyPaths?: boolean }
}
type SavedSource = { path: string; aliases: string[]; system: boolean; selectedFolder: boolean }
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
  previousSource?: { changed: boolean | null; native: boolean } | null
  diagnostics: string[]
  missingKeys: number[]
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
  missingAliases?: string[]
}
export type Choice = {
  selected: boolean
  acknowledged: boolean
  replaceExisting: boolean
  retainStartup: boolean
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

function sameDestination(item: Candidate, other: Candidate | Host) {
  return destination(other) === destination(item) && (other.proxy || "") === item.proxy
}

function changedDestination(item: Candidate) {
  return !!item.existing && !sameDestination(item, item.existing)
}

export function candidateStatus(item: Candidate, choice: Choice) {
  if (item.error) return "Unsupported"
  if (
    item.existing &&
    sameDestination(item, item.existing) &&
    choice.credential === "keep" &&
    !item.previousSource?.changed
  )
    return "Already saved"
  if (choice.credential === "pending" || (choice.credential === "keep" && item.existing?.auth === "pending"))
    return "Needs credentials"
  if (
    item.existing ||
    item.proxy ||
    item.diagnostics.length ||
    item.missingKeys.length ||
    (["agent", "system"].includes(choice.credential) && !choice.agentKey && !choice.useAllAgentKeys)
  )
    return "Needs review"
  return "Ready"
}

export function needsAcknowledgement(item: Candidate, choice: Choice) {
  return !!(
    item.proxy ||
    changedDestination(item) ||
    item.previousSource?.changed ||
    item.diagnostics.length ||
    item.missingKeys.length ||
    choice.credential === "pending" ||
    (choice.credential === "keep" && item.existing?.auth === "pending")
  )
}

export function initialChoice(item: Candidate): Choice {
  const same = item.existing && sameDestination(item, item.existing)
  const credential = same
    ? "keep"
    : item.existing
      ? "pending"
      : item.suggestedIdentity
        ? `identity:${item.suggestedIdentity}`
        : item.agentSocket !== null
          ? "agent"
          : "pending"
  const choice: Choice = {
    selected: false,
    acknowledged: false,
    replaceExisting: false,
    retainStartup: false,
    credential,
    keyFile: "",
    importKey: false,
    agentKey: "",
    useAllAgentKeys: false,
    approveJumpCredentials: false,
    matchedIdentities: [],
  }
  choice.selected = candidateStatus(item, choice) === "Ready"
  return choice
}

export function scanChoices(result: Scan, checkSaved = false) {
  return result.hosts.map((item) => {
    const choice = initialChoice(item)
    if (checkSaved) choice.selected = false
    return choice
  })
}

export function resolvedChoices(before: Scan, after: Scan, choices: Choice[], checkSaved = false) {
  return after.hosts.map((item, index) => {
    const old = before.hosts[index]
    const choice = choices[index]
    if (
      !old ||
      !choice ||
      item.error ||
      old.error ||
      item.alias !== old.alias ||
      !sameDestination(item, old) ||
      item.existing?.id !== old.existing?.id ||
      item.agentSocket !== old.agentSocket ||
      JSON.stringify(item.identityFiles) !== JSON.stringify(old.identityFiles)
    ) {
      const fresh = initialChoice(item)
      if (checkSaved) fresh.selected = false
      return fresh
    }
    // Keep choices only for an unchanged identity and route. Approvals are
    // tied to a particular snapshot and must be requested again.
    return {
      ...choice,
      acknowledged: false,
      importKey: false,
      replaceExisting: false,
      approveJumpCredentials: false,
      retainStartup: false,
      useAllAgentKeys: false,
    }
  })
}

export function scanError(reason: unknown) {
  const message = String(reason)
  const syntax = "Check SSH configuration syntax, quoting and line lengths."
  if (!message.startsWith(syntax)) return t(message)
  const location = message.slice(syntax.length).trim()
  return `${t(syntax)} ${location.startsWith(":") ? `${t("Line")} ${location.slice(1)}` : location}`
}

export function ready(item: Candidate, choice: Choice) {
  if (!choice.selected) return true
  if (item.error || (item.existing && !choice.replaceExisting)) return false
  if (needsAcknowledgement(item, choice) && !choice.acknowledged) return false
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
  return scan.hosts.flatMap((item, index) => {
    const { selected, credential, acknowledged, matchedIdentities: _matches, ...rest } = choices[index]
    if (!selected) return []
    const field = form.elements.namedItem(`sshSecret-${index}`) as HTMLInputElement | null
    const secret = field?.value ?? ""
    const identity = credential.startsWith("identity:")
    const hint = credential.startsWith("hint:")
    return [
      {
        alias: item.alias,
        ...rest,
        reviewed: reviewed && (acknowledged || !needsAcknowledgement(item, choices[index])),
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
  folder = false,
}: {
  title: string
  choose: (path: string) => void
  error: (message: string) => void
  disabled?: boolean
  folder?: boolean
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
          const path = await choosePath(folder ? "folder" : "file", { title })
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
  useDefault: (path?: string) => void
  busy: boolean
  error: (message: string) => void
}
export function SSHInput({ input, setInput, useDefault, busy, error }: SourceProps) {
  const [sources, setSources] = useState<SavedSource[]>()
  const [loadingSources, setLoadingSources] = useState(false)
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
            onChange={(e) => setInput({ ...input, path: e.target.value, checkSaved: false })}
          />
        </label>
      )}
      <div className="inline sshSourceActions">
        <button type="button" className="border" disabled={busy} onClick={() => useDefault()}>
          {t("Use ~/.ssh/config")}
        </button>
        <PickFile title={t("Choose SSH configuration")} choose={useDefault} error={error} disabled={busy} />
        {input.path !== null ? (
          <button
            type="button"
            disabled={busy}
            onClick={() => setInput({ ...input, path: null, checkSaved: false })}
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
          <div className="importOptions">
            <button
              type="button"
              className="border"
              disabled={busy || loadingSources}
              onClick={async () => {
                if (sources) return setSources(undefined)
                setLoadingSources(true)
                try {
                  setSources(await call<SavedSource[]>("openssh_sources"))
                } catch (reason) {
                  error(t(String(reason)))
                } finally {
                  setLoadingSources(false)
                }
              }}
            >
              {t(sources ? "Hide saved sources" : "Check saved SSH configurations for changes")}
            </button>
            {sources &&
              (sources.length ? (
                <>
                  <p>
                    {t(
                      "Choose a previous source, verify its path and scan it to compare changes. No files are read until you scan.",
                    )}
                  </p>
                  <select
                    aria-label={t("Saved SSH configuration")}
                    disabled={busy}
                    value=""
                    onChange={(event) => {
                      if (event.target.value === "") return
                      const selected = sources[Number(event.target.value)]
                      setInput({
                        ...input,
                        path: selected.path,
                        system: selected.system,
                        checkSaved: true,
                        options: { selectedFolder: selected.selectedFolder },
                      })
                      setSources(undefined)
                    }}
                  >
                    <option value="">{t("Choose a saved source")}</option>
                    {sources.map((source, i) => (
                      <option key={i} value={i}>
                        {source.path} · {source.aliases.slice(0, 3).join(", ")} ({source.aliases.length})
                      </option>
                    ))}
                  </select>
                </>
              ) : (
                <p>{t("No saved SSH configuration paths on this device.")}</p>
              ))}
            {input.checkSaved && (
              <small role="status">
                {t(
                  "Scan to compare with saved servers. All changes start unselected. Review Includes and system OpenSSH access again.",
                )}
              </small>
            )}
          </div>
          <label className="importCheck">
            <input
              type="checkbox"
              checked={input.system}
              disabled={busy}
              onChange={(e) => setInput({ ...input, system: e.target.checked })}
            />
            {t("Apply system SSH defaults after this file")}
          </label>
          <label className="importCheck">
            <input
              type="checkbox"
              disabled={busy}
              checked={!!input.preferNative}
              onChange={(event) => setInput({ ...input, preferNative: event.target.checked })}
            />
            {t("Review system OpenSSH resolution before choosing credentials")}
          </label>
          <label className="importCheck">
            <input
              type="checkbox"
              disabled={busy}
              checked={!!input.options.inspectKeyPaths}
              onChange={(e) =>
                setInput({ ...input, options: { ...input.options, inspectKeyPaths: e.target.checked } })
              }
            />
            {t("Check whether identity files and adjacent certificates exist without reading their contents")}
          </label>
          <details className="importOptions">
            <summary>
              <ChevronRight />
              {t("Include folders")}
            </summary>
            <p>{t("Relative Includes start in ~/.ssh. Review matching files before they are opened.")}</p>
            <label className="importCheck">
              <input
                type="checkbox"
                disabled={busy}
                checked={!!input.options.selectedFolder}
                onChange={(e) =>
                  setInput({ ...input, options: { ...input.options, selectedFolder: e.target.checked } })
                }
              />
              {t("Resolve relative Includes from the selected configuration folder instead")}
            </label>
            <PickFile
              folder
              title={t("Allow another Include folder")}
              error={error}
              disabled={busy}
              choose={(includeFolder) => setInput({ ...input, options: { ...input.options, includeFolder } })}
            />
            {input.options.includeFolder && (
              <>
                <code>{input.options.includeFolder}</code>
                <button
                  type="button"
                  disabled={busy}
                  onClick={() =>
                    setInput({ ...input, options: { ...input.options, includeFolder: undefined } })
                  }
                >
                  {t("Remove Include folder")}
                </button>
              </>
            )}
          </details>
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
  const startup =
    item.existing &&
    !sameDestination(item, item.existing) &&
    catalog.snippets.find((snippet) => snippet.id === item.existing?.startup)
  return (
    <>
      {item.existing && (
        <div className="sshExisting">
          <label className="importCheck">
            <input
              type="checkbox"
              checked={choice.replaceExisting}
              onChange={(e) => change({ replaceExisting: e.target.checked, retainStartup: false })}
            />
            <span>
              {t("Replace saved server")} · <strong>{item.existing.name}</strong>
            </span>
          </label>
          <code>{destination(item.existing)}</code>
          {!!item.existing.proxy && <code>{item.existing.proxy}</code>}
          <small>
            {t(
              "A different login replaces the server’s private credential. Changing the destination or route disables the startup snippet by default.",
            )}
          </small>
          {choice.replaceExisting && startup && (
            <label className="importCheck">
              <input
                type="checkbox"
                checked={choice.retainStartup}
                onChange={(e) => change({ retainStartup: e.target.checked })}
              />
              <span>
                {t("Run the saved startup snippet on the new destination")} · <strong>{startup.name}</strong>
                <code style={{ whiteSpace: "pre-wrap" }}>{startup.code}</code>
              </span>
            </label>
          )}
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
              matchedIdentities: [],
              useAllAgentKeys: false,
            })
          }
        >
          {item.existing && <option value="keep">{t("Keep saved login")}</option>}
          <option value="pending">{t("Set up login later")}</option>
          <option value="password">{t("Password")}</option>
          <option value="key">{t("Import a private key")}</option>
          {item.agentSocket !== null && <option value="agent">{t("Agent from configuration")}</option>}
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
            onChange={() => change({ acknowledged: false })}
          />
        </label>
      )}
      {(credential === "agent" || credential === "system") && (
        <>
          {credential === "agent" && <code>{item.agentSocket || "SSH_AUTH_SOCK"}</code>}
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
          {choice.matchedIdentities.length === 1 && (
            <button
              type="button"
              className="border"
              onClick={() =>
                change({
                  credential: `identity:${choice.matchedIdentities[0]}`,
                  agentKey: "",
                  useAllAgentKeys: false,
                })
              }
            >
              {t("Use matching saved identity")}
            </button>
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
  rescan?: () => void
  preferNative?: boolean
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
  rescan,
  preferNative,
  readPublic,
  error,
}: ReviewProps) {
  const [filter, setFilter] = useState("")
  const [trustedToken, setTrustedToken] = useState<string>()
  const [staticToken, setStaticToken] = useState<string>()
  const trusted = !!scan.token && trustedToken === scan.token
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
  const selectable = shown.filter(({ item }) => !item.error && !item.existing)
  const previouslyNative = scan.hosts.some((item) => item.previousSource?.native)
  const hasConditions = previouslyNative || scan.warnings.some((warning) => warning.includes("Match"))
  const reviewResolution =
    !!scan.nativeFiles?.length &&
    !scan.native &&
    staticToken !== scan.token &&
    (preferNative || previouslyNative)
  const saved = scan.hosts.filter((item) => item.previousSource)
  const sourceNotice = (
    <>
      {!!scan.missingAliases?.length && (
        <p className="error">
          {t("These aliases are missing from the current scan. Their saved servers will be kept.")}{" "}
          {scan.missingAliases.join(", ")}
        </p>
      )}
      {rescan && (
        <div className="importOptions">
          <button type="button" className="border" disabled={busy} onClick={rescan}>
            {t("Rescan configuration files")}
          </button>
          <small>
            {t(
              "Rescanning clears current choices and approvals. Saved servers stay unchanged until you confirm the import.",
            )}
          </small>
        </div>
      )}
    </>
  )
  if (!scan.hosts.length)
    return (
      <div role="status">
        {scan.warnings.map((message) => (
          <p key={message}>{t(message)}</p>
        ))}
        {sourceNotice}
      </div>
    )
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
      {sourceNotice}
      {!!saved.length && (
        <section className="importList" role="status">
          <strong>
            {t("Compared with saved SSH servers")} · {saved.length}
          </strong>
          <small>
            {t("Destination or route differs")} · {saved.filter(changedDestination).length}
          </small>
          <small>
            {t("Configuration files changed since import")} ·{" "}
            {saved.filter((item) => item.previousSource?.changed).length}
          </small>
          {previouslyNative && !scan.native && (
            <p>
              {t(
                "The previous import used system OpenSSH. Resolve again with explicit approval before comparing its results.",
              )}
            </p>
          )}
        </section>
      )}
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
          <details className="importOptions" open={reviewResolution || hasConditions || undefined}>
            <summary>
              <ChevronRight />
              {t("Resolve with system OpenSSH")}
            </summary>
            <p>
              {t(
                "OpenSSH may run Match exec commands, read files and access the network as you. Resolve trusted files before choosing credentials. Changes to a destination, route or key settings reset its login choice.",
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
                onChange={(event) => setTrustedToken(event.target.checked ? scan.token : undefined)}
              />
              {t("I trust all these files and allow OpenSSH to run their resolution commands for each host.")}
            </label>
            <button type="button" className="border" disabled={busy || !trusted} onClick={resolveNative}>
              {t("Trust and resolve")}
            </button>
            {reviewResolution && (
              <button
                type="button"
                disabled={busy}
                onClick={() => {
                  setTrustedToken(undefined)
                  setStaticToken(scan.token)
                }}
              >
                {t("Continue with the static scan")}
              </button>
            )}
          </details>
        )
      )}
      {!reviewResolution && (
        <>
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
              disabled={busy || selectable.every(({ i }) => choices[i].selected)}
              onClick={() => {
                const updated = [...choices]
                for (const { i } of selectable) updated[i] = { ...choices[i], selected: true }
                change(updated)
              }}
            >
              {t("Select new servers")}
            </button>
            <button
              type="button"
              className="border"
              disabled={busy || !selected}
              onClick={() => change(scan.hosts.map((item) => ({ ...initialChoice(item), selected: false })))}
            >
              {t("Clear all")}
            </button>
          </div>
          <div className="sshCandidates">
            {scan.hosts.map((item, i) => {
              const choice = choices[i]
              const update = (diff: Partial<Choice>) =>
                change(
                  choices.map((old, index) =>
                    index === i
                      ? diff.selected === false
                        ? { ...initialChoice(item), selected: false }
                        : { ...old, acknowledged: false, ...diff }
                      : old,
                  ),
                )
              const status = candidateStatus(item, choice)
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
                      <strong>{item.alias}</strong> <small>· {t(status)}</small>
                      <code>{destination(item)}</code>
                      <small>
                        {item.location.startsWith(":")
                          ? `${t("Line")} ${item.location.slice(1)}`
                          : item.location}
                      </small>
                    </span>
                  </label>
                  {item.previousSource && (
                    <small>
                      {t(
                        item.previousSource.changed === null
                          ? "No file history for this older import. Compare the destination and route below."
                          : item.previousSource.changed
                            ? "Configuration files changed since import"
                            : "Configuration files match the last import.",
                      )}
                    </small>
                  )}
                  {item.existing && changedDestination(item) && (
                    <div className="sshExisting">
                      <strong>{t("Destination or route differs")}</strong>
                      <small>{t("Previously saved")}</small>
                      <code>{destination(item.existing)}</code>
                      <code>{item.existing.proxy || t("Direct connection")}</code>
                      <small>{t("Current scan")}</small>
                      <code>{destination(item)}</code>
                      {!item.proxy && <code>{t("Direct connection")}</code>}
                    </div>
                  )}
                  {[item.error, ...item.diagnostics].map(
                    (message) =>
                      message && (
                        <div className="sshWarning" key={message}>
                          <AlertTriangle />
                          {t(message)}
                        </div>
                      ),
                  )}
                  {!!item.missingKeys.length && (
                    <small className="error">
                      {t("Missing or unavailable identity files")} ·{" "}
                      {item.missingKeys.map((k) => item.identityFiles[k]).join(" · ")}
                    </small>
                  )}
                  {item.proxy && (
                    <>
                      <code className="sshProxy">{item.proxy}</code>
                      <small>
                        {t(
                          "This route runs a local command after separate approval. Verify jump host keys in OpenSSH first.",
                        )}{" "}
                        {t(
                          item.proxy.startsWith("tamiox-ssh-jump ")
                            ? "Windows OpenSSH uses these reviewed hops in a temporary configuration. It does not run a shell command."
                            : "Custom commands use cmd.exe on Windows and /bin/sh on macOS and Linux. Check paths and quoting on this device.",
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
                          {t(
                            "I reviewed the key paths and agent settings OpenSSH will use on this jump route.",
                          )}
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
                      {needsAcknowledgement(item, choice) && (
                        <label className="importCheck">
                          <input
                            type="checkbox"
                            checked={choice.acknowledged}
                            onChange={(event) => update({ acknowledged: event.target.checked })}
                          />
                          {t(
                            choice.credential === "pending"
                              ? "Save this server as a draft after reviewing its warnings"
                              : "I reviewed the warnings and login for this server.",
                          )}
                        </label>
                      )}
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
      )}
    </>
  )
}
