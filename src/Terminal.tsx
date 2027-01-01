import {
  memo,
  useCallback,
  useEffect,
  useEffectEvent,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react"
import { createPortal } from "react-dom"
import { Terminal } from "@xterm/xterm"
import { FitAddon } from "@xterm/addon-fit"
import "@xterm/xterm/css/xterm.css"
import { Minus, PanelRight, Plus, RotateCw, Search, X } from "lucide-react"
import { diagnosis } from "./sshDiagnostics"
import { writeClipboard, call, choosePath, choosePaths, stream, t, type TerminalTransfer } from "./api"
import { pct, type Metric, type Snippet } from "./model"
import { noteTerminalTransfer } from "./updateGuard"
import { metricBytes } from "./monitorModel"
import type { SessionState } from "./sessionModel"
import { defaults, setPreference, usePreferences } from "./preferences"
import { attachTerminalRuntime, terminalOptions } from "./terminalRuntime"
import { limit, type TerminalPreferences } from "./terminalRules"
import { effectiveBindings, keyTrigger, triggerLabel } from "./terminalKeyboard"
import {
  diagnosticText,
  finishTerminalStream,
  handshakeInput,
  retryLimit,
  retrySeconds,
  terminalCommand,
  terminalDirectory,
  terminalError,
  initialPtyGrid,
  terminalHistory,
  terminalRetry,
  decodeOutput,
} from "./terminalSession"
import { TerminalSnippets } from "./TerminalSnippets"
import { TerminalFind, type TerminalFinder } from "./TerminalFind"
import { useTerminalClipboard } from "./TerminalClipboard"
import "./terminal.css"

export interface Shell {
  jumps?: number
  restored?: boolean
  tmux?: string
  createTmux?: boolean
  id: string
  host?: string
  name: string
  initial?: string
  directory?: string
  binding?: { host: string; endpoint: string; username: string; pin: string; protocol?: string; account?: string }
  loginOptions?: string
  container?: { id: string; mode: "shell" | "logs" }
}

interface TerminalProps {
  shell: Shell
  active: boolean
  visible: boolean
  snippets: Snippet[]
  label?: string
  font?: number
  metric?: Metric
  onDirectory?: (path: string, account?: string) => void
  editSnippet?: (snippet?: Snippet) => void
  onReady?: (banner?: string, account?: string) => void
  onState?: (state: SessionState) => void
  onClose?: () => void
  onTitle?: (title: string) => void
  canReconnect?: (shell: Shell) => boolean
}

interface TerminalView {
  term: Terminal
  fit: () => void
  options: TerminalPreferences
  runtime: ReturnType<typeof attachTerminalRuntime>
}
interface Disconnected {
  error: string
  retry?: number | "exhausted"
}

const panelKey = "terminal.snippetsShown"
const panelShown = () => localStorage.getItem(panelKey) === "true"
function closedMessage(remote: boolean) {
  return remote ? t("Remote connection closed.") : t("Local shell exited.")
}

function retryMessage(retry: Disconnected["retry"], seconds = retrySeconds) {
  if (retry === "exhausted")
    return t("Could not reconnect after {limit} attempts.").replace("{limit}", String(retryLimit))
  if (retry === undefined) return ""
  return t("Reconnecting in {seconds} s (attempt {attempt} of {limit})…")
    .replace("{seconds}", String(seconds))
    .replace("{attempt}", String(retry))
    .replace("{limit}", String(retryLimit))
}

function TerminalPaneView({
  shell,
  active,
  visible,
  snippets,
  label,
  font,
  metric,
  onDirectory,
  editSnippet,
  onReady,
  onState,
  onClose,
  onTitle,
  canReconnect,
}: TerminalProps) {
  const root = useRef<HTMLDivElement>(null)
  const view = useRef<TerminalView | null>(null)
  const finder = useRef<TerminalFinder>(null)
  const connected = useRef(false)
  const account = useRef(shell.binding?.account || shell.binding?.username || undefined)
  const previousOutput = useRef("")
  const reusable = useRef(false)
  const [attempt, setAttempt] = useState({ serial: 0, retries: 0, display: 0 })
  const [end, setEnd] = useState<Disconnected>()
  const [ready, setReady] = useState(false)
  const [title, setTitle] = useState("")
  const [notice, notify] = useState("")
  const [transfer, setTransfer] = useState<(TerminalTransfer & { id: string })>()
  const [toolbar, setToolbar] = useState<HTMLElement | null>(null)
  const [zoom, setZoom] = useState<number>()
  const [showSnippets, setShowSnippets] = useState(panelShown)
  const clipboard = useTerminalClipboard(() => view.current?.term.focus(), notify)
  const prefs = usePreferences()
  const baseSize = limit(prefs.terminal["font-size"], limit(font ?? prefs.font, 14, 4, 60), 4, 60)
  const size = zoom ?? baseSize
  const options = useMemo(
    () => ({
      terminal: prefs.terminal,
      glass: prefs.glass,
      clipboardWrite: prefs.clipboardWrite,
      font: size,
    }),
    [prefs.terminal, prefs.glass, prefs.clipboardWrite, size],
  )
  useEffect(() => setZoom(undefined), [baseSize])
  useLayoutEffect(() => {
    setToolbar(active ? document.getElementById("terminal-tools") : null)
  }, [active])

  function toggleSnippets() {
    localStorage.setItem(panelKey, String(!showSnippets))
    setShowSnippets(!showSnippets)
    view.current?.term.focus()
  }
  function sharedFont(value: number) {
    setZoom(undefined)
    setPreference("font", value)
    view.current?.term.focus()
  }
  function action(name: string) {
    const [command, amount] = name.split(":")
    switch (command) {
      case "increase_font_size":
      case "decrease_font_size": {
        const change = limit(amount, 1, 0, 60) * (command === "increase_font_size" ? 1 : -1)
        setZoom((old) => limit((old ?? baseSize) + change, baseSize, 4, 60))
        break
      }
      case "reset_font_size":
        setZoom(undefined)
        break
      case "set_font_size":
        setZoom(limit(amount, baseSize, 4, 60))
        break
      case "toggle_snippets":
        toggleSnippets()
        break
      case "close_surface":
      case "close_tab":
        if (!onClose) return false
        onClose()
        break
      default:
        return finder.current?.action(name) ?? false
    }
    if (command.endsWith("_font_size")) view.current?.term.focus()
    return true
  }
  const handleAction = useEffectEvent(action)
  const reconnectable = !shell.host || (shell.binding?.host === shell.host && canReconnect?.(shell) === true)
  const state = ready
    ? "ready"
    : !end || (reconnectable && typeof end.retry === "number")
      ? "connecting"
      : "ended"
  const reportState = useEffectEvent(() => onState?.(state))
  useEffect(() => {
    reportState()
  }, [state])
  useEffect(() => {
    if (!active) return
    const find = () => {
      if (!document.querySelector("dialog[open]")) handleAction("start_search")
    }
    const reset = () => {
      if (!document.querySelector("dialog[open]")) handleAction("reset_font_size")
    }
    window.addEventListener("terminal-find", find)
    window.addEventListener("terminal-reset-zoom", reset)
    return () => {
      window.removeEventListener("terminal-find", find)
      window.removeEventListener("terminal-reset-zoom", reset)
    }
  }, [active])
  const reportDirectory = useEffectEvent((path: string) => onDirectory?.(path, account.current))
  const reportReady = useEffectEvent((banner?: string) => onReady?.(banner, account.current))
  const redacted = prefs.redact !== "none" && !!shell.host
  const visibleTitle = redacted || !reconnectable ? "" : title
  const reportTitle = useEffectEvent(() => onTitle?.(visibleTitle))
  useEffect(() => {
    reportTitle()
  }, [visibleTitle])
  const canPrompt = useEffectEvent(() => active)
  const privateLogin = useEffectEvent(() => redacted)
  const reconnect = useCallback(
    (retries = 0) => {
      if (!reconnectable) return
      const preserve = !!shell.host && reusable.current
      if (shell.host && !preserve && view.current) previousOutput.current = terminalHistory(view.current.term)
      if (!shell.host) {
        setZoom(undefined)
        setShowSnippets(panelShown())
      }
      setEnd(undefined)
      notify("")
      setTitle("")
      setAttempt((last) => ({
        serial: last.serial + 1,
        retries,
        display: preserve ? last.display : last.display + 1,
      }))
    },
    [shell.host, reconnectable],
  )
  useEffect(() => {
    if (!end) return
    if (!reconnectable) {
      if (end.retry !== undefined) setEnd({ error: end.error })
      return
    }
    const target = (event: Event) => {
      if ((event as CustomEvent<string>).detail === shell.id) reconnect()
    }
    window.addEventListener("terminal-reconnect", target)
    return () => window.removeEventListener("terminal-reconnect", target)
  }, [end, reconnectable, shell.id, reconnect])
  useEffect(() => {
    const host = root.current!
    let live = true
    const term = new Terminal({ ...terminalOptions(options, host), cols: 80, rows: 40 })
    const fit = new FitAddon()
    term.loadAddon(fit)
    term.open(host)
    const fitVisible = () => {
      if (live && host.clientWidth && host.clientHeight) fit.fit()
    }
    const runtime = attachTerminalRuntime(term, host, options, {
      fit: fitVisible,
      action: handleAction,
      onTitle: setTitle,
      onError: notify,
      confirmPaste: (reason: string, preview: string) =>
        connected.current && canPrompt() ? clipboard.confirmPaste(reason, preview) : Promise.resolve(false),
      confirmLink: (url: string) => (canPrompt() ? clipboard.confirmLink(url) : Promise.resolve(false)),
      // The notice belongs to this session. Only the active pane renders it.
      confirmClipboardWrite: () =>
        connected.current ? clipboard.confirmClipboardWrite() : Promise.resolve(false),
      cancelClipboardWrite: clipboard.cancelClipboardWrite,
    })
    view.current = { term, runtime, fit: fitVisible, options }
    finder.current?.attach(term)
    fitVisible()
    if (previousOutput.current) {
      term.write(previousOutput.current)
      previousOutput.current = ""
    }
    const resize = new ResizeObserver(fitVisible)
    resize.observe(host)
    return () => {
      live = false
      resize.disconnect()
      runtime.dispose()
      term.dispose()
      view.current = null
    }
  }, [shell.id, attempt.display])

  useEffect(() => {
    const { term, runtime } = view.current!
    let live = true
    let ended = false
    let hasOutput = false
    let banner: string | undefined
    let status = ""
    let resizeTimer: ReturnType<typeof setTimeout> | undefined
    let outputFrame: number | undefined
    const outputQueue: Uint8Array[] = []
    const id = shell.id + "-" + attempt.serial
    const pending = handshakeInput()
    if (reusable.current) runtime.reconnect()
    reusable.current = false
    function log(text: string) {
      term.writeln("── " + diagnosticText(text))
    }
    if (shell.host) log(t("Connecting…"))
    function send(args: Record<string, unknown>) {
      if (!live || !connected.current) return
      void call("input", { id, ...args }).catch((error) => {
        if (live && connected.current) notify(String(error))
      })
    }
    function input(data: string, binary = false) {
      if (!live || ended) return
      if (connected.current) {
        send(binary ? { binary: Array.from(data, (ch) => ch.charCodeAt(0)) } : { data })
      } else if (!pending.append(data, binary)) {
        notify(t("Input exceeded 64 KiB while connecting. Nothing was sent."))
      }
    }
    function flushOutput() {
      if (outputFrame !== undefined) {
        cancelAnimationFrame(outputFrame)
        outputFrame = undefined
      }
      if (!outputQueue.length) return
      const size = outputQueue.reduce((total, chunk) => total + chunk.length, 0)
      const batch = new Uint8Array(size)
      let offset = 0
      for (const chunk of outputQueue) {
        batch.set(chunk, offset)
        offset += chunk.length
      }
      outputQueue.length = 0
      term.write(batch)
    }
    function queueOutput(data: Uint8Array) {
      outputQueue.push(data)
      if (outputFrame === undefined) {
        outputFrame = requestAnimationFrame(() => {
          outputFrame = undefined
          flushOutput()
        })
      }
    }
    const text = term.onData((data) => input(data))
    const binary = term.onBinary((data) => input(data, true))
    const resize = term.onResize(({ cols, rows }) => {
      clearTimeout(resizeTimer)
      if (connected.current) resizeTimer = setTimeout(() => send({ size: [cols, rows] }), 120)
    })
    const directory = term.parser.registerOscHandler(7, (data) => {
      if (live && connected.current && shell.host && !shell.container) {
        const path = terminalDirectory(data)
        if (path) reportDirectory(path)
      }
      return true
    })
    const launch = shell.container
      ? { container: shell.container.id, mode: shell.container.mode }
      : { directory: shell.directory, skipStartup: !!shell.restored || !!shell.tmux,
          tmux: shell.tmux, createTmux: !!shell.createTmux && attempt.serial === 0 }
    const dispose = stream(
      shell.container ? "monitor_shell" : "terminal",
      id,
      {
        host: shell.host,
        protocol: shell.binding?.protocol,
        expected: shell.binding && { ...shell.binding, account: account.current },
        ...initialPtyGrid(term.cols, term.rows),
        ...launch,
      },
      (event) => {
        if (!live || ended) return
        if (event.type !== "data") flushOutput()
        // A large shell startup command can block while its echo arrives.
        // Never splice local diagnostics into a partial remote escape.
        if (!hasOutput && (event.type === "data" || event.type === "ready")) {
          hasOutput = true
          if (shell.host) log(attempt.serial ? t("Reconnected") : t("Connected"))
        }
        switch (event.type) {
          case "transfer": {
            const value = event.value
            noteTerminalTransfer(id, value)
            if (value.phase === "progress" || value.phase === "choose") {
              setTransfer({ ...value, id })
            } else {
              setTransfer(undefined)
              if (value.phase === "done") notify(t("ZMODEM transfer complete"))
              if (value.phase === "error") notify(t("ZMODEM transfer failed") + " · " + t(value.error))
              if (canPrompt()) term.focus()
            }
            break
          }
          case "data":
            queueOutput(decodeOutput(event.value))
            break
          case "banner":
            banner = event.value
            break
          case "authentication": {
            const { username, identity } = event.value
            const message =
              identity === null
                ? t("Signing in as {user} without credentials.")
                : t("Trying identity {identity} for {user}.")
            log(
              privateLogin()
                ? t("Authenticating…")
                : message.replace(/\{user\}|\{identity\}/g, (key) =>
                    key === "{user}" ? username : identity || t("Untitled"),
                  ),
            )
            break
          }
          case "account":
            account.current = event.value
            break
          case "status":
            status = event.value
            break
          case "ready": {
            if (connected.current) break
            connected.current = true
            setReady(true)
            const { cols, rows } = initialPtyGrid(term.cols, term.rows)
            send({ size: [cols, rows] })
            const queued = pending.drain()
            if (shell.initial && !shell.container) send({ data: terminalCommand(shell.initial) })
            if (queued.length) send({ binary: queued })
            reportReady(banner)
            break
          }
          case "end": {
            flushOutput()
            const retry = terminalRetry(!!shell.host, status, connected.current ? 0 : attempt.retries)
            connected.current = false
            ended = true
            noteTerminalTransfer(id)
            setTransfer(undefined)
            setReady(false)
            runtime.cancelPending()
            clipboard.cancel()
            const unsent = pending.drain().length > 0
            finishTerminalStream(term, (clean) => {
              if (!live) return
              reusable.current = clean && !!shell.host
              if (clean) {
                if (event.value) {
                  const message = terminalError(event.value, privateLogin(), t)
                  for (const line of message.slice(0, 4096).split("\n")) log(line)
                }
                log(closedMessage(!!shell.host))
                if (unsent) log(t("Queued input was discarded."))
                if (retry) log(retryMessage(retry))
              }
              setEnd({ error: event.value, retry })
            })
            break
          }
        }
      },
    )
    return () => {
      live = false
      noteTerminalTransfer(id)
      connected.current = false
      clearTimeout(resizeTimer)
      if (outputFrame !== undefined) cancelAnimationFrame(outputFrame)
      outputQueue.length = 0
      text.dispose()
      binary.dispose()
      resize.dispose()
      directory.dispose()
      dispose()
      clipboard.cancel()
    }
  }, [shell.id, attempt])

  useEffect(() => {
    if (view.current && view.current.options !== options) {
      view.current.runtime.update(options)
      view.current.options = options
    }
  }, [options])
  useEffect(() => {
    if (active) {
      view.current?.fit()
      if (!document.querySelector("dialog[open]")) view.current?.term.focus()
    } else {
      clipboard.cancel(false)
      view.current?.runtime.cancelPending(false)
    }
  }, [active, attempt, clipboard.cancel])
  useEffect(() => {
    if (!notice) return
    const timer = setTimeout(() => notify(""), 4000)
    return () => clearTimeout(timer)
  }, [notice])

  function sendSnippet(snippet: Snippet, run: boolean) {
    const session = view.current
    if (!ready || !session) return
    const { term, runtime } = session
    if (term.options.disableStdin) {
      notify(t("This terminal is read-only."))
      term.focus()
      return
    }
    if (run) term.input(terminalCommand(snippet.code))
    else void runtime.paste(snippet.code.trim(), true)
    term.focus()
  }
  const identity = label || (redacted ? t("Server") : shell.name)
  const name = visibleTitle && visibleTitle !== identity ? identity + " · " + visibleTitle : identity
  const bindings = useMemo(() => effectiveBindings(prefs.terminal.keybind ?? ""), [prefs.terminal.keybind])
  function shortcut(label: string, command: string) {
    const keys = [...bindings.values()]
      .filter((binding) => binding.action === command)
      .map((binding) => triggerLabel(binding.trigger))
    return keys.length ? label + " (" + keys.join(", ") + ")" : label
  }
  const tools = (
    <span className="termTools">
      <button
        className="icon"
        title={shortcut(t("Find in terminal"), "start_search")}
        aria-label={t("Find in terminal")}
        onClick={() => action("start_search")}
      >
        <Search />
      </button>
      <button
        className="icon"
        title={t("Decrease the font size in all terminals")}
        aria-label={t("Smaller Text")}
        disabled={size <= 4}
        onClick={() => sharedFont(Math.max(4, size - 1))}
      >
        <Minus />
      </button>
      <button
        className="termZoom"
        title={t("Reset the font size in all terminals")}
        aria-label={t("Reset font size")}
        onClick={() => sharedFont(defaults.font)}
      >
        {size}
      </button>
      <button
        className="icon"
        title={t("Increase the font size in all terminals")}
        aria-label={t("Larger Text")}
        disabled={size >= 30}
        onClick={() => sharedFont(Math.min(30, size + 1))}
      >
        <Plus />
      </button>
      <button
        className="icon"
        title={shortcut(t("Snippets"), "toggle_snippets")}
        aria-label={t("Snippets")}
        aria-pressed={showSnippets}
        onClick={toggleSnippets}
      >
        <PanelRight />
      </button>
    </span>
  )
  return (
    <section
      className="terminalPane"
      hidden={!visible}
      onKeyDown={(e) => {
        if ((e.target as Element).closest(".termRoot") || e.nativeEvent.isComposing) return
        if (
          (e.metaKey || e.ctrlKey || e.altKey) &&
          bindings.get(keyTrigger(e.nativeEvent))?.action === "toggle_snippets"
        ) {
          e.preventDefault()
          e.stopPropagation()
          toggleSnippets()
        }
      }}
    >
      <div className="termColumn">
        <div className="termSurface">
          {transfer && <TransferBar key={transfer.token} transfer={transfer} active={active} label={identity} notify={notify} />}
          {end && (
            <DisconnectedBanner
              jumps={shell.binding?.protocol === "ssh" ? shell.jumps : undefined}
              remote={!!shell.host}
              redacted={redacted}
              toolbar={toolbar}
              reconnectable={reconnectable}
              end={end}
              reconnect={reconnect}
              cancel={() => {
                if (reusable.current) view.current?.term.writeln("── " + t("Automatic reconnect cancelled."))
                setEnd({ error: end.error })
              }}
            />
          )}
          <div className="termViewport">
            <div className="termRoot" ref={root} />
            <TerminalFind ref={finder} />
            {active && clipboard.prompts}
            {notice && (
              <div className="termNotification" role="status">
                {notice}
              </div>
            )}
          </div>
        </div>
        <div className="termStatus">
          <div className="termIdentity" title={name} aria-label={name}>
            <span className={"dot " + (ready ? "good" : "")} />
            {!ready && !end && <bdi>{t("Connecting…")}</bdi>}
          </div>
          {metric && !metric.error && <TerminalMetrics metric={metric} />}
          {active && (toolbar ? createPortal(tools, toolbar) : tools)}
        </div>
      </div>
      {showSnippets && (
        <TerminalSnippets
          snippets={snippets}
          state={state}
          remote={!!shell.host}
          close={toggleSnippets}
          edit={editSnippet}
          send={sendSnippet}
          notify={notify}
        />
      )}
    </section>
  )
}

// Hidden terminal panes stay mounted to preserve scrollback and PTY state. The
// shell callbacks are event handlers backed by current refs in the shell, so
// their identity does not need to invalidate an inactive pane on every metric
// tick or route change.
export const TerminalPane = memo(TerminalPaneView, (previous, next) =>
  previous.shell === next.shell &&
  previous.active === next.active &&
  previous.visible === next.visible &&
  previous.snippets === next.snippets &&
  previous.label === next.label &&
  previous.font === next.font &&
  previous.metric === next.metric,
)

function TransferBar({ transfer, active, label, notify }: {
  transfer: TerminalTransfer & { id: string }
  active: boolean
  label: string
  notify: (message: string) => void
}) {
  const { id, token, phase, upload, name, bytes, total } = transfer
  const title = t(upload ? "Choose files to upload" : "Save received file")
  const prompted = useRef(false)
  const [choosing, setChoosing] = useState(false)
  async function respond(paths: string[]) {
    await call("input", { id, transfer: { token, paths } }).catch((error) => notify(String(error)))
  }
  async function choose() {
    setChoosing(true)
    try {
      const options = { title: title + " · " + label }
      if (upload) await respond(await choosePaths("file", options))
      else {
        const path = await choosePath("save", { ...options, defaultPath: name })
        await respond(path ? [path] : [])
      }
    } catch (e) {
      notify(String(e))
      await respond([])
    } finally {
      setChoosing(false)
    }
  }
  useEffect(() => {
    if (phase !== "choose" || prompted.current) return
    prompted.current = true
    // Background sessions must not open native dialogs over a different server.
    if (active && document.hasFocus() && !document.querySelector("dialog[open]")) void choose()
  }, [phase, active])
  return (
    <div className="terminalTransfer inline" role="status">
      <strong>{upload ? "rz ↑" : "sz ↓"}</strong>
      <bdi className="grow" title={name}>{name}</bdi>
      {phase === "choose" ? (
        <button className="primary" disabled={choosing} onClick={() => void choose()}>{title}</button>
      ) : (
        <>
          <progress max={total || 1} value={total ? bytes : undefined} />
          <small>{metricBytes(bytes)}{total != null && " / " + metricBytes(total)}</small>
        </>
      )}
      <button className="border" onClick={() => void respond([])}>{t("Cancel")}</button>
    </div>
  )
}

function DisconnectedBanner({
  jumps,
  remote,
  redacted,
  toolbar,
  reconnectable,
  end,
  reconnect,
  cancel,
}: {
  jumps?: number
  remote: boolean
  redacted: boolean
  toolbar: HTMLElement | null
  reconnectable: boolean
  end: Disconnected
  reconnect: (attempt?: number) => void
  cancel: () => void
}) {
  const [copied, mark] = useState("")
  const route = jumps === undefined || !end.error ? "" : [t("Local"),
    ...(jumps < 0 ? [t("Custom proxy · route unknown")] :
      Array.from({ length: jumps }, (_, i) => t("Jump host") + " " + (i + 1))), t("Server")].join(" → ")
  const report = route && [route, ...diagnosis(end.error).map(v => t(v))].join(" · ")
  const [seconds, setSeconds] = useState(retrySeconds)
  const retry = reconnectable ? end.retry : undefined
  useEffect(() => {
    if (typeof retry !== "number") return
    const deadline = Date.now() + retrySeconds * 1000
    const countdown = setInterval(
      () => setSeconds(Math.max(0, Math.ceil((deadline - Date.now()) / 1000))),
      1000,
    )
    const timer = setTimeout(() => reconnect(retry), retrySeconds * 1000)
    return () => {
      clearInterval(countdown)
      clearTimeout(timer)
    }
  }, [retry, reconnect])
  const label = remote ? t("Reconnect") : t("New Shell")
  const action = (
    <button
      className="primary termReconnect"
      disabled={!reconnectable}
      title={label}
      aria-label={label}
      onClick={() => reconnect()}
    >
      <RotateCw />
      <span>{label}</span>
    </button>
  )
  return (
    <div className="termDisconnected">
      <div className="grow">
        <div role="status">{closedMessage(remote)}</div>
        {end.error && <small>{terminalError(end.error, redacted, t)}</small>}
        {report && <small>{report} <button className="accent" onClick={() =>
          void writeClipboard(report).then(() => mark(t("Copied")), () => mark(t("Copy failed")))}>
          {copied || t("Copy redacted report")}</button></small>}
        {!reconnectable && <small>{t("The saved connection has changed. Open a new terminal.")}</small>}
        {retry && <small>{retryMessage(retry, seconds)}</small>}
      </div>
      {typeof retry === "number" && (
        <button
          className="icon"
          title={t("Cancel automatic reconnect")}
          aria-label={t("Cancel automatic reconnect")}
          onClick={cancel}
        >
          <X />
        </button>
      )}
      {toolbar ? createPortal(action, toolbar) : action}
    </div>
  )
}

function TerminalMetrics({ metric }: { metric: Metric }) {
  const rate = (n?: number) => (n == null ? "—" : metricBytes(n) + "/s")
  return (
    <div className="termMetrics">
      <span>CPU {pct(metric.cpu)}</span>
      <span>
        {t("Mem")} {pct(metric.memory)}
      </span>
      <span title={t("Download")}>↓ {rate(metric.down)}</span>
      <span title={t("Upload")}>↑ {rate(metric.up)}</span>
    </div>
  )
}
