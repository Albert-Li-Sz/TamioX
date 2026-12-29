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
