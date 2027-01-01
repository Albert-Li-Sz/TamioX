export type UpdatePackage = {
  name: string
  format: "msi" | "dmg" | "tar.gz" | "deb" | "appimage"
  size: number
  sha256: string
  ready: boolean
  canInstall?: boolean
}
export type Update = {
  version: string
  notes: string
  notesTruncated: boolean
  packages: UpdatePackage[]
  signed: boolean
}
export type InstallOption = "restart" | "quit" | "later"
export type InstallOutcome = {
  version: string
  state: "installed" | "cancelled" | "failed" | "unknown" | "restartFailed" | "rolledBack" | "rebootRequired"
}
type Status = {
  current: string
  automatic: boolean
  canInstall?: boolean
  release: Update | null
  outcome?: InstallOutcome | null
}
type Backend = {
  status(): Promise<Status>
  check(preview: boolean): Promise<Update | null>
  download(name: string, progress: (bytes: number) => void): Promise<void>
  cancel(): Promise<void>
  open(name: string, reveal: boolean): Promise<void>
  preflight(name: string, expected: string): Promise<void>
  installOnQuit(name: string, expected: string, restart: boolean): Promise<void>
}

// An approval is specific to a verified package and a single app session.
// Returning the original object lets a waiting quit distinguish reapproval.
export type UpdatePlan = Readonly<{
  id: string
  version: string
  restart: boolean
  automatic: boolean
}>

type Preferences = {
  checks: boolean
  preview: boolean
  skipped: string
  downloads: boolean
  format: string
  current: string
  offered: string
  last: number
  method: InstallOption
  autoApply: boolean
  pausedVersion: string
  remindAt: number
}
type View = Status & {
  prefs: Preferences
  busy: "" | "checking" | "downloading" | "cancelling" | "opening" | "installing"
  received: number
  error: string
  upToDate: boolean
  dialog: boolean
  plan: UpdatePlan | null
}
type StorageAccess = Pick<Storage, "getItem" | "setItem">
const storageKey = "tamiox.updates"
const day = 86_400_000
const versionPattern = /^\d+\.\d+\.\d+(?:-[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)*)?$/

function validOption(option: string): option is InstallOption {
  return option === "restart" || option === "quit" || option === "later"
}

function preferences(storage: StorageAccess): Preferences {
  const defaults: Preferences = {
    checks: false, preview: false, skipped: "", downloads: false, format: "", current: "", offered: "", last: 0,
    method: "quit", autoApply: false, pausedVersion: "", remindAt: 0,
  }
  try {
    const saved = storage.getItem(storageKey)
    // A missing record is a fresh install. Keep an explicit opt-out, and
    // avoid starting network requests when the old settings are unreadable.
    if (saved === null) return { ...defaults, checks: true }
    const data = JSON.parse(saved)
    if (!data || typeof data !== "object" || Array.isArray(data)) return defaults
    return {
      checks: data.checks === true || !("checks" in data),
      preview: data.preview === true,
      skipped: typeof data.skipped === "string" && versionPattern.test(data.skipped) ? data.skipped : "",
      downloads: data.downloads === true,
      format: ["appimage", "deb", "tar.gz", "dmg"].includes(data.format) ? data.format : "",
      current: typeof data.current === "string" ? data.current : "",
      offered: typeof data.offered === "string" && versionPattern.test(data.offered) ? data.offered : "",
      last: Number.isSafeInteger(data.last) && data.last > 0 && data.last <= 8.64e15 ? data.last : 0,
      method: validOption(data.method) ? data.method : defaults.method,
      autoApply: validOption(data.method) && data.autoApply === true,
      pausedVersion: typeof data.pausedVersion === "string" && versionPattern.test(data.pausedVersion)
        ? data.pausedVersion : "",
      remindAt: Number.isSafeInteger(data.remindAt) && data.remindAt > 0 ? data.remindAt : 0,
    }
  } catch {
    return defaults
  }
}

export function canApply(view: View) {
  const item = selectedPackage(view)
  return !!(view.automatic && view.canInstall && view.release?.signed &&
    item?.canInstall && item.format !== "dmg" && item.ready)
}

export function reminderPending(view: View) {
  const version = view.release?.version || view.prefs.offered
  return !!version && (view.prefs.skipped === version ||
    (view.prefs.pausedVersion === version && view.prefs.remindAt > 0))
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
// user changes pages. Permission to download never implies installation.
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
    plan: null,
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
      // A failed write cannot grant permission to install automatically.
      set({ prefs: { ...prefs, autoApply: false } })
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
          save({ current: status.current, offered: "", last: 0, pausedVersion: "", remindAt: 0 })
        if (status.outcome && status.outcome.state !== "installed")
          save({ pausedVersion: status.outcome.version, remindAt: 0 })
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

  let requestRestart: (() => void) | undefined
  function packageId(release: Update, item: UpdatePackage) {
    return JSON.stringify([release.version, item.name, item.format, item.sha256])
  }
  function pause(version: string, remindAt = 0) {
    save({ pausedVersion: version, remindAt })
  }
  function cancelPlan() {
    if (!view.plan || view.busy === "installing") return
    const { version } = view.plan
    set({ plan: null })
    pause(version)
  }
  function apply(method: InstallOption, automatic = false) {
    const { release, busy, prefs } = view
    const item = selectedPackage(view)
    if (!release || !item?.ready || busy || view.plan) return
    if (automatic && (!prefs.autoApply || prefs.pausedVersion === release.version || prefs.skipped === release.version || !canApply(view))) return
    if (method === "later") {
      pause(release.version, now() + day)
      if (!automatic) set({ dialog: false })
      return
    }
    if (!canApply(view)) return
    const restart = method === "restart"
    if (restart && !requestRestart) {
      set({ error: "The app is not ready to restart. Try again." })
      return
    }
    const plan = { version: release.version, restart, automatic, id: packageId(release, item) }
    set({ plan, dialog: !restart && view.dialog, error: "" })
    if (restart) requestRestart?.()
  }
  let retryAfter = 0
  async function check(scheduled = false) {
    await start()
    if (!view.current || view.busy || view.plan?.restart) return
    if (view.prefs.remindAt && (now() >= view.prefs.remindAt || view.prefs.remindAt > now() + day))
      save({ remindAt: 0 })
    const last = view.prefs.last
    if (
      scheduled &&
      (view.plan ||
        !view.automatic ||
        !view.prefs.checks ||
        now() < retryAfter ||
        (last && now() >= last && now() - last < day / 2))
    )
      return
    const planned = view.plan
    set({ busy: "checking", error: "", upToDate: false })
    try {
      const release = await backend.check(view.prefs.preview)
      retryAfter = 0
      save({ offered: release?.version ?? "", last: now() })
      const item = selectedPackage({ ...view, release })
      const valid = planned && planned === view.plan && release?.signed && item?.ready &&
        packageId(release, item) === planned.id && item.canInstall && item.format !== "dmg"
      set({ busy: "", release, upToDate: !release, plan: valid ? planned : null })
      if (planned && !valid) pause(planned.version)
      if (autoDownload() && !planned && release && release.version !== view.prefs.pausedVersion && release.version !== view.prefs.skipped) {
        if (item?.ready) apply(view.prefs.method, true)
        else await download(true)
      }
    } catch (e) {
      retryAfter = now() + 3_600_000
      set({ busy: "", release: null, plan: null, error: String(e) })
      if (planned) pause(planned.version)
    }
  }
  async function download(background = false) {
    const item = selectedPackage(view)
    const release = view.release
    if (!release || !item || item.ready || view.busy) return
    set({ busy: "downloading", received: 0, error: "" })
    try {
      await backend.download(item.name, (received) => {
        if (view.busy === "downloading" && view.release === release) set({ received })
      })
      const packages = release.packages.map((p) => (p === item ? { ...p, ready: true } : p))
      const cancelled = snapshot().busy === "cancelling"
      set({ busy: "", release: { ...release, packages } })
      // A cancellation can arrive after the backend committed the download.
      if (cancelled) pause(release.version)
      else if (!background || autoDownload()) apply(view.prefs.method, true)
    } catch (e) {
      if (snapshot().busy === "cancelling") pause(release.version)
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
    if (!item?.ready || view.busy || (item.format === "tar.gz" && !reveal)) return
    set({ busy: "opening", error: "" })
    try {
      await backend.open(item.name, reveal)
      set({ busy: "" })
      if (!reveal) cancelPlan()
    } catch (e) {
      // A previously verified package may have been moved or changed. Ask
      // the backend whether another download is required before retrying.
      const status = await backend.status().catch(() => ({ release: null }))
      cancelPlan()
      set({ busy: "", release: status.release, error: String(e) })
    }
  }
  function installationPackage(plan: UpdatePlan) {
    if (view.busy) throw "An update operation is already in progress."
    const item = selectedPackage(view)
    if (plan !== view.plan || !item || !view.release || packageId(view.release, item) !== plan.id ||
        !canApply(view))
      throw "Check for updates again before downloading or opening this package."
    return item
  }
  async function preflight(plan: UpdatePlan) {
    const item = installationPackage(plan)
    try {
      await backend.preflight(item.name, item.sha256)
      installationPackage(plan)
    } catch (error) {
      if (view.plan === plan) set({ error: String(error) })
      throw error
    }
  }
  async function prepareQuit(plan = view.plan) {
    if (!plan) return
    const item = installationPackage(plan)
    // Never restart into a loop after an interrupted installation.
    pause(plan.version)
    set({ busy: "installing", error: "" })
    try {
      await backend.installOnQuit(item.name, item.sha256, plan.restart)
      set({ busy: "", plan: null })
    } catch (error) {
      const status = await backend.status().catch(() => ({ release: null }))
      set({ busy: "", release: status.release, plan: null, error: String(error) })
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
    preflight,
    prepareQuit,
    apply: (method: InstallOption) => apply(method),
    plannedUpdate: () => view.plan,
    cancelPlan,
    onRestart(handler: () => void) {
      requestRestart = handler
      return () => {
        if (requestRestart === handler) requestRestart = undefined
      }
    },
    dismissOutcome() {
      set({ outcome: null })
    },
    setPreview(preview: boolean) {
      if (!view.automatic || view.busy || view.plan || preview === view.prefs.preview) return
      retryAfter = 0
      // A stable-channel preference must not authorize unattended prereleases.
      save({ preview, offered: "", last: 0, autoApply: false })
      set({ release: null, upToDate: false, error: "" })
      if (view.prefs.checks) return check(true)
    },
    skipVersion() {
      if (!view.release || view.busy || view.plan) return
      const version = view.release.version
      if (view.prefs.skipped === version) {
        save({ skipped: "", remindAt: 0 })
      } else {
        save({ skipped: version })
        set({ dialog: false })
      }
    },
    setMethod(method: string) {
      if (!view.canInstall || !view.automatic || !validOption(method) || view.busy === "installing") return
      if (view.plan?.automatic) cancelPlan()
      save({ method })
    },
    setAutoApply(autoApply: boolean) {
      if (!view.canInstall || !view.automatic || view.busy === "installing") return
      if (!autoApply && view.plan?.automatic) cancelPlan()
      save({ autoApply })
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
        cancelPlan()
        set({ error: "" })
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
      if (downloads && view.release?.version !== view.prefs.pausedVersion && view.release?.version !== view.prefs.skipped) void download(true)
    },
  }
}
