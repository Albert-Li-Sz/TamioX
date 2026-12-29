import { useEffect, useRef } from "react"
import { Terminal } from "@xterm/xterm"
import { FitAddon } from "@xterm/addon-fit"
import "@xterm/xterm/css/xterm.css"
import { t } from "./api"
import type { BatchOutput } from "./batch"
import { getPreferences } from "./preferences"
import { terminalAppearance, terminalOptions } from "./terminalAppearance"

// Only the selected server needs a renderer. The others keep their byte buffers,
// so switching servers never starts a new session or reruns the command.
export default function BatchTerminal({ output }: { output: BatchOutput }) {
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const root = ref.current!
    const prefs = getPreferences()
    const term = new Terminal({
      ...terminalOptions(prefs, root),
      convertEol: true,
      disableStdin: true,
      cursorInactiveStyle: "none",
    })
    // The result pane displays output only. Ignore embedded links and clipboard requests.
    term.parser.registerOscHandler(8, () => true)
    term.parser.registerOscHandler(52, () => true)
    const fit = new FitAddon()
    term.loadAddon(fit)
    term.open(root)
    const appearance = terminalAppearance(term, root, () => fit.fit())
    appearance.update(prefs)
    let cursor = 0
    let writing = false
    let closed = false
    function flush() {
      if (closed || writing || cursor === output.length) return
      const bytes = output.read(cursor)
      cursor = output.length
      writing = true
      term.write(bytes, () => {
        writing = false
        flush()
      })
    }
    output.onData = flush
    flush()
    return () => {
      closed = true
      output.onData = undefined
      appearance.dispose()
      term.dispose()
    }
  }, [output])
  return <div className="batchTerminal" ref={ref} role="region" aria-label={t("Command output")} />
}
