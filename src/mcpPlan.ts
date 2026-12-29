import { language, t } from "./api"

const names = [
  "Add server",
  "Change server",
  "Remove server",
  "Add SSH identity",
  "Remove SSH identity",
  "Save snippet",
  "Change automatic startup snippet",
  "Change snippet",
  "Remove snippet",
]

const hostFields: Record<string, string> = {
  address: "Address",
  auth: "Sign-in method",
  comment: "Comment",
  group: "Group",
  id: "Server ID",
  identity: "Identity",
  keyType: "Key type",
  lastConnected: "Last connected",
  name: "Name",
  port: "Port",
  proxyCommand: "Proxy command",
  tags: "Tags",
  username: "Username",
  keepExistingLoginForNewTarget: "Reuse the saved login at the new address or username",
  replaceLoginSecret: "Set a new password (hidden)",
  requiresLocalProxyApproval: "Approve the proxy command separately on this computer",
}

function localSummary(value: string) {
  const run = /^Run on (\d+) servers?( with sudo)? · (\d+) s · concurrency (\d+)$/.exec(value)
  if (run) {
    const title = run[2] ? t("Run with sudo on {n} servers") : t("Run on {n} servers")
    return [
      title.replace("{n}", run[1]),
      t("Timeout {n} s").replace("{n}", run[3]),
      t("Concurrency {n}").replace("{n}", run[4]),
    ].join(" · ")
  }
  const prefix = names.find((p) => value.startsWith(p + " "))
  return prefix ? t(prefix) + value.slice(prefix.length) : t(value)
}

function localRoute(line: string) {
  return line
    .replace(/^this computer (?=127\.0\.0\.1:)/, () => t("This computer") + " ")
    .replace(/^server (?=127\.0\.0\.1:)/, () => t("Server") + " ")
    .replace(/\(from this computer\)$/, () => t("(from this computer)"))
    .replace(/\(from server\)$/, () => t("(from server)"))
}

function localDetail(tool: string, value: string) {
  switch (tool) {
    case "run_command":
    case "run_snippet":
    case "remove_snippet":
      return value
    case "add_host":
    case "update_host":
      return value.replace(/^  "([a-zA-Z]+)":/gm, (line, key: string) =>
        Object.hasOwn(hostFields, key) ? '  "' + t(hostFields[key]) + '":' : line,
      )
    case "remove_host": {
      const [title, ...routes] = value.split("\n")
      return [t(title), ...routes.map(localRoute)].join("\n")
    }
    case "add_identity":
      return value.replace(/^([^\n]+)\nGroup: /, (_, source: string) => t(source) + "\n" + t("Group") + " · ")
    case "add_snippet":
    case "update_snippet":
      return value.replace(
        /^Group: ([^\n]*)\nComment: /,
        (_, group: string) => t("Group") + " · " + group + "\n" + t("Comment") + " · ",
      )
    case "add_port_forward":
    case "start_port_forward":
    case "stop_port_forward":
    case "remove_port_forward":
      return localRoute(value)
    case "get_activity":
      return value.replace(
        /^(All servers|Selected server|Tasks involving this server, including steps and outputs from other servers) · (\d+) entries$/,
        (_, scope: string, count: string) => [t(scope), t("{n} entries").replace("{n}", count)].join(" · "),
      )
    default:
      return t(value)
  }
}

// Only translate the desktop's own labels. Commands, user reports and server
// names must be identical in the approval dialog and in the activity log.
export function formatPlan(tool: string, summary: string, detail: string) {
  if (language !== "zh" || !summary || tool === "report" || tool === "log_activity")
    return { summary, detail }
  return { summary: localSummary(summary), detail: localDetail(tool, detail) }
}
