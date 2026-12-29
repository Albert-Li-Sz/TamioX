import { useEffect, useRef, useState } from "react"
import { Terminal } from "@xterm/xterm"
import { FitAddon } from "@xterm/addon-fit"
import "@xterm/xterm/css/xterm.css"
import { call, stream, t } from "./api"
import type { Snippet } from "./model"
import { RotateCw } from "lucide-react"

export interface Shell {
  id: string
  host?: string
  name: string
  initial?: string
}
export function TerminalPane({
  shell,
  active,
  snippets,
  font,
}: {
  shell: Shell
  active: boolean
  snippets: Snippet[]
  font: number
}) {
  const ref = useRef<HTMLDivElement>(null),
    instance = useRef<Terminal | null>(null),
    fit = useRef(new FitAddon())
  const [attempt, setAttempt] = useState(0),
    [end, setEnd] = useState<string>(),
    [ready, setReady] = useState(false)
  const id = shell.id + "-" + attempt
  useEffect(() => {
    const root = ref.current!
    const background = () => getComputedStyle(root).getPropertyValue("--terminal").trim()
    const term = new Terminal({
      fontFamily: '"SF Mono", Menlo, Consolas, "DejaVu Sans Mono", monospace',
      fontSize: font,
      scrollback: 10000,
      cursorBlink: true,
      theme: {
        background: background(),
        foreground: "#e6e7ea",
        cursor: "#a9a7ff",
        selectionBackground: "#484963",
        blue: "#7cb7ff",
        green: "#5fd383",
        red: "#ff7b72",
        yellow: "#e8c26a",
      },
    })
    instance.current = term
    fit.current = new FitAddon()
    term.loadAddon(fit.current)
    term.open(root)
    fit.current.fit()
    let live = true,
      connected = false
    function send(args: Record<string, unknown>) {
      if (connected)
        void call("input", { id, ...args }).catch((e) => {
          if (live) setEnd(String(e))
        })
    }
    const darkMode = matchMedia("(prefers-color-scheme: dark)")
    const recolor = () => {
      term.options.theme = { ...term.options.theme, background: background() }
    }
    const themeChanges = new MutationObserver(recolor)
    themeChanges.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] })
    darkMode.addEventListener("change", recolor)
    term.attachCustomKeyEventHandler((e) => {
      const shortcut = e.ctrlKey && e.shiftKey && ["w", "t", "n", "f"].includes(e.key.toLowerCase())
      return !shortcut
    })
    term.onData((data) => send({ data }))
    term.onResize(({ cols, rows }) => send({ size: [cols, rows] }))
    const dispose = stream(
      "terminal",
      id,
      { host: shell.host, cols: term.cols, rows: term.rows },
      (event) => {
        if (!live) return
        if (event.type === "data") term.write(Uint8Array.from(atob(event.value), (c) => c.charCodeAt(0)))
        if (event.type === "ready") {
          connected = true
          setReady(true)
          send({ size: [term.cols, term.rows] })
          if (shell.initial && attempt === 0) send({ data: shell.initial + "\r" })
        }
        if (event.type === "end") {
          connected = false
          setEnd(event.value || t("Session closed"))
          setReady(false)
        }
      },
    )
    const resize = new ResizeObserver(() => {
      if (root.clientWidth) fit.current.fit()
    })
    resize.observe(root)
    term.focus()
    return () => {
      live = false
      themeChanges.disconnect()
      darkMode.removeEventListener("change", recolor)
      resize.disconnect()
      dispose()
      term.dispose()
      instance.current = null
    }
  }, [id])
  useEffect(() => {
    if (instance.current && active) {
      instance.current.options.fontSize = font
      fit.current.fit()
      instance.current.focus()
    }
  }, [active, font])
  return (
    <section className="terminalPane" hidden={!active}>
      <div className="termRoot" ref={ref} />
      <div className="termStatus">
        <span className={"dot " + (ready ? "good" : "")} />
        <span>{end ?? (ready ? shell.name : t("Connecting…"))}</span>
        <span className="grow" />
        {end && (
          <button
            onClick={() => {
              setEnd(undefined)
              setReady(false)
              setAttempt((a) => a + 1)
            }}
          >
            <RotateCw />
            {t("Reconnect")}
          </button>
        )}
        {ready && snippets.length > 0 && (
          <select
            value=""
            onChange={(e) => {
              const snippet = snippets.find((s) => s.id === e.target.value)
              if (snippet) {
                instance.current?.paste(snippet.code)
                instance.current?.focus()
              }
            }}
          >
            <option value="">{t("Paste snippet")}</option>
            {snippets.map((s) => (
              <option key={s.id} value={s.id}>
                {s.name}
              </option>
            ))}
          </select>
        )}
      </div>
    </section>
  )
}
