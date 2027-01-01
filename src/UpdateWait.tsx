import { useRef, useState } from "react"
import { createPortal } from "react-dom"
import { CirclePause, LoaderCircle } from "lucide-react"
import { call, t } from "./api"
import { visible } from "./agentModel"
import { Modal, topDialog } from "./EditorFrame"
import { checkTransferRecovery, stopTransfersForQuit, transfers } from "./FileTransfers"
import { activeTransfer } from "./fileQueue"
import { flushPreferences, getPreferences } from "./preferences"
import { cancelPlannedUpdate, plannedUpdate, preflightUpdate, prepareUpdateOnQuit } from "./Updates"
import { batches, guardUpdate, pending, terminalTransfers, type NativeWork, type Work } from "./updateGuard"
import "./updateWait.css"

type Plan = NonNullable<ReturnType<typeof plannedUpdate>>
type Action = "force" | "wait" | "cancel"
type Prompt =
  | { mode: "wait"; work: Work; answer: (choice: Action) => void }
  | { mode: "confirm"; work: Work; answer: (ok: boolean) => void }
  | { mode: "stopping" }

function Tasks({ work }: { work: Work }) {
  return (
    <div className="updateTasks">
      {work.transfers > 0 && <span>{t("File transfers")} · {work.transfers}</span>}
      {work.batches > 0 && <span>{t("Batch commands")} · {work.batches}</span>}
      {work.mcp > 0 && <span>{t("MCP requests")} · {work.mcp}</span>}
    </div>
  )
}

function PromptView({ prompt, plan }: { prompt: Prompt; plan: Plan }) {
  const title = "TamioX " + plan.version
  if (prompt.mode === "wait") {
    const dialog = topDialog()
    const notice = (
      <aside className="updateWaiting" role="status">
        <CirclePause />
        <div>
          <strong>{title} · {t("Waiting for tasks to finish")}</strong>
          <Tasks work={prompt.work} />
        </div>
        <button className="border" onClick={() => prompt.answer("cancel")}>{t("Cancel update")}</button>
        <button className="primary" onClick={() => prompt.answer("force")}>
          {t(plan.restart ? "Restart now…" : "Quit and install now…")}
        </button>
      </aside>
    )
    // A pending approval must remain reachable while the updater waits.
    return dialog ? createPortal(notice, dialog) : notice
  }
  if (prompt.mode === "stopping")
    return (
      <Modal title={title}>
        <p className="message updateFinishing">
          <LoaderCircle className="updateSpinner" />{t("Preparing to install…")}
        </p>
      </Modal>
    )
  const work = prompt.work
  const cancel = () => prompt.answer(false)
  return (
    <Modal title={title} close={cancel} className="updateConfirm">
      <div className="sheetBody">
        {pending(work) > 0 && (
          <>
            <strong>{t("Stop these tasks before installing?")}</strong>
            <Tasks work={work} />
            <ul>
              {work.tasks.map((task, index) => (
                <li key={index}><bdi>{visible(task)}</bdi></li>
              ))}
            </ul>
          </>
        )}
        {work.connections.length > 0 && (
          <>
            <strong>{t("These connections will close.")}</strong>
            <ul>{work.connections.map((c) => <li key={c.id}><bdi>{c.label}</bdi></li>)}</ul>
          </>
        )}
        <span className="muted">{t("Remote commands may continue after disconnection.")}</span>
      </div>
      <footer>
        <button type="button" className="border" onClick={cancel}>
          {t("Cancel update")}
        </button>
        <button className="primary destructive" onClick={() => prompt.answer(true)}>
          {t(plan.restart ? "Stop and restart" : "Stop and install")}
        </button>
      </footer>
    </Modal>
  )
}

const pause = () => new Promise<void>((resolve) => window.setTimeout(resolve, 300))

export function useUpdateWait(connections: (forwards: string[]) => Work["connections"]) {
  const latest = useRef(connections)
  latest.current = connections
  const [view, set] = useState<{ plan: Plan; prompt: Prompt }>()
  async function install(plan: Plan) {
    let prepared = false
    try {
      await guardUpdate({
        valid: () => plannedUpdate() === plan,
        inspect: (mode, approved) => call<NativeWork>("update_workload", { mode, approved }),
        local: ({ mcp, calls, labels, forwards }) => {
          const files = transfers.snapshot().filter(activeTransfer)
          const runs = [...batches.values()]
          const terminal = [...terminalTransfers.values()]
          return {
            jobs: new Set([...batches.keys(), ...files.map((job) => job.id), ...terminal.map((t) => t.job), ...calls]),
            tasks: [
              ...files.map((job) => t("File transfers") + " · " + job.entry.name),
              ...terminal.map((item) => "ZMODEM · " + item.direction),
              ...runs.map((run) => t("Batch commands") + " · " + run.title + " × " + run.count),
              ...calls.map((id, i) => "MCP · " + (labels[i] || id.slice(0, 8))),
            ],
            transfers: files.length + terminal.length,
            batches: runs.reduce((n, b) => n + b.count, 0),
            mcp,
            connections: latest.current(forwards),
          }
        },
        wait: (work) => new Promise((resolve) => {
          const timer = window.setTimeout(() => resolve("wait"), 600)
          set({ plan, prompt: { mode: "wait", work, answer: (value) => {
            window.clearTimeout(timer)
            resolve(value)
          } } })
        }),
        confirm: (work) => new Promise((answer) => set({ plan, prompt: { mode: "confirm", work, answer } })),
        stopping: () => set({ plan, prompt: { mode: "stopping" } }),
        preflight: () => preflightUpdate(plan),
        stop: async (approved) => {
          for (const [id, batch] of batches) if (approved.jobs.has(id)) batch.stop()
          await Promise.all([
            stopTransfersForQuit(),
            ...[...terminalTransfers].map(async ([id, item]) => {
              if (approved.jobs.has(item.job))
                await call("input", { id, transfer: { token: item.token, paths: [] } })
            }),
          ])
        },
        pause,
        timeout: Math.max(5000, getPreferences().timeout * 1000),
        finish: async () => {
          checkTransferRecovery()
          await flushPreferences()
          await prepareUpdateOnQuit(plan)
          prepared = true
          await call("quit_app")
        },
      })
    } catch (error) {
      if (prepared) await call("cancel_update")
      throw error instanceof Error ? error.message : error
    } finally {
      if (plannedUpdate() === plan) cancelPlannedUpdate()
      set(undefined)
    }
  }
  return { install, prompt: view && <PromptView {...view} /> }
}
