import { listen } from "@tauri-apps/api/event"
import { ShieldCheck } from "lucide-react"
import { useEffect, useEffectEvent, useRef, useState } from "react"
import { call, desktop, t } from "./api"
import { Modal } from "./EditorFrame"

export function useNativeEvent<T>(event: string, receive: (value: T) => void, ready?: () => void) {
  const callback = useEffectEvent(receive)
  const registered = useEffectEvent(() => ready?.())
  useEffect(() => {
    if (!desktop) {
      registered()
      return
    }
    let alive = true
    let dispose: (() => void) | undefined
    void listen<T>(event, ({ payload }) => {
      if (alive) callback(payload)
    }).then(
      (stop) => {
        if (!alive) return stop()
        dispose = stop
        registered()
      },
      (error) => {
        if (!alive) return
        registered()
        window.dispatchEvent(new CustomEvent("preference-error", { detail: String(error) }))
      },
    )
    return () => {
      alive = false
      dispose?.()
    }
  }, [event])
}

type Choice = { title: string; body: string; label: string; danger?: boolean }
type Prompt = () => Choice
export type Ask = (prompt: () => Choice & { act: () => void }) => void
type Pending = { prompt: Prompt; resolve: (answer: boolean) => void; id: string }
export function useQuestions() {
  const [queue, set] = useState<Pending[]>([])
  const pending = queue[0]
  const question = pending?.prompt()
  function confirm(prompt: Prompt) {
    return new Promise<boolean>((resolve) => {
      const item = { prompt, id: crypto.randomUUID(), resolve }
      set((old) => [...old, item])
    })
  }
  function answer(value: boolean) {
    set((old) => old.filter((item) => item !== pending))
    pending.resolve(value)
  }
  const ask: Ask = (options) => {
    void confirm(options).then((ok) => {
      if (ok) options().act()
    })
  }
  return {
    confirm,
    ask,
    dialog: question && (
      <Modal key={pending.id} title={question.title} close={() => answer(false)}>
        <p className="message">{question.body}</p>
        <footer className="questionActions">
          <button onClick={() => answer(false)}>{t("Cancel")}</button>
          <button
            className={"primary " + (question.danger ? "destructive" : "")}
            onClick={() => answer(true)}
          >
            {!question.danger && <ShieldCheck />}
            {question.label}
          </button>
        </footer>
      </Modal>
    ),
  }
}

interface Status {
  id: string
  state: "starting" | "running" | "reconnecting" | "stopping" | "stopped" | "failed"
  port: number | null
  error: string | null
}
const stateNames = {
  starting: "Connecting…",
  running: "Running",
  reconnecting: "Reconnecting…",
  stopping: "Stopping…",
}
export function useForwards(report: (e: unknown) => void) {
  const [states, set] = useState<Map<string, Status>>(() => new Map())
  const touched = useRef(new Set<string>())
  const handleError = useEffectEvent(report)
  useNativeEvent<Status>("forward-status", (status) => {
    touched.current.add(status.id)
    set((old) => {
      const updated = new Map(old)
      if (status.state === "stopped") updated.delete(status.id)
      else updated.set(status.id, status)
      return updated
    })
  })
  useEffect(() => {
    if (!desktop) return
    void call<Status[]>("forward_status")
      .then((list) =>
        set((old) => {
          const updated = new Map(old)
          for (const entry of list) if (!touched.current.has(entry.id)) updated.set(entry.id, entry)
          return updated
        }),
      )
      .catch(handleError)
  }, [])
  const active: Record<string, string> = {},
    boundPorts: Record<string, number> = {},
    forwardErrors: Record<string, string> = {}
  for (const [id, s] of states) {
    if (s.state !== "stopped" && s.state !== "failed") active[id] = stateNames[s.state]
    if (s.state === "running" && s.port != null) boundPorts[id] = s.port
    if (s.error) forwardErrors[id] = t(s.error)
  }
  const stop = (rule: string) => call<void>("stop_forward", { rule })
  const start = (rule: string) => call<Status>("start_forward", { rule })
  const stopAll = () => void call("stop_all_forwards").catch(report)
  return { active, boundPorts, forwardErrors, stop, start, stopAll }
}
