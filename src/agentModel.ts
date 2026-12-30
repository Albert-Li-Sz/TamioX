import type { Catalog } from "./model"

export type Step = NonNullable<Catalog["activity"]>[number] & {
  taskId?: string
  taskTime?: number
  priorHosts?: [string, string][]
}
export type SkillClient = "codex" | "antigravity"

export function approvalSeconds(deadline: number, now: number) {
  return Math.max(0, Math.ceil((deadline - now) / 1000))
}

export function mcpConfig(executable: string, client: SkillClient) {
  const windows = /^(?:[A-Za-z]:[\\/]|\\\\)/.test(executable)
  // PowerShell and POSIX shells escape a literal single quote differently.
  const quoted = "'" + executable.replaceAll("'", windows ? "''" : "'\\''") + "'"
  const codex = "[mcp_servers.tamiox]\ncommand = " + JSON.stringify(executable) + '\nargs = ["--mcp"]'
  const antigravity = JSON.stringify(
    { mcpServers: { tamiox: { command: executable, args: ["--mcp"] } } },
    null,
    2,
  )
  const command = (windows ? "& " : "") + quoted + " --install-skill " + client
  const guide = (windows ? "& " : "") + quoted + " --print-skill"
  const skill = client === "antigravity"
    ? "~/.gemini/config/skills/tamiox/SKILL.md"
    : "~/.codex/skills/tamiox/SKILL.md"
  const config = JSON.stringify({ command: executable, args: ["--mcp"] }, null, 2)
  return { windows, codex, antigravity, command, guide, skill, config }
}

// Render control characters literally so client-supplied labels and commands
// cannot use bidi or terminal escapes to conceal text during approval.
export function visible(text: string) {
  return text.replace(
    /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u061c\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff]/g,
    (c) => "\\u" + c.charCodeAt(0).toString(16).padStart(4, "0"),
  )
}

export function taskId([first]: Step[]) {
  return first.taskId || first.id
}

export function taskTime([first]: Step[]) {
  return first.taskId ? Math.min(first.taskTime ?? 0, first.time) : first.time
}

export function activityHosts(step: Step) {
  return step.priorHosts?.length ? [...step.priorHosts.map(([id]) => id), ...step.hosts] : step.hosts
}

const queries = new Set([
  "list_hosts",
  "get_host",
  "get_metrics",
  "export_ssh_config",
  "list_identities",
  "list_snippets",
  "list_port_forwards",
  "get_activity",
])

// A failed read, pending decision or mixed task always stays visible.
export function completedQuery(group: Step[]) {
  return group.every((s) => queries.has(s.tool) && (s.outcome === "ok" || s.outcome === "Allowed"))
}

// Match Step::groups. A reused task name after a three-hour gap starts
// new work. Filtering earlier would break tasks that span multiple hosts.
export function groupActivity(steps: Step[], host: string, search: string, names: Map<string, string>) {
  const grouped = new Map<string, Step[]>()
  const identified = new Map<string, Step[]>()
  const groups: Step[][] = []
  for (const step of [...steps].sort((a, b) => a.time - b.time)) {
    const label = step.task.trim()
    if (!label) {
      groups.push([step])
      continue
    }
    const key = JSON.stringify([step.device, step.client, label.toLowerCase()])
    const identity = step.taskId && JSON.stringify([step.device, step.client, step.taskId])
    let group = identity ? identified.get(identity) : undefined
    const recent = grouped.get(key)
    if (
      !group &&
      label !== "[redacted]" &&
      recent &&
      (!step.taskId || step.taskId === taskId(recent)) &&
      step.time - recent[recent.length - 1].time < 3 * 3600_000
    ) {
      group = recent
    }
    if (!group) {
      group = []
      groups.push(group)
    }
    group.push(step)
    grouped.set(key, group)
    if (identity) identified.set(identity, group)
  }
  const query = search.trim().toLowerCase()
  return groups
    .filter((group) => {
      if (host && !group.some((step) => activityHosts(step).includes(host))) return false
      return (
        !query ||
        group.some((step) =>
          [
            step.task,
            step.tool,
            step.summary,
            step.client,
            step.device,
            step.outcome,
            step.detail,
            ...activityHosts(step).map((id) => names.get(id)),
          ].some((value) => value?.toLowerCase().includes(query)),
        )
      )
    })
    .sort((a, b) => taskTime(a) - taskTime(b))
    .reverse()
}

export function activityPreview(steps: Step[], format: (step: Step) => { summary: string; detail: string }) {
  return steps
    .map((step) => {
      const { summary, detail } = format(step)
      if (!step.task.trim()) return detail
      if (step.tool.startsWith("run_") && detail) return detail.replace(/^/gm, "$ ")
      if (step.tool === "report" && detail) return [summary, detail].filter(Boolean).join("\n")
      return summary || step.tool
    })
    .join("\n")
}

export function relativeActivityTime(seconds: number, relative: Intl.RelativeTimeFormat) {
  const elapsed = Math.abs(seconds)
  if (elapsed < 60) return relative.format(0, "second")
  if (elapsed < 3600) return relative.format(Math.round(seconds / 60), "minute")
  if (elapsed < 86400) return relative.format(Math.round(seconds / 3600), "hour")
  const days = seconds / 86400
  if (elapsed < 7 * 86400) return relative.format(Math.round(days), "day")
  if (elapsed < 30 * 86400) return relative.format(Math.round(days / 7), "week")
  if (elapsed < 365 * 86400) return relative.format(Math.round(days / 30), "month")
  return relative.format(Math.round(days / 365), "year")
}
