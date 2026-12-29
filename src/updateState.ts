export type UpdatePackage = {
  name: string
  format: "msi" | "dmg" | "deb" | "appimage"
  size: number
  sha256: string
  ready: boolean
}
export type Update = { version: string; notes: string; packages: UpdatePackage[] }
type Status = { current: string; automatic: boolean; release: Update | null }
type Backend = {
  status(): Promise<Status>
  check(): Promise<Update | null>
  download(name: string, progress: (bytes: number) => void): Promise<void>
  cancel(): Promise<void>
  open(name: string, reveal: boolean): Promise<void>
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
  busy: "" | "checking" | "downloading" | "cancelling" | "opening"
  received: number
  error: string
  upToDate: boolean
}
type StorageAccess = Pick<Storage, "getItem" | "setItem">
const storageKey = "tamiox.updates"
const day = 86_400_000

function preferences(storage: StorageAccess): Preferences {
  const defaults = { checks: false, downloads: false, format: "", current: "", offered: "", last: 0 }
  try {
    const data = JSON.parse(storage.getItem(storageKey) || "{}")
    return {
      checks: data.checks === true,
      downloads: data.downloads === true,
      format: data.format === "appimage" || data.format === "deb" ? data.format : "",
      current: typeof data.current === "string" ? data.current : "",
      offered: typeof data.offered === "string" && /^\d+\.\d+\.\d+$/.test(data.offered) ? data.offered : "",
      last: Number.isSafeInteger(data.last) && data.last > 0 ? data.last : 0,
    }
  } catch {
    return defaults
  }
}

export function selectedPackage(view: View) {
  const packages = view.release?.packages
  return packages?.find((p) => p.format === view.prefs.format) ?? packages?.[0]
}

// The menu, sidebar and Settings must share an in-flight operation even if the
// user changes pages. Only an explicit call to open() can launch a package.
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
  }
  const subscribers = new Set<() => void>()
  const snapshot = () => view
  function set(patch: Partial<View>) {
    view = { ...view, ...patch }
    for (const listener of subscribers) listener()
  }
  function save(patch: Partial<Preferences>) {
    const prefs = { ...view.prefs, ...patch }
    try {
      storage.setItem(storageKey, JSON.stringify(prefs))
      set({ prefs })
    } catch {
      set({ prefs, error: "Update preferences could not be saved." })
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
      (!view.automatic ||
        !view.prefs.checks ||
        now() < retryAfter ||
        (last && now() >= last && now() - last < day))
    )
      return
    set({ busy: "checking", error: "", upToDate: false })
    try {
      const release = await backend.check()
      retryAfter = 0
      save({ offered: release?.version ?? "", last: now() })
      set({ busy: "", release, upToDate: !release })
      if (autoDownload()) await download()
    } catch (e) {
      retryAfter = now() + 3_600_000
      set({ busy: "", release: null, error: String(e) })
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
      set({ busy: "" })
    } catch (e) {
      // A previously verified package may have been moved or changed. Ask
      // the backend whether another download is required before retrying.
      const status = await backend.status().catch(() => ({ release: null }))
      set({ busy: "", release: status.release, error: String(e) })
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
    choose(format: string) {
      if (!view.busy && view.release?.packages.some((p) => p.format === format)) {
        save({ format })
        set({ error: "" })
      }
    },
    setChecks(checks: boolean) {
      if (!view.automatic) return
      save({ checks, downloads: checks && view.prefs.downloads })
      if (checks) void check(true)
    },
    setDownloads(downloads: boolean) {
      if (!view.automatic || !view.prefs.checks) return
      save({ downloads })
      if (downloads) void download()
    },
  }
}
