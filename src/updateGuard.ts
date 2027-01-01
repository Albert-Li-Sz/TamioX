// A batch can have queued commands even between two native workers. Track
// it until the last end event, including after its results window closes.
export const batches = new Map<symbol, { title: string; count: number; stop: () => void }>()

// Terminal transfers run on the SSH channel, outside the file panel's queue.
// Track each offer separately so approving one cannot stop the next one.
export const terminalTransfers = new Map<string, {
  job: symbol
  token: string
  direction: "rz" | "sz"
}>()

export function noteTerminalTransfer(id: string, event?: { token: string; phase: string; upload: boolean }) {
  const prior = terminalTransfers.get(id)
  if (!event || (event.phase !== "choose" && event.phase !== "progress")) {
    if (!event || prior?.token === event.token) terminalTransfers.delete(id)
  } else if (prior?.token !== event.token) {
    terminalTransfers.set(id, { job: Symbol(), token: event.token, direction: event.upload ? "rz" : "sz" })
  }
}

export type Work = {
  jobs: Set<string | symbol>
  tasks: string[]
  transfers: number
  batches: number
  mcp: number
  connections: { id: string; label: string }[]
}
export type NativeWork = { mcp: number; calls: string[]; labels: string[]; forwards: string[]; held: boolean }
export type GuardMode = "check" | "hold" | "force" | "release"
export const pending = (w: Work) => w.transfers + w.batches + w.mcp

type Hooks = {
  valid: () => boolean
  inspect: (mode: GuardMode, approved?: string[]) => Promise<NativeWork>
  local: (native: NativeWork) => Work
  wait: (work: Work) => Promise<"wait" | "cancel" | "force">
  confirm: (work: Work) => Promise<boolean>
  preflight: () => Promise<void>
  stop: (approved: Work) => Promise<void>
  finish: () => Promise<void>
  pause: () => Promise<void>
  stopping: () => void
  timeout: number
}

// Return with the MCP admission lock held only after the install handoff and
// quit request both succeed. On any other path the desktop can keep working.
export async function guardUpdate(hooks: Hooks) {
  let reserved = false
  let exiting = false
  try {
    while (hooks.valid()) {
      const snapshot = await hooks.inspect("check")
      const work = hooks.local(snapshot)
      if (!hooks.valid()) break
      if (pending(work)) {
        const choice = await hooks.wait(work)
        if (choice === "cancel") break
        if (choice === "wait") continue
      }
      if (!hooks.valid()) break
      const force = pending(work) > 0
      if ((work.connections.length || force) && !(await hooks.confirm(work))) break
      if (!hooks.valid()) break

      // Check the package and destination before cancelling any user work.
      hooks.stopping()
      await hooks.preflight()
      if (!hooks.valid()) break

      // The operator may have been reviewing the prompt for a while. Do
      // not stop new work or close newly opened connections on that consent.
      const changed = (next: Work) =>
        [...next.jobs].some((id) => !work.jobs.has(id)) ||
        next.mcp > work.mcp || next.transfers > work.transfers || next.batches > work.batches ||
        next.connections.some((c) => !work.connections.some((prior) => prior.id === c.id))
      if (changed(hooks.local(await hooks.inspect("check")))) continue
      if (!hooks.valid()) break
      reserved = true
      const held = await hooks.inspect(force ? "force" : "hold", force ? snapshot.calls : undefined)
      if (!held.held || changed(hooks.local(held))) {
        await hooks.inspect("release")
        reserved = false
        continue
      }
      if (!hooks.valid()) break
      if (force) {
        await hooks.stop(work)
        const deadline = Date.now() + hooks.timeout
        while (pending(hooks.local(await hooks.inspect("check")))) {
          if (Date.now() >= deadline) throw new Error("Tasks are still stopping. Try the update again when they finish.")
          await hooks.pause()
        }
      }
      if (!hooks.valid()) break
      const latest = hooks.local(await hooks.inspect("check"))
      if (pending(latest) || changed(latest)) {
        await hooks.inspect("release")
        reserved = false
        continue
      }
      if (!hooks.valid()) break
      await hooks.finish()
      exiting = true
      return true
    }
    return false
  } finally {
    if (reserved && !exiting) await hooks.inspect("release")
  }
}
