export type BackupPreview = {
  token: string
  newVault: boolean
  added: number
  conflicts: Array<{ kind: string; id: string; before: string; after: string }>
  known: Record<string, string>
  skippedKeys: number
  settings: number
  activity: number
  startup: number
}

export function backupScope(data: FormData) {
  return { settings: data.has("settings"), known: data.has("known"), activity: data.has("activity") }
}

// Return the exact fingerprints shown in this preview. A changed or
// previously trusted endpoint cannot be approved by its name alone.
export function backupChoices(preview: BackupPreview, data: FormData) {
  const selected = new Set(data.getAll("replace"))
  const verified = new Set(data.getAll("trust"))
  return {
    confirmed: data.has("confirmed"),
    newVault: preview.newVault,
    replace: preview.conflicts.filter(({ id }) => selected.has(id)).map(({ id }) => id),
    trust: Object.fromEntries(Object.entries(preview.known).filter(([name]) => verified.has(name))),
    settings: preview.settings > 0 && data.has("settings"),
    activity: preview.activity > 0 && data.has("activity"),
    startup: preview.startup > 0 && data.has("startup"),
  }
}
