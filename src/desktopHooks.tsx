import { listen } from "@tauri-apps/api/event"
import { ShieldCheck } from "lucide-react"
import { useEffect, useEffectEvent, useRef, useState } from "react"
import { call, desktop, t } from "./api"
import { Modal } from "./EditorFrame"
import { mergeForwardStatuses, type ForwardStatus } from "./forwardModel"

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
const appKit = desktop && navigator.platform.startsWith("Mac")

export function useNativeError(error: string, clear: () => void) {
  const [fallback, setFallback] = useState("")
  const clearCurrent = useEffectEvent(clear)
  useEffect(() => {
    if (!appKit || !error) {
      setFallback("")
      return
    }
    let active = true
    void call<boolean>("native_alert", {
      alert: { title: "TamioX", body: error, label: t("OK") },
    }).then(
      () => {
        if (active) clearCurrent()
      },
      () => {
        if (active) setFallback(error)
      },
    )
    return () => {
      active = false
    }
  }, [error])
  return appKit && error !== fallback
}

export function useQuestions() {
  const [queue, set] = useState<Pending[]>([])
  const pending = queue[0]
  const question = pending?.prompt()
  async function confirm(prompt: Prompt) {
    if (appKit) {
      const { title, body, label, danger } = prompt()
      try {
        return await call<boolean>("native_alert", {
          alert: { title, body, label, danger, cancel: t("Cancel") },
        })
      } catch {
        // Keep confirmation mandatory if the native sheet cannot open.
      }
    }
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
          <button type="button" className="border" onClick={() => answer(false)}>
            {t("Cancel")}
          </button>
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

const stateNames = {
  starting: "Connecting…",
  running: "Running",
  reconnecting: "Reconnecting…",
  stopping: "Stopping…",
}
export function useForwards(report: (e: unknown) => void) {
  const [states, set] = useState<Map<string, ForwardStatus>>(() => new Map())
  const touched = useRef<Set<string> | undefined>(new Set())
  const handleError = useEffectEvent(report)
  useNativeEvent<ForwardStatus>(
    "forward-status",
    (status) => {
      touched.current?.add(status.id)
      set((old) => mergeForwardStatuses(old, [status]))
    },
    () => {
      if (!desktop) return
      // Register the listener first so the initial read leaves no gap for updates.
      const changed = touched.current
      void call<ForwardStatus[]>("forward_status")
        .then((list) => set((old) => mergeForwardStatuses(old, list, changed)))
        .catch(handleError)
        .finally(() => {
          touched.current = undefined
        })
    },
  )
  const active: Record<string, string> = {},
    boundPorts: Record<string, number> = {},
    forwardErrors: Record<string, string> = {}
  for (const [id, s] of states) {
    if (s.state !== "stopped" && s.state !== "failed") active[id] = stateNames[s.state]
    if (s.state === "running" && s.port != null) boundPorts[id] = s.port
    if (s.error) forwardErrors[id] = s.error
  }
  const stop = (rule: string) => call<void>("stop_forward", { rule })
  const start = (rule: string) => call<ForwardStatus>("start_forward", { rule })
  const stopAll = () => void call("stop_all_forwards").catch(report)
  return { active, boundPorts, forwardErrors, stop, start, stopAll }
}
