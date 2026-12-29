import type { Catalog } from "./model"

export type Step = NonNullable<Catalog["activity"]>[number]
export type SkillClient = "claude" | "codex"

export function mcpConfig(executable: string, client: SkillClient) {
  const windows = /^(?:[A-Za-z]:[\\/]|\\\\)/.test(executable)
  // PowerShell and POSIX shells escape a literal single quote differently.
  const quoted = "'" + executable.replaceAll("'", windows ? "''" : "'\\''") + "'"
  const claude = "claude mcp add tamiox -- " + quoted + " --mcp"
  const codex = "[mcp_servers.tamiox]\ncommand = " + JSON.stringify(executable) + '\nargs = ["--mcp"]'
  const command = (windows ? "& " : "") + quoted + " --install-skill " + client
  const skill = "~/." + client + "/skills/tamiox/SKILL.md"
  const config = JSON.stringify({ command: executable, args: ["--mcp"] }, null, 2)
  return { windows, claude, codex, command, skill, config }
}

// Render control characters literally so client-supplied labels and commands
// cannot use bidi or terminal escapes to conceal text during approval.
export function visible(text: string) {
  return text.replace(
    /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u061c\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff]/g,
    (c) => "\\u" + c.charCodeAt(0).toString(16).padStart(4, "0"),
  )
}

// Match the MCP history grouping. A reused task name after a three-hour gap
// starts new work, and unlabelled operations remain independent.
export function groupActivity(steps: Step[], host: string, search: string, names: Map<string, string>) {
  const grouped = new Map<string, Step[]>()
  const groups: Step[][] = []
  for (const step of [...steps].sort((a, b) => b.time - a.time)) {
    if (host && !step.hosts.includes(host)) continue
    const task = step.task.trim().toLowerCase()
    const key = JSON.stringify([step.device, step.client, task])
    const existing = task ? grouped.get(key) : undefined
    if (existing && existing[existing.length - 1].time - step.time < 3 * 3600_000) {
      existing.push(step)
    } else {
      const group = [step]
      groups.push(group)
      if (task) grouped.set(key, group)
    }
  }
  const query = search.trim().toLowerCase()
  if (!query) return groups
  return groups.filter((group) =>
    group.some((step) =>
      [
        step.task,
        step.tool,
        step.summary,
        step.client,
        step.device,
        step.outcome,
        step.detail,
        ...step.hosts.map((id) => names.get(id)),
      ].some((value) => value?.toLowerCase().includes(query)),
    ),
  )
}
