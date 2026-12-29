import { useEffect, useRef } from "react"
import { Terminal } from "@xterm/xterm"
import { FitAddon } from "@xterm/addon-fit"
import "@xterm/xterm/css/xterm.css"
import { t } from "./api"
import { watchBatchOutput, type BatchOutput } from "./batch"
import { getPreferences } from "./preferences"
import { terminalAppearance, terminalOptions } from "./terminalAppearance"

export default function BatchTerminal({
  output,
  begin,
  end,
}: {
  output: BatchOutput
  begin: string
  end: string
}) {
  const ref = useRef<HTMLDivElement>(null)
  const stream = useRef<ReturnType<typeof watchBatchOutput>>(undefined)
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
    const watcher = watchBatchOutput(output, (value, done) => term.write(value, done))
    stream.current = watcher
    return () => {
      watcher.dispose()
      stream.current = undefined
      appearance.dispose()
      term.dispose()
    }
  }, [output])
  useEffect(() => stream.current?.update(begin, end), [output, begin, end])
  return <div className="batchTerminal" ref={ref} role="region" aria-label={t("Command output")} />
}
