import type { ContainerRow, ProcessRow } from "./monitorModel"

export function processLabel(name: string, redact: boolean) {
  if (!redact) return name
  const file = name.split(" ", 1)[0].split("/").at(-1)
  return file ? file + (name.includes(" ") ? " …" : "") : "…"
}

export function canSignal(row: ProcessRow) {
  return Number.isInteger(row.pid) && row.pid > 1 && row.pid <= 4_194_304 && !!row.started
}

export function fullContainerId(id: string) {
  return /^[0-9a-f]{64}$/.test(id)
}

export type ProjectOperation = "start" | "stop" | "restart"

export function projectTargets(rows: ContainerRow[], operation: ProjectOperation) {
  if (!rows.length || !rows[0].project || rows.some(c => c.project !== rows[0].project || !fullContainerId(c.id))) return []
  const eligible = rows.filter(c => operation === "start"
    ? c.state === "created" || c.state === "exited"
    : c.state === "running")
  return eligible.length <= 100 && new Set(eligible.map(c => c.id)).size === eligible.length ? eligible : []
}

export function containerCpu(row: ContainerRow) {
  if (row.state !== "running" || !row.cpu || !/^\d+(?:\.\d+)?%$/.test(row.cpu)) return
  const value = Number(row.cpu.slice(0, -1))
  if (Number.isFinite(value)) return value
}

// Keep large fleets scrollable without mounting thousands of cards per poll.
export function containerPage(rows: ContainerRow[], page: number) {
  const size = 100
  const pages = Math.max(1, Math.ceil(rows.length / size))
  const index = Math.max(0, Math.min(page, pages - 1))
  return { pages, index, visible: rows.slice(index * size, (index + 1) * size) }
}

export function operationError(message: string, redact: boolean) {
  switch (message) {
    case "Docker is not installed on this server.":
      return "Docker was not found. Check that it is installed and on the SSH account’s PATH."
    case "The current user cannot access Docker.":
      return "Docker denied access. Ask the administrator to check this account’s Docker socket and group permissions."
    case "This server could not list containers.":
      return "Could not list containers. Check that the Docker daemon is running."
    case "This server could not list processes.":
    case "The container list exceeds 8 MiB or 32,768 rows.":
      return message
    default:
      return redact ? "Could not refresh monitoring data." : message
  }
}
