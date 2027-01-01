// The native SSH worker returns fixed labels on separate lines from the
// account, endpoint and fingerprints. Keep these values intact in either language.
export function isLoginFailure(message: string) {
  const lines = message.split("\n")
  return lines.length === 3 && /@\[[^\]]+\]:\d+$/.test(lines[1])
}

function translateReason(reason: string, labels: Record<string, string>) {
  if (!reason.startsWith("Authentication failed · ")) return labels[reason] ?? reason
  const label = labels["Authentication failed · Server accepts"]
  return label ? label + reason.slice("Authentication failed".length) : reason
}

export function translateSshDiagnostic(message: string, labels: Record<string, string>) {
  if (typeof message !== "string") return message
  if (!message.includes("\n"))
    return message.startsWith("Authentication failed · ") ? translateReason(message, labels) : message
  const lines = message.split("\n")
  if (isLoginFailure(message)) {
    lines[0] = translateReason(lines[0], labels)
    lines[2] = labels[lines[2]] ?? lines[2]
    return lines.join("\n")
  }
  if (
    lines.length !== 5 ||
    !lines[0].startsWith("Host key changed.") ||
    !lines[2].startsWith("Saved fingerprint · ") ||
    !lines[3].startsWith("Received fingerprint · ")
  )
    return message
  lines[0] = labels[lines[0]] ?? lines[0]
  lines[4] = labels[lines[4]] ?? lines[4]
  for (const i of [2, 3]) {
    const end = lines[i].indexOf(" · ")
    const label = lines[i].slice(0, end)
    lines[i] = (labels[label] ?? label) + lines[i].slice(end)
  }
  return lines.join("\n")
}

// The report uses fixed labels only. Never interpolate raw SSH errors, proxy
// arguments, key paths, user names or fingerprint material into the clipboard.
export function diagnosis(error: string) {
  const reason = error.split("\n", 1)[0]
  if (/host key|fingerprint|hostkey/i.test(reason)) return ["Host key", "Verify the fingerprint with the server owner before reconnecting."]
  if (/proxy|jump host|forwarding failed/i.test(reason)) return ["Proxy", "Check the jump hosts and local OpenSSH configuration."]
  if (/resolve|lookup|no addresses|nodename|dns/i.test(reason)) return ["DNS", "Check the server name and DNS settings."]
  if (/authenticat|credential|agent|passphrase|private key|permission denied/i.test(reason))
    return ["Authentication", "Check the user, login method and available credentials."]
  if (/timed? out|timeout|connect|unreachable|refused|network|tcp|socket/i.test(reason))
    return ["Network and port", "Check network access and the configured SSH port."]
  return ["SSH session", "Check the SSH service and login shell."]
}

export function routeSummary(proxy?: string) {
  if (!proxy) return 0
  // Count only the importer's fixed strict-SSH form. Custom commands are opaque.
  if (!proxy.includes(" -F none -o BatchMode=yes -o StrictHostKeyChecking=yes ") ||
      !/ -W ["']?\[?%h\]?:%p["']? -l [\w.-]+ -p \d+ -- [\w.:\[\]-]+$/.test(proxy)) return -1
  const jumps = proxy.match(/ -J ["']?([a-z\d_.:@,\[\]-]+)/i)
  const nested = proxy.split(" -o StrictHostKeyChecking=yes").length - 1
  return nested + (jumps ? jumps[1].split(",").length : 0)
}
