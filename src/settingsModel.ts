// Include labels that only appear after an action, without reading rendered
// text that might include a passphrase, a server address or a local path.
export function updateSearchKeys(messages: Record<string, string>) {
  return ["install new version", "Version", "Sparkle", "Release Notes", "Cancel", ...Object.keys(messages)]
}

const labels: Record<string, string[]> = {
  Appearance: ["mode", "Theme"],
  "Encrypted sync": [
    "encrypted passphrase",
    "Data is encrypted on this device. Turning off a category keeps its existing data in the sync file.",
    "TamioX encrypts your data on this device before saving it to a folder your cloud provider syncs.",
    "Status",
    "Last complete sync",
    "Pending changes",
    "Review change…",
    "Syncing…",
    "Up to date.",
    "Retry",
    "Sync Now",
    "Recreate…",
    "Replace…",
    "Enter Passphrase…",
    "Enter this passphrase on each device that uses your sync folder.",
    "Show",
    "Change…",
    "Synced data",
    "Delete the encrypted sync file and stop syncing on this device.",
    "Delete…",
    "Choose folder…",
  ],
  "Encrypted backups": [
    "TamioX backup",
    "Back up your connections and credentials. Optionally include settings, trusted host keys and activity.",
    "Restore…",
    "Export…",
  ],
  "Known Hosts": ["No saved host keys", "Server addresses are hidden.", "Show host keys", "Hide host keys"],
}

export function matchesSettings(
  category: string,
  group: string,
  keys: string[],
  query: string,
  translate: (key: string) => string,
) {
  const text = [category, group, ...keys, ...(labels[group] ?? [])]
    .flatMap((key) => [key, translate(key)])
    .join(" ")
    .toLowerCase()
  return query.toLowerCase().trim().split(/\s+/).every((word) => text.includes(word))
}

export function versionLabel(version: string, build: string, debug: boolean) {
  const number = build.trim()
  const label = number && number !== version ? version + " (" + number + ")" : version
  return debug ? label + " · Debug" : label
}

// Restore the last category's position when returning via the sidebar.
// Search results and their scroll positions only live until the user leaves.
export function createSettingsScroll() {
  let last: { section: string; top: number } | undefined
  return (detail: Pick<HTMLElement, "scrollTop">, section: string | undefined) => {
    detail.scrollTop = last && last.section === section ? last.top : 0
    last = undefined
    return () => {
      last = section ? { section, top: detail.scrollTop } : undefined
    }
  }
}
