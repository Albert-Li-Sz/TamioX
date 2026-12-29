import {
  useCallback,
  useEffect,
  useEffectEvent,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react"
import { Terminal } from "@xterm/xterm"
import { FitAddon } from "@xterm/addon-fit"
import "@xterm/xterm/css/xterm.css"
import { Minus, PanelRight, Plus, RotateCw, Search, X } from "lucide-react"
import { call, stream, t } from "./api"
import { bytes, pct, type Metric, type Snippet } from "./model"
import type { SessionState } from "./sessionModel"
import { usePreferences } from "./preferences"
import { attachTerminalRuntime, terminalOptions } from "./terminalRuntime"
import { limit, type TerminalPreferences } from "./terminalRules"
import { effectiveBindings, keyTrigger, triggerLabel } from "./terminalKeyboard"
import {
  retryLimit,
  retrySeconds,
  terminalCommand,
  terminalDirectory,
  terminalHistory,
  terminalRetry,
} from "./terminalSession"
import { TerminalSnippets } from "./TerminalSnippets"
import { TerminalFind, type TerminalFinder } from "./TerminalFind"
import { useTerminalClipboard } from "./TerminalClipboard"
import "./terminal.css"

export interface Shell {
  id: string
  host?: string
  name: string
  initial?: string
  directory?: string
  binding?: { host: string; endpoint: string; username: string; pin: string; account?: string }
  loginOptions?: string
  container?: { id: string; mode: "shell" | "logs" }
}

interface TerminalProps {
  shell: Shell
  active: boolean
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
function observePanel(update: () => void) {
  window.addEventListener(panelKey, update)
  return () => window.removeEventListener(panelKey, update)
}

export function TerminalPane({
  shell,
  active,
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
  const opened = useRef(false)
  const account = useRef(shell.binding?.account || shell.binding?.username || undefined)
  const previousOutput = useRef("")
  const [attempt, setAttempt] = useState({ serial: 0, retries: 0 })
  const [end, setEnd] = useState<Disconnected>()
  const [ready, setReady] = useState(false)
  const [title, setTitle] = useState("")
  const [notice, notify] = useState("")
  const [zoom, setZoom] = useState<number>()
  const showSnippets = useSyncExternalStore(observePanel, panelShown)
  const clipboard = useTerminalClipboard(() => view.current?.term.focus())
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

  function toggleSnippets() {
    localStorage.setItem(panelKey, String(!panelShown()))
    window.dispatchEvent(new Event(panelKey))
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
  const reconnect = useCallback(
    (retries = 0) => {
      if (!reconnectable) return
      if (shell.host && view.current) previousOutput.current = terminalHistory(view.current.term)
      setEnd(undefined)
      notify("")
      setTitle("")
      setAttempt((last) => ({ serial: last.serial + 1, retries }))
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
    let live = true,
      connected = false,
      ended = false
    let banner: string | undefined
    let status = ""
    let resizeTimer: ReturnType<typeof setTimeout> | undefined
    // Give every PTY its own stream and parser. A partial escape sequence
    // or a delayed response from an old connection must not reach a new one.
    const id = shell.id + "-" + attempt.serial
    const term = new Terminal(terminalOptions(options, host))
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
        connected && canPrompt() ? clipboard.confirmPaste(reason, preview) : Promise.resolve(false),
      confirmLink: (url: string) => (canPrompt() ? clipboard.confirmLink(url) : Promise.resolve(false)),
      confirmClipboardWrite: () =>
        connected && canPrompt() ? clipboard.confirmClipboardWrite() : Promise.resolve(false),
    })
    view.current = { term, runtime, fit: fitVisible, options }
    finder.current?.attach(term)
    fitVisible()
    const restoring = !!previousOutput.current
    if (restoring) {
      term.write(previousOutput.current)
      previousOutput.current = ""
    }
    function send(args: Record<string, unknown>) {
      if (!live || !connected) return
      void call("input", { id, ...args }).catch((error) => {
        if (live && connected) notify(String(error))
      })
    }
    term.onData((data) => send({ data }))
    term.onBinary((data) => send({ binary: Array.from(data, (ch) => ch.charCodeAt(0)) }))
    term.onResize(({ cols, rows }) => {
      clearTimeout(resizeTimer)
      if (connected) resizeTimer = setTimeout(() => send({ size: [cols, rows] }), 120)
    })
    term.parser.registerOscHandler(7, (data) => {
      if (live && connected && shell.host && !shell.container) {
        const path = terminalDirectory(data)
        if (path) reportDirectory(path)
      }
      return true
    })
    const launch = shell.container
      ? { container: shell.container.id, mode: shell.container.mode }
      : { directory: shell.directory, skipStartup: opened.current }
    const dispose = stream(
      shell.container ? "monitor_shell" : "terminal",
      id,
      {
        host: shell.host,
        expected: shell.binding && { ...shell.binding, account: account.current },
        cols: term.cols,
        rows: term.rows,
        ...launch,
      },
      (event) => {
        if (!live || ended) return
        switch (event.type) {
          case "data":
            term.write(Uint8Array.from(atob(event.value), (c) => c.charCodeAt(0)))
            break
          case "banner":
            banner = event.value
            break
          case "account":
            account.current = event.value
            break
          case "status":
            status = event.value
            break
          case "ready":
            if (connected) break
            if (restoring) term.writeln("── " + t("Reconnected") + " ──")
            connected = true
            setReady(true)
            send({ size: [term.cols, term.rows] })
            if (!opened.current && shell.initial && !shell.container)
              send({ data: terminalCommand(shell.initial) })
            opened.current = true
            reportReady(banner)
            break
          case "end": {
            const retry = terminalRetry(!!shell.host, status, connected ? 0 : attempt.retries)
            connected = false
            ended = true
            setReady(false)
            setEnd({ error: event.value, retry })
            runtime.cancelPending()
            clipboard.cancel()
            break
          }
        }
      },
    )
    const resize = new ResizeObserver(fitVisible)
    resize.observe(host)
    return () => {
      live = false
      connected = false
      clearTimeout(resizeTimer)
      resize.disconnect()
      dispose()
      clipboard.cancel()
      runtime.dispose()
      term.dispose()
      view.current = null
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
      clipboard.cancel()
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
    else void runtime.paste(snippet.code.trim())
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
  return (
    <section
      className="terminalPane"
      hidden={!active}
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
          {end && (
            <DisconnectedBanner
              remote={!!shell.host}
              reconnectable={reconnectable}
              end={end}
              reconnect={reconnect}
              cancel={() => setEnd({ error: end.error })}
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
          <div className="termIdentity" title={name}>
            <span className={"dot " + (ready ? "good" : "")} />
            <bdi>{ready || end ? name : t("Connecting…")}</bdi>
          </div>
          {metric && !metric.error && <TerminalMetrics metric={metric} />}
          <div className="termTools">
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
              title={shortcut(t("Smaller Text"), "decrease_font_size")}
              aria-label={t("Smaller Text")}
              disabled={size <= 4}
              onClick={() => action("decrease_font_size:1")}
            >
              <Minus />
            </button>
            <button
              className="termZoom"
              title={shortcut(t("Reset font size"), "reset_font_size")}
              aria-label={t("Reset font size")}
              onClick={() => action("reset_font_size")}
            >
              {size}
            </button>
            <button
              className="icon"
              title={shortcut(t("Larger Text"), "increase_font_size")}
              aria-label={t("Larger Text")}
              disabled={size >= 60}
              onClick={() => action("increase_font_size:1")}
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
          </div>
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

function DisconnectedBanner({
  remote,
  reconnectable,
  end,
  reconnect,
  cancel,
}: {
  remote: boolean
  reconnectable: boolean
  end: Disconnected
  reconnect: (attempt?: number) => void
  cancel: () => void
}) {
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
  return (
    <div className="termDisconnected">
      <div className="grow">
        <div role="status">{t(end.error || "Session closed")}</div>
        {!reconnectable && <small>{t("The saved connection has changed. Open a new terminal.")}</small>}
        {typeof retry === "number" && (
          <small>
            {t("Reconnecting in {seconds} s (attempt {attempt} of {limit})…")
              .replace("{seconds}", String(seconds))
              .replace("{attempt}", String(retry))
              .replace("{limit}", String(retryLimit))}
          </small>
        )}
        {retry === "exhausted" && (
          <small>
            {t("Could not reconnect after {limit} attempts.").replace("{limit}", String(retryLimit))}
          </small>
        )}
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
      <button className="border" disabled={!reconnectable} onClick={() => reconnect()}>
        <RotateCw />
        {remote ? t("Reconnect") : t("New Shell")}
      </button>
    </div>
  )
}

function TerminalMetrics({ metric }: { metric: Metric }) {
  const rate = (n?: number) => (n == null ? "—" : bytes(Math.round(n)) + "/s")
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
