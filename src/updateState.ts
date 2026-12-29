export type UpdatePackage = {
  name: string
  format: "msi" | "dmg" | "deb" | "appimage"
  size: number
  sha256: string
  ready: boolean
}
export type Update = {
  version: string
  notes: string
  notesTruncated: boolean
  packages: UpdatePackage[]
  signed: boolean
  canInstallOnQuit: boolean
}
type Status = { current: string; automatic: boolean; release: Update | null }
type Backend = {
  status(): Promise<Status>
  check(): Promise<Update | null>
  download(name: string, progress: (bytes: number) => void): Promise<void>
  cancel(): Promise<void>
  open(name: string, reveal: boolean): Promise<void>
  installOnQuit(name: string, expected: string): Promise<void>
}

type Preferences = {
  checks: boolean
  downloads: boolean
  format: string
  current: string
  offered: string
  last: number
}
type View = Status & {
  prefs: Preferences
  busy: "" | "checking" | "downloading" | "cancelling" | "opening" | "installing"
  received: number
  error: string
  upToDate: boolean
  dialog: boolean
  installOnQuit: boolean
}
type StorageAccess = Pick<Storage, "getItem" | "setItem">
const storageKey = "tamiox.updates"
const day = 86_400_000

function preferences(storage: StorageAccess): Preferences {
  const defaults = { checks: false, downloads: false, format: "", current: "", offered: "", last: 0 }
  try {
    const saved = storage.getItem(storageKey)
    // A missing record is a fresh install. Keep an explicit opt-out, and
    // avoid starting network requests when the old settings are unreadable.
    if (saved === null) return { ...defaults, checks: true }
    const data = JSON.parse(saved)
    if (!data || typeof data !== "object" || Array.isArray(data)) return defaults
    return {
      checks: data.checks === true || !("checks" in data),
      downloads: data.downloads === true,
      format: data.format === "appimage" || data.format === "deb" ? data.format : "",
      current: typeof data.current === "string" ? data.current : "",
      offered: typeof data.offered === "string" && /^\d+\.\d+\.\d+$/.test(data.offered) ? data.offered : "",
      last: Number.isSafeInteger(data.last) && data.last > 0 && data.last <= 8.64e15 ? data.last : 0,
    }
  } catch {
    return defaults
  }
}

export function selectedPackage(view: View) {
  const packages = view.release?.packages
  return packages?.find((p) => p.format === view.prefs.format) ?? packages?.[0]
}

export function relativeCheckTime(last: number, locale: string, now = Date.now()) {
  const minutes = Math.max(0, Math.floor((now - last) / 60_000))
  const relative = new Intl.RelativeTimeFormat(locale, { numeric: "auto" })
  if (!minutes) return relative.format(0, "second")
  if (minutes < 60) return relative.format(-minutes, "minute")
  if (minutes < 1440) return relative.format(-Math.floor(minutes / 60), "hour")
  return relative.format(-Math.floor(minutes / 1440), "day")
}

// The menu, sidebar and Settings must share an in-flight operation even if the
// user changes pages. Opening a package or installing a specific version
// requires a separate action, even if background downloads are enabled.
export function createUpdateCenter(backend: Backend, storage: StorageAccess, now = Date.now) {
  let view: View = {
    current: "",
    automatic: false,
    release: null,
    prefs: preferences(storage),
    busy: "",
    received: 0,
    error: "",
    upToDate: false,
    dialog: false,
    installOnQuit: false,
  }
  const subscribers = new Set<() => void>()
  const snapshot = () => view
  let storageError = ""
  function set(patch: Partial<View>) {
    view = { ...view, ...patch }
    if (!view.error) view.error = storageError
    for (const listener of subscribers) listener()
  }
  function save(patch: Partial<Preferences>) {
    const prefs = { ...view.prefs, ...patch }
    try {
      storage.setItem(storageKey, JSON.stringify(prefs))
      const error = view.error === storageError ? "" : view.error
      storageError = ""
      set({ prefs, error })
    } catch {
      storageError = "Update preferences could not be saved."
      set({ prefs })
    }
  }
  let initial: Promise<void> | undefined
  function start() {
    initial ??= backend
      .status()
      .then((status) => {
        // A version number is enough for the sidebar after a restart. Require
        // fresh native metadata before any action on the remembered version.
        if (view.prefs.current !== status.current || view.prefs.last > now())
          save({ current: status.current, offered: "", last: 0 })
        set(status)
      })
      .catch((e) => {
        initial = undefined
        set({ error: String(e) })
      })
    return initial
  }
  function autoDownload() {
    return view.automatic && view.prefs.checks && view.prefs.downloads
  }

  let retryAfter = 0
  async function check(scheduled = false) {
    await start()
    if (!view.current || view.busy) return
    const last = view.prefs.last
    if (
      scheduled &&
      (view.installOnQuit ||
        !view.automatic ||
        !view.prefs.checks ||
        now() < retryAfter ||
        (last && now() >= last && now() - last < day))
    )
      return
    const planned = view.installOnQuit ? selectedPackage(view) : undefined
    set({ busy: "checking", error: "", upToDate: false })
    try {
      const release = await backend.check()
      retryAfter = 0
      save({ offered: release?.version ?? "", last: now() })
      const item = selectedPackage({ ...view, release })
      const installOnQuit = !!(
        planned && release?.signed && release.canInstallOnQuit && item?.ready &&
        item.name === planned.name && item.sha256 === planned.sha256
      )
      set({ busy: "", release, upToDate: !release, installOnQuit })
      if (autoDownload()) await download()
    } catch (e) {
      retryAfter = now() + 3_600_000
      set({ busy: "", release: null, installOnQuit: false, error: String(e) })
    }
  }
  async function download() {
    const item = selectedPackage(view)
    const release = view.release
    if (!release || !item || item.ready || view.busy) return
    set({ busy: "downloading", received: 0, error: "" })
    try {
      await backend.download(item.name, (received) => {
        if (view.busy === "downloading" && view.release === release) set({ received })
      })
      const packages = release.packages.map((p) => (p === item ? { ...p, ready: true } : p))
      set({ busy: "", release: { ...release, packages } })
    } catch (e) {
      set({ busy: "", error: String(e) })
    }
  }
  async function cancel() {
    if (view.busy !== "downloading") return
    set({ busy: "cancelling" })
    try {
      await backend.cancel()
    } catch (e) {
      if (snapshot().busy === "cancelling") set({ busy: "downloading", error: String(e) })
    }
  }
  async function open(reveal: boolean) {
    const item = selectedPackage(view)
    if (!item?.ready || view.busy) return
    set({ busy: "opening", error: "" })
    try {
      await backend.open(item.name, reveal)
      set({ busy: "", installOnQuit: reveal && view.installOnQuit })
    } catch (e) {
      // A previously verified package may have been moved or changed. Ask
      // the backend whether another download is required before retrying.
      const status = await backend.status().catch(() => ({ release: null }))
      set({ busy: "", release: status.release, installOnQuit: false, error: String(e) })
    }
  }
  function canInstall() {
    const item = selectedPackage(view)
    return view.release?.signed && view.release.canInstallOnQuit && item?.ready && item.format === "dmg"
  }
  async function prepareQuit() {
    if (!view.installOnQuit) return
    if (view.busy) throw "An update operation is already in progress."
    const item = selectedPackage(view)
    if (!item || !canInstall()) return
    set({ busy: "installing", error: "" })
    try {
      await backend.installOnQuit(item.name, item.sha256)
      set({ busy: "", installOnQuit: false })
    } catch (error) {
      const status = await backend.status().catch(() => ({ release: null }))
      set({ busy: "", release: status.release, installOnQuit: false, error: String(error) })
      throw error
    }
  }
  return {
    subscribe(listener: () => void) {
      subscribers.add(listener)
      return () => subscribers.delete(listener)
    },
    snapshot,
    start,
    check,
    download,
    cancel,
    open,
    prepareQuit,
    setInstallOnQuit(installOnQuit: boolean) {
      if (!view.busy && canInstall()) set({ installOnQuit })
    },
    showDialog(refresh = false) {
      set({ dialog: true })
      if (refresh) return check()
    },
    closeDialog() {
      set({ dialog: false })
    },
    choose(format: string) {
      if (!view.busy && view.release?.packages.some((p) => p.format === format)) {
        set({ error: "", installOnQuit: false })
        save({ format })
      }
    },
    setChecks(checks: boolean) {
      if (!view.automatic) return
      save({ checks })
      if (checks) void check(true)
    },
    setDownloads(downloads: boolean) {
      if (!view.automatic || !view.prefs.checks) return
      save({ downloads })
      if (downloads) void download()
    },
  }
}
