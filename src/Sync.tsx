import { listen } from "@tauri-apps/api/event"
import { LoaderCircle, ShieldAlert } from "lucide-react"
import { useCallback, useEffect, useRef, useState, type FormEvent } from "react"
import { call, choosePath, desktop, language, t } from "./api"
import { visible } from "./agentModel"
import { Modal } from "./EditorFrame"
import { PassphraseFields, takePassphrase } from "./Passphrase"
import messages from "./i18n/sync_ui.json"

const categories = [
  [
    "servers",
    "Servers",
    "Addresses, groups, comments and links to identities and startup snippets. Review new startup commands here.",
  ],
  [
    "identities",
    "Identities",
    "Usernames, passwords and private keys, including credentials saved with servers.",
  ],
  ["snippets", "Snippets", "Saved commands and their groups."],
  ["forwards", "Port forwards", "Local and remote forwards and the servers they use."],
  [
    "known",
    "Known Hosts",
    "Trust new host keys verified on other devices. Conflicting local keys stay unchanged.",
  ],
  [
    "settings",
    "Settings",
    "Appearance, terminal preferences, sessions, hidden files, timeout and live status. Language and glass effects stay local.",
  ],
  [
    "terminalInput",
    "Terminal input settings",
    "Include shortcuts, enquiry responses, copy and paste behavior and keyboard lock. Review each change here. Clipboard access stays local.",
  ],
  [
    "activity",
    "Agent activity",
    "The latest 200 tasks, up to 100 steps each. Approval permissions stay on this device.",
  ],
] as const
export const syncSettingLabels = categories.flatMap(([, name, description]) => [name, description])

type SyncKinds = Record<(typeof categories)[number][0], boolean>
type Choice = { startup: string } | { identity: string } | { terminal: string }
type Review = { choice: Choice; revision: string; title: string; detail: string | null }
const pendingReasons = {
  forward: "This forward needs a matching server and connection address.",
  server: "A local forward still uses this server. Reassign it before deleting the server.",
  identity: "A local server still uses this identity. Change its login before deleting the identity.",
  startup: "Review the startup command before it runs on this device.",
  snippetMissing: "Set up the login and sync the matching snippet to review this startup command.",
  login: "Review the matching local identity before using it for this server.",
  loginMissing: "Check this server’s login and identity. The saved login could not be matched safely.",
  terminal: "Review this terminal input setting before applying it.",
  sensitive: "This setting contains a saved credential. Remove it to sync the setting.",
} as const
type Pending = { kind: keyof typeof pendingReasons; item: string; review: Choice | null }
type SyncStatus = {
  enabled: boolean
  directory: string
  isICloud: boolean
  exists: boolean
  status:
    | "off"
    | "unavailable"
    | "syncing"
    | "synced"
    | "pending"
    | "locked"
    | "unreadable"
    | "failed"
    | "newer"
    | "missing"
  lastSync: number
  kinds: SyncKinds
  revision: string
  error: string
  pending: Pending[]
  review?: Review
}

type Action = "enable" | "disable" | "replace" | "change" | "delete"
type Request =
  | { action: "now" | "disable" }
  | { action: "configure"; kinds: SyncKinds }
  | { action: "approve"; revision: string; approval: Pick<Review, "choice" | "revision"> }
  | { action: "delete"; directory: string; revision: string }
  | { action: "change"; passphrase: string; revision: string }
  | {
      action: "enable" | "replace"
      directory: string
      revision: string
      passphrase: string
      kinds: SyncKinds
    }

const act = (request: Request) => call<SyncStatus>("sync_action", { request })
const incorrectPassphrase = "The sync passphrase is incorrect or the file was changed."
const changed = "Your data changed. Refresh and try again."

function syncError(error: unknown) {
  const message = error instanceof Error ? error.message : String(error)
  // Keep raw errors from the vault and the file provider out of the interface.
  if (message === "Use at least 12 characters." || Object.hasOwn(messages, message)) return message
  return "Could not sync data. Check the vault and try again."
}

function FolderPath({ state }: { state: SyncStatus }) {
  return (
    <small>
      <bdi className="syncPath" title={state.directory}>
        {state.isICloud ? t("iCloud Drive") + " / TamioX" : state.directory}
      </bdi>
    </small>
  )
}

function describe(state: SyncStatus) {
  if (state.error) return t(syncError(state.error))
  switch (state.status) {
    case "off":
      return t("Sync is off on this device.")
    case "unavailable":
      return t("The sync folder is unavailable. Check your cloud drive or choose another folder.")
    case "syncing":
      return t("Syncing…")
    case "synced":
      return t("Local sync file updated. Check your folder provider for delivery to other devices.")
    case "pending":
      return t("Some changes still need attention on this device.")
    case "locked":
      return t("The saved passphrase cannot unlock the sync file.")
    case "unreadable":
      return t("TamioX cannot read the sync file.")
    case "failed":
      return t("Sync failed. Check your sync folder and try again.")
    case "newer":
      return t("Update TamioX to read this newer sync file.")
    case "missing":
      return t(
        "Sync paused. Check the missing file on your cloud drive and other devices before recreating it.",
      )
  }
}

function KindRows({
  kinds,
  disabled,
  change,
}: {
  kinds: SyncKinds
  disabled: boolean
  change: (next: SyncKinds) => void
}) {
  return categories.filter(([key]) => key !== "terminalInput" || kinds.settings).map(([key, name, description]) => (
    <div className="settingsRow" key={key}>
      <div className="settingsCopy">
        {t(name)}
        <small>{t(description)}</small>
      </div>
      <input
        type="checkbox"
        role="switch"
        className="settingsSwitch"
        aria-label={t(name)}
        checked={!!kinds[key]}
        disabled={disabled}
        onChange={(e) => {
          const next = { ...kinds, [key]: e.target.checked }
          if (!next.settings) next.terminalInput = false
          change(next)
        }}
      />
    </div>
  ))
}

export function SyncSettings() {
  const [state, setState] = useState<SyncStatus>()
  const [error, setError] = useState("")
  const [busy, setBusy] = useState(false)
  // Capture the reviewed revision even if a background sync updates the settings page.
  const [prompt, setPrompt] = useState<{ action: Action; state: SyncStatus }>()
  const [review, setReview] = useState<{ revision: string; entry: Review }>()
  const [revealing, setRevealing] = useState(false)
  const conceal = useCallback(() => setRevealing(false), [])
  const version = useRef(0)
  const refresh = useCallback(async () => {
    const current = ++version.current
    try {
      const status = await call<SyncStatus>("sync_status")
      if (current !== version.current) return
      setState(status)
      setError("")
    } catch (e) {
      if (current === version.current) setError(t(syncError(e)))
    }
  }, [])

  useEffect(() => {
    if (!desktop) return
    let active = true
    const listener = listen<SyncStatus>("sync-status", ({ payload }) => {
      if (!active) return
      version.current++
      if (!payload.enabled || payload.status === "locked") setRevealing(false)
      setState(payload)
    }).catch(() => undefined)
    void refresh()
    window.addEventListener("focus", refresh)
    return () => {
      active = false
      version.current++
      window.removeEventListener("focus", refresh)
      void listener.then((stop) => stop?.())
    }
  }, [refresh])

  async function run(request: Request) {
    setError("")
    setBusy(true)
    try {
      update(await act(request))
    } catch (e) {
      setError(t(syncError(e)))
    } finally {
      setBusy(false)
    }
  }

  async function inspect(choice: Choice) {
    setError("")
    setBusy(true)
    try {
      const next = await call<SyncStatus>("sync_status", { review: choice })
      if (!next.review) throw new Error(changed)
      setReview({ revision: next.revision, entry: next.review })
    } catch (e) {
      setError(t(syncError(e)))
    } finally {
      setBusy(false)
    }
  }

  function update(next: SyncStatus) {
    version.current++
    setState(next)
    setError("")
    setPrompt(undefined)
  }

  const title = t(state?.isICloud ? "Sync with iCloud Drive" : "Sync across devices")
  if (!state)
    return (
      <div className="settingsRow">
        <div className="settingsCopy">
          {title}
          <small role="status">
            {error || t(desktop ? "Loading…" : "Open the desktop app to use this feature.")}
          </small>
        </div>
        {error ? (
          <button className="settingsButton" onClick={refresh}>
            {t("Retry")}
          </button>
        ) : (
          <input
            type="checkbox"
            role="switch"
            className="settingsSwitch"
            aria-label={title}
            checked={false}
            disabled
          />
        )}
      </div>
    )

  async function ask(action: Action) {
    if (!state || busy) return
    if (action !== "enable" || state.enabled) return setPrompt({ action, state })
    // Opening General settings must not trigger a cloud provider download.
    setBusy(true)
    setError("")
    try {
      const preview = await call<SyncStatus>("sync_status", { directory: state.directory })
      setPrompt({ action, state: preview })
    } catch (e) {
      setError(t(syncError(e)))
    } finally {
      setBusy(false)
    }
  }
  const syncing = busy || state.status === "syncing"
  const locked = state.status === "locked"
  const recovery = locked || state.status === "unreadable" || state.status === "missing"
  const canChange = (state.status === "synced" || state.status === "pending") && !!state.revision
  const canRemove = state.exists && !!state.revision && state.status !== "newer"
  const lastSync = state.lastSync
    ? new Date(state.lastSync).toLocaleString(language, {
        dateStyle: "short",
        timeStyle: "medium",
      })
    : ""
  return (
    <>
      <div className="settingsRow">
        <div className="settingsCopy">
          {title}
          <small>
            {t(
              !state.enabled && busy
                ? "Loading…"
                : state.enabled
                  ? "Data is encrypted on this device. Turning off a category keeps its existing data in the sync file."
                  : "TamioX encrypts your data on this device before saving it to a folder your cloud provider syncs.",
            )}
          </small>
          {state.enabled && <FolderPath state={state} />}
          {error && (
            <small className="syncError" role="alert">
              {error}
            </small>
          )}
        </div>
        <input
          type="checkbox"
          role="switch"
          className="settingsSwitch"
          aria-label={title}
          checked={state.enabled}
          disabled={busy}
          onChange={() => ask(state.enabled ? "disable" : "enable")}
        />
      </div>
      {state.enabled && (
        <>
          <div className="settingsRow">
            <div className="settingsCopy">
              {t("Status")}
              <small role="status">{describe(state)}</small>
              {lastSync && (
                <small>
                  {t("Last complete sync")} · {lastSync}
                </small>
              )}
            </div>
            <div className="settingsActions">
              {locked && (
                <button className="settingsButton" disabled={syncing} onClick={() => ask("enable")}>
                  {t("Enter Passphrase…")}
                </button>
              )}
              {recovery && state.revision && (
                <button className="settingsButton" disabled={syncing} onClick={() => ask("replace")}>
                  {t(state.status === "missing" ? "Recreate…" : "Replace…")}
                </button>
              )}
              {!locked && (
                <button className="settingsButton" disabled={syncing} onClick={() => run({ action: "now" })}>
                  {syncing && <LoaderCircle className="spin" />}
                  {t("Sync Now")}
                </button>
              )}
            </div>
          </div>
          {state.status === "pending" && state.pending.length > 0 && (
            <details open={state.pending.length <= 5}>
              <summary>{t("Pending changes")} · {state.pending.length}</summary>
              {state.pending.map(({ kind, item, review }, i) => (
                <div className="settingsRow" key={i}>
                  <div className="settingsCopy">
                    <bdi className="syncPath">{visible(item)}</bdi>
                    <small>{t(pendingReasons[kind])}</small>
                  </div>
                  {review && (
                    <button className="settingsButton" disabled={syncing} onClick={() => inspect(review)}>
                      {t("Review change…")}
                    </button>
                  )}
                </div>
              ))}
            </details>
          )}
          <KindRows
            kinds={state.kinds}
            disabled={syncing}
            change={(kinds) => run({ action: "configure", kinds })}
          />
          <div className="settingsRow">
            <div className="settingsCopy">
              {t("Passphrase")}
              <small>{t("Enter this passphrase on each device that uses your sync folder.")}</small>
            </div>
            <div className="settingsActions">
              <button
                className="settingsButton"
                disabled={syncing || locked}
                onClick={() => setRevealing(true)}
              >
                {t("Show")}
              </button>
              <button
                className="settingsButton"
                disabled={syncing || !canChange}
                onClick={() => ask("change")}
              >
                {t("Change…")}
              </button>
            </div>
          </div>
          <div className="settingsRow">
            <div className="settingsCopy">
              {t("Synced data")}
              <small>{t("Delete the encrypted sync file and stop syncing on this device.")}</small>
            </div>
            <button
              className="settingsButton danger"
              disabled={syncing || !canRemove}
              onClick={() => ask("delete")}
            >
              {t("Delete…")}
            </button>
          </div>
        </>
      )}
      {prompt && (
        <SyncDialog
          initial={prompt.state}
          action={prompt.action}
          done={update}
          close={() => {
            setPrompt(undefined)
            void refresh()
          }}
        />
      )}
      {revealing && <RevealPassphrase close={conceal} />}
      {review && (
        <ReviewChange
          entry={review.entry}
          close={() => setReview(undefined)}
          apply={() => {
            const { choice, revision } = review.entry
            setReview(undefined)
            void run({ action: "approve", revision: review.revision, approval: { choice, revision } })
          }}
        />
      )}
    </>
  )
}

function ReviewChange({ entry, close, apply }: { entry: Review; close: () => void; apply: () => void }) {
  const { choice, title, detail } = entry
  const explanation = "startup" in choice
    ? "This command will run automatically when you open a new SSH terminal on this server."
    : "identity" in choice
      ? "Future connections to this server will use this local identity. Verify the account and address."
      : "Terminal input settings can send text or change paste protection. Apply only values you trust."
  return (
    <Modal wide title={t("Review sync change")} close={close}>
      <div className="sheetBody">
        <bdi className="syncPath">{visible(title)}</bdi>
        <p>{t(explanation)}</p>
        <pre className="syncPath" style={{ whiteSpace: "pre-wrap" }}>
          {detail === null ? t("Restore the default value") : visible(detail)}
        </pre>
      </div>
      <footer>
        <button onClick={close}>{t("Cancel")}</button>
        <button className="primary" onClick={apply}>{t("Apply on this device")}</button>
      </footer>
    </Modal>
  )
}

function RevealPassphrase({ close }: { close: () => void }) {
  const input = useRef<HTMLInputElement>(null)
  const [error, setError] = useState("")
  useEffect(() => {
    const field = input.current!
    let active = true
    const hide = () => {
      active = false
      field.value = ""
      close()
    }
    const timer = window.setTimeout(hide, 30000)
    window.addEventListener("blur", hide)
    document.addEventListener("visibilitychange", hide)
    void call<string>("sync_reveal")
      .then((value) => {
        if (active) field.value = value
      })
      .catch((e) => {
        if (active) setError(t(syncError(e)))
      })
    return () => {
      active = false
      field.value = ""
      clearTimeout(timer)
      window.removeEventListener("blur", hide)
      document.removeEventListener("visibilitychange", hide)
    }
  }, [close])
  return (
    <Modal title={t("Sync passphrase")} close={close}>
      <div className="sheetBody">
        <input
          ref={input}
          readOnly
          autoComplete="off"
          aria-label={t("Sync passphrase")}
          placeholder={t("Loading…")}
          hidden={!!error}
          spellCheck={false}
        />
        {error ? (
          <p role="alert" className="syncError">
            {error}
          </p>
        ) : (
          <small>{t("This passphrase hides after 30 seconds or when you leave this window.")}</small>
        )}
      </div>
      <footer>
        <button className="primary" onClick={close}>
          {t("Hide")}
        </button>
      </footer>
    </Modal>
  )
}

type DialogProps = {
  initial: SyncStatus
  action: Action
  done: (next: SyncStatus) => void
  close: () => void
}

function SyncDialog({ initial, action, done, close }: DialogProps) {
  const [target, setTarget] = useState(initial)
  const [mode, setMode] = useState(action)
  const [kinds, setKinds] = useState(initial.kinds)
  const [pending, setPending] = useState<"folder" | "generate" | "submit">()
  const [error, setError] = useState("")
  const [incorrect, setIncorrect] = useState(false)
  const expired = error === changed
  const { directory, revision, exists, status } = target
  const choosing = mode === "enable" && !initial.enabled
  const missing = status === "missing"
  const blocked =
    choosing &&
    (!directory ||
      !revision ||
      missing ||
      status === "unreadable" ||
      status === "newer" ||
      status === "unavailable" ||
      status === "failed")
  const replacing = mode === "replace"
  const destructive = mode === "delete" || replacing
  const creating = mode === "change" || replacing || (mode === "enable" && !exists)
  const needPassphrase = mode === "change" || replacing || (mode === "enable" && !blocked)
  const canRecover = mode === "enable" && !!revision && (incorrect || missing || status === "unreadable")
  const selecting = replacing || (mode === "enable" && !blocked)
  const sensitive =
    kinds.identities && kinds.known
      ? "Includes saved credentials and trusted host keys."
      : kinds.identities
        ? "Includes saved passwords and private keys."
        : kinds.known
          ? "Includes trusted host keys."
          : ""

  const [title, description, confirm] = {
    enable: [
      choosing ? "Set up encrypted sync" : "Enter sync passphrase",
      exists
        ? "Enter the passphrase for this folder. TamioX merges the selected data with this device."
        : "Choose the same synced folder on each device. Keep a copy of your passphrase to unlock it elsewhere.",
      exists ? "Unlock and sync" : "Turn on sync",
    ],
    disable: [
      "Turn off sync?",
      "TamioX will forget the passphrase on this device. Keep a copy to turn sync back on. Your local data and the sync file will stay in place.",
      "Turn off sync",
    ],
    change: [
      "Change sync passphrase",
      "TamioX will encrypt the entire sync file again. Enter the new passphrase on your other devices.",
      "Change passphrase",
    ],
    replace: [
      missing ? "Recreate the sync file?" : "Replace the sync file?",
      missing
        ? "Check that your cloud drive has finished syncing. This creates a new file from the selected data on this device."
        : "This permanently replaces all data in the sync file with the selected data on this device. Other devices will need the new passphrase.",
      missing ? "Recreate file" : "Replace file",
    ],
    delete: [
      "Delete the sync file?",
      "This removes the shared file and stops sync here. Your local records stay on each device. Turn off sync on your other devices first.",
      "Delete",
    ],
  }[mode]

  async function selectFolder(iCloud: boolean) {
    setPending("folder")
    setError("")
    try {
      const selected = iCloud
        ? ""
        : await choosePath("folder", {
            title: t("Choose sync folder"),
            defaultPath: status === "unavailable" ? undefined : directory || undefined,
          })
      if (selected === null) return
      const preview = await call<SyncStatus>("sync_status", { directory: selected })
      setIncorrect(false)
      setTarget(preview)
    } catch (e) {
      setError(syncError(e))
    } finally {
      setPending(undefined)
    }
  }

  async function generate() {
    setPending("generate")
    setError("")
    try {
      return await call<string>("sync_generate")
    } catch (e) {
      setError(syncError(e))
    } finally {
      setPending(undefined)
    }
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (pending || blocked || expired) return
    setError("")
    try {
      const request: Request =
        mode === "disable"
          ? { action: mode }
          : mode === "delete"
            ? { action: mode, directory, revision }
            : mode === "change"
              ? { action: mode, passphrase: takePassphrase(event.currentTarget), revision }
              : { action: mode, directory, revision, kinds, passphrase: takePassphrase(event.currentTarget) }
      setPending("submit")
      done(await act(request))
    } catch (e) {
      const message = syncError(e)
      if (message === incorrectPassphrase) setIncorrect(true)
      setError(message)
    } finally {
      setPending(undefined)
    }
  }

  return (
    <Modal wide={needPassphrase || choosing} title={t(title)} close={pending ? undefined : close}>
      <form className="syncForm" autoComplete="off" onSubmit={submit}>
        <div className="sheetBody">
          <p className={destructive ? "syncWarning" : ""}>{t(description)}</p>
          <div className="syncFolder">
            <div className="settingsCopy">
              {t("Sync folder")}
              {directory ? <FolderPath state={target} /> : <small>{t("Choose a sync folder.")}</small>}
            </div>
            {choosing && (
              <div className="settingsActions">
                {!target.isICloud && navigator.platform.startsWith("Mac") && (
                  <button
                    className="border"
                    disabled={!!pending}
                    type="button"
                    onClick={() => selectFolder(true)}
                  >
                    {t("Use iCloud Drive")}
                  </button>
                )}
                <button
                  className="border"
                  type="button"
                  disabled={!!pending}
                  onClick={() => selectFolder(false)}
                >
                  {t("Choose folder…")}
                </button>
              </div>
            )}
          </div>
          {blocked && directory && <p role="status">{describe(target)}</p>}
          {needPassphrase && (
            <PassphraseFields
              key={[mode, directory, revision].join("/")}
              create={creating}
              generate={generate}
              disabled={!!pending || expired}
            />
          )}
          {selecting && (
            <div className="syncKindList" role="group" aria-label={t("Data to sync")}>
              <KindRows kinds={kinds} disabled={!!pending || expired} change={setKinds} />
            </div>
          )}
        </div>
        {error && (
          <p className="syncError" role="alert">
            {t(error)}
          </p>
        )}
        <footer>
          {!expired && (
            <button type="button" disabled={!!pending} onClick={close}>
              {t("Cancel")}
            </button>
          )}
          {selecting && sensitive && !expired ? (
            <small className="syncScope" role="status">
              <ShieldAlert aria-hidden="true" />
              {t(sensitive)}
            </small>
          ) : (
            <span className="grow" />
          )}
          {expired && (
            <button className="primary" type="button" onClick={close}>
              {t("Refresh")}
            </button>
          )}
          {canRecover && !expired && (
            <button
              type="button"
              className="danger"
              disabled={!!pending}
              onClick={() => {
                setError("")
                setMode("replace")
              }}
            >
              {t(missing ? "Recreate…" : "Replace…")}
            </button>
          )}
          {!blocked && !expired && (
            <button className={destructive ? "primary destructive" : "primary"} disabled={!!pending}>
              {pending === "submit" && <LoaderCircle className="spin" />}
              {t(confirm)}
            </button>
          )}
        </footer>
      </form>
    </Modal>
  )
}
