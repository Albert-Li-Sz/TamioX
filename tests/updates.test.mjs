import assert from "node:assert/strict"
import { test } from "node:test"
import { canApply, createUpdateCenter, relativeCheckTime, reminderPending, selectedPackage } from "../src/updateState.ts"

function fixture(preferences = {}, overrides = {}) {
  let time = Date.UTC(2026, 10, 15)
  let disk = preferences === null ? null : JSON.stringify(preferences)
  const storage = {
    getItem: () => disk,
    setItem: (_, value) => {
      disk = value
    },
  }
  const calls = []
  const release = {
    version: "0.10.0",
    signed: false,
    notes: "Synthetic test release",
    packages: ["deb", "appimage"].map((format) => ({
      format,
      name: "package." + format,
      size: 40,
      ready: false,
      sha256: "0".repeat(64),
    })),
  }
  const backend = {
    status: async () => ({ current: "0.9.9", automatic: true, release: null }),
    check: async () => {
      calls.push("check")
      return release
    },
    download: async (name, progress) => {
      calls.push("download " + name)
      progress(40)
    },
    open: async (name, reveal) => {
      calls.push("open " + name + " " + reveal)
    },
    cancel: async () => calls.push("cancel"),
    installOnQuit: async (name) => calls.push("install " + name),
    ...overrides,
  }
  const restart = () => createUpdateCenter(backend, storage, () => time)
  return {
    center: restart(),
    restart,
    calls,
    release,
    backend,
    storage,
    advance: (ms) => {
      time += ms
    },
    disk: () => JSON.parse(disk),
  }
}

test("fresh release installs check every 12 hours by default but never download without consent", async () => {
  for (const saved of [null, {}]) {
    const { center, calls } = fixture(saved)
    await center.check(true)
    await center.check(true)
    assert.equal(center.snapshot().prefs.downloads, false)
    assert.deepEqual(calls, ["check"])
  }
})

test("background checks respect opt-out and require an eligible build", async () => {
  const { center, calls } = fixture({ checks: false, downloads: true })
  await center.check(true)
  await center.open(false)
  assert.deepEqual(calls, [])
  await center.check()
  await center.open(false)
  assert.deepEqual(calls, ["check"])
  const dev = fixture(
    { checks: true, downloads: true },
    {
      status: async () => ({ current: "0.9.9", automatic: false, release: null }),
    },
  )
  await dev.center.check(true)
  dev.center.setDownloads(true)
  assert.deepEqual(dev.calls, [])
  await dev.center.check()
  assert.deepEqual(dev.calls, ["check"])
})

test("only check once per 12 hours across restarts, keeping a hint but no executable data", async () => {
  const { center, calls, restart, advance, disk } = fixture({ checks: true })
  await Promise.all([center.check(true), center.check(true)])
  assert.deepEqual(calls, ["check"])
  assert.equal(disk().offered, "0.10.0")
  assert.equal(JSON.stringify(disk()).includes("package."), false)
  const resumed = restart()
  await resumed.check(true)
  await resumed.open(false)
  await resumed.download()
  assert.equal(resumed.snapshot().release, null)
  advance(43_199_999)
  await resumed.check(true)
  assert.deepEqual(calls, ["check"])
  advance(1)
  await resumed.check(true)
  await resumed.check()
  assert.deepEqual(calls, ["check", "check", "check"])
})

test("background downloads use the selected format and never open an installer", async () => {
  const { center, calls, advance } = fixture({ checks: true, downloads: true, format: "appimage" })
  await center.check(true)
  assert.deepEqual(calls, ["check", "download package.appimage"])
  assert.equal(selectedPackage(center.snapshot()).ready, true)
  assert.equal(center.snapshot().received, 40)
  await center.download()
  center.choose("deb")
  await center.open(true)
  assert.equal(selectedPackage(center.snapshot()).ready, false)
  assert.deepEqual(calls, ["check", "download package.appimage"])
  await center.download()
  await center.open(true)
  assert.deepEqual(calls.slice(-2), ["download package.deb", "open package.deb true"])
  center.setChecks(false)
  advance(86_400_000)
  await center.check(true)
  await center.check()
  assert.equal(calls.length, 5)
  assert.equal(calls.at(-1), "check")
})

test("disabling downloads during a check prevents the pending automatic download", async () => {
  const { center, backend, release, calls } = fixture({ checks: true, downloads: true })
  const response = Promise.withResolvers()
  backend.check = () => response.promise
  await center.start()
  const pending = center.check(true)
  await Promise.resolve()
  assert.equal(center.snapshot().busy, "checking")
  center.setDownloads(false)
  response.resolve(release)
  await pending
  assert.deepEqual(calls, [])
  assert.equal(selectedPackage(center.snapshot()).ready, false)
})

test("cancelling an in-flight download neither opens it nor marks it ready", async () => {
  const response = Promise.withResolvers()
  const { center, calls } = fixture(
    {},
    {
      download: (_, progress) => {
        progress(7)
        return response.promise
      },
      cancel: async () => response.reject("Download cancelled."),
    },
  )
  await center.check()
  const pending = center.download()
  assert.equal(center.snapshot().received, 7)
  await center.open(false)
  await center.check()
  center.choose("appimage")
  await center.cancel()
  await pending
  assert.equal(center.snapshot().error, "Download cancelled.")
  assert.equal(center.snapshot().busy, "")
  assert.equal(selectedPackage(center.snapshot()).ready, false)
  assert.equal(selectedPackage(center.snapshot()).format, "deb")
  assert.deepEqual(calls, ["check"])
})

test("failed verification resets readiness and a fresh check clears an obsolete offer", async () => {
  const { center, backend, release, disk } = fixture()
  await center.check()
  await center.download()
  backend.open = async () => {
    throw new Error("damaged")
  }
  backend.status = async () => ({ current: "0.9.9", automatic: true, release })
  await center.open(false)
  assert.equal(selectedPackage(center.snapshot()).ready, false)
  assert.match(center.snapshot().error, /damaged/)
  backend.check = async () => null
  await center.check()
  assert.equal(center.snapshot().upToDate, true)
  assert.equal(center.snapshot().error, "")
  assert.equal(disk().offered, "")
})

test("background errors back off, manual checks remain possible and app upgrades clear stale hints", async () => {
  let attempts = 0
  const { center, advance, disk, restart, backend } = fixture(
    { checks: true },
    {
      check: async () => {
        attempts++
        throw new Error("offline")
      },
    },
  )
  await center.check(true)
  await center.check(true)
  assert.equal(attempts, 1)
  assert.equal(disk().last, 0)
  await center.check()
  assert.equal(attempts, 2)
  advance(3_600_000)
  await center.check(true)
  assert.equal(attempts, 3)
  backend.check = async () => ({ version: "0.10.0", notes: "", packages: [] })
  await center.check()
  assert.equal(disk().offered, "0.10.0")
  backend.status = async () => ({ current: "0.10.0", automatic: true, release: null })
  const upgraded = restart()
  await upgraded.start()
  assert.equal(upgraded.snapshot().prefs.offered, "")
  assert.equal(upgraded.snapshot().prefs.last, 0)
})

test("a failed refresh invalidates an old offer until native metadata is available again", async () => {
  const { center, backend, calls } = fixture()
  await center.check()
  await center.download()
  assert.equal(selectedPackage(center.snapshot()).ready, true)
  backend.check = async () => {
    throw new Error("invalid metadata")
  }
  await center.check()
  assert.equal(center.snapshot().release, null)
  await center.open(false)
  assert.deepEqual(calls, ["check", "download package.deb"])
})

test("disabling checks pauses downloads and preserves the user's choice across restart", async () => {
  const { center, calls, restart, disk } = fixture({ checks: true, downloads: true })
  await center.start()
  center.setChecks(false)
  center.setDownloads(false)
  const resumed = restart()
  await resumed.check(true)
  assert.equal(disk().downloads, true)
  assert.deepEqual(calls, [])
  resumed.setChecks(true)
  await resumed.check(true)
  assert.equal(resumed.snapshot().prefs.downloads, true)
  assert.deepEqual(calls, ["check", "download package.deb"])
})

test("menu and sidebar open the independent dialog and recheck even with a cached offer", async () => {
  const { center, calls, backend } = fixture()
  await center.check(true)
  assert.equal(center.snapshot().dialog, false)
  await center.showDialog(true)
  assert.equal(center.snapshot().dialog, true)
  assert.deepEqual(calls, ["check", "check"])
  center.closeDialog()
  backend.check = async () => { throw new Error("offline") }
  await center.showDialog(true)
  assert.equal(center.snapshot().dialog, true)
  assert.match(center.snapshot().error, /offline/)
})

test("a failed package preference save remains visible until a successful save", async () => {
  const { center, storage, disk } = fixture()
  await center.check()
  const write = storage.setItem
  storage.setItem = () => { throw new Error("no storage") }
  center.choose("appimage")
  assert.equal(selectedPackage(center.snapshot()).format, "appimage")
  assert.equal(center.snapshot().error, "Update preferences could not be saved.")
  assert.equal(disk().format, "")
  await center.download()
  assert.equal(center.snapshot().error, "Update preferences could not be saved.")
  storage.setItem = write
  center.choose("deb")
  assert.equal(center.snapshot().error, "")
  assert.equal(disk().format, "deb")
})

test("relative check times cover recent and older dates in both languages", () => {
  const now = Date.UTC(2026, 1, 16)
  assert.equal(relativeCheckTime(now, "en", now), "now")
  assert.equal(relativeCheckTime(now - 180_000, "en", now), "3 minutes ago")
  assert.equal(relativeCheckTime(now - 7_200_000, "zh-CN", now), "2小时前")
  assert.equal(relativeCheckTime(now - 86_400_000, "en", now), "yesterday")
})

function macRelease() {
  const state = installer()
  const [archive, dmg] = state.release.packages
  Object.assign(archive, { name: "package.tar.gz", format: "tar.gz", ready: true })
  Object.assign(dmg, { name: "package.dmg", format: "dmg", ready: true, canInstall: false })
  return state
}

test("switching between a Mac archive and a manual DMG never opens an archive or installs a DMG", async () => {
  const { center, calls, restart } = macRelease()
  await center.check()
  assert.equal(canApply(center.snapshot()), true)
  await center.open(false)
  center.choose("dmg")
  assert.equal(canApply(center.snapshot()), false)
  await center.open(false)
  assert.equal(restart().snapshot().prefs.format, "dmg")
  center.choose("tar.gz")
  assert.equal(canApply(center.snapshot()), true)
  assert.deepEqual(calls, ["check", "open package.dmg false"])
})

test("skip survives restart, stops background work and can be undone from a manual check", async () => {
  const { center, restart, calls, advance, release } = installer({ method: "quit", autoApply: true })
  await center.showDialog(true)
  center.skipVersion()
  assert.equal(center.snapshot().dialog, false)
  center.setDownloads(true)
  advance(43_200_000)
  const resumed = restart()
  await resumed.check(true)
  assert.equal(reminderPending(resumed.snapshot()), true)
  await resumed.showDialog(true)
  assert.equal(resumed.snapshot().release.version, release.version)
  assert.deepEqual(calls, ["check", "check", "check"])
  resumed.skipVersion()
  assert.equal(reminderPending(resumed.snapshot()), false)
  resumed.skipVersion()
  release.version = "0.10.1"
  await resumed.check()
  assert.equal(reminderPending(resumed.snapshot()), false)
  assert.equal(resumed.plannedUpdate().version, release.version)
})

test("changing channels refreshes metadata without inheriting automatic installation consent", async () => {
  const { center, restart, backend, release, disk } = installer({ method: "restart", autoApply: true })
  const channels = []
  backend.check = async (preview) => {
    channels.push(preview)
    return { ...release, version: preview ? "0.11.0-beta.1" : "0.10.0" }
  }
  await center.check()
  await center.setPreview(true)
  assert.equal(disk().autoApply, false)
  assert.equal(center.snapshot().release.version, "0.11.0-beta.1")
  center.skipVersion()
  const resumed = restart()
  await resumed.check()
  assert.equal(reminderPending(resumed.snapshot()), true)
  await resumed.setPreview(false)
  assert.equal(reminderPending(resumed.snapshot()), false)
  assert.deepEqual(channels, [false, true, true, false])
})

test("quit installs only a ready, signed Mac update after a separate one-time choice", async () => {
  for (const invalid of [{ signed: false }, { packages: [{ format: "dmg", ready: true, canInstall: true }] }, { packages: [] }]) {
    const { center, calls, release } = macRelease()
    Object.assign(release, invalid)
    await center.check()
    center.apply("quit")
    await center.prepareQuit()
    assert.deepEqual(calls, ["check"])
  }
  const { center, calls, disk } = macRelease()
  await center.check()
  await center.prepareQuit()
  assert.deepEqual(calls, ["check"])
  center.apply("quit")
  assert.equal(disk().installOnQuit, undefined)
  await center.prepareQuit()
  await center.prepareQuit()
  assert.deepEqual(calls, ["check", "install package.tar.gz"])
})

test("preflight checks the approved package again after a slow disk check", async () => {
  const { center, backend, calls, release } = macRelease()
  await center.check()
  center.apply("quit")
  backend.preflight = async (name, hash) => {
    assert.equal(name, "package.tar.gz")
    assert.equal(hash, release.packages[0].sha256)
    release.packages[0].sha256 = "2".repeat(64)
  }
  await assert.rejects(center.preflight(center.plannedUpdate()), /Check for updates again/)
  assert.match(center.snapshot().error, /Check for updates again/)
  assert.deepEqual(calls, ["check"])
})

test("refresh cannot transfer installation consent to a changed update", async () => {
  const { center, calls, release, backend } = macRelease()
  await center.check()
  center.apply("quit")
  backend.check = async () => ({
    ...release, packages: [{ ...release.packages[0], sha256: "1".repeat(64) }],
  })
  await center.check()
  assert.equal(center.plannedUpdate(), null)
  await center.prepareQuit()
  assert.deepEqual(calls, ["check"])
})

test("failed installation reports the error and permits quitting again without retrying", async () => {
  const { center, backend } = macRelease()
  await center.check()
  center.apply("quit")
  backend.installOnQuit = async () => { throw new Error("changed") }
  await assert.rejects(center.prepareQuit(), /changed/)
  assert.match(center.snapshot().error, /changed/)
  assert.equal(center.plannedUpdate(), null)
  await center.prepareQuit()
})

function installer(options = {}, overrides = {}) {
  const state = fixture(options, {
    status: async () => ({ current: "0.9.9", automatic: true, canInstall: true, release: null }),
    ...overrides,
  })
  state.release.signed = true
  for (const item of state.release.packages) item.canInstall = true
  return state
}

test("the old check and download preferences never grant install or restart consent", async () => {
  for (const options of [{}, { installOnQuit: true }, { method: "bad", autoApply: true }]) {
    const { center, calls, disk } = installer({ downloads: true, checks: true, format: "appimage", ...options })
    await center.check(true)
    assert.equal(center.plannedUpdate(), null)
    assert.equal(center.snapshot().prefs.method, "quit")
    assert.equal(center.snapshot().prefs.autoApply, false)
    assert.equal(disk().format, "appimage")
    await center.prepareQuit()
    assert.deepEqual(calls, ["check", "download package.appimage"])
  }
})

test("explicit immediate install calls the quit coordinator before passing a verified package to native", async () => {
  const { center, calls, release, backend } = installer()
  const item = release.packages[0]
  let planned
  const detach = center.onRestart(() => {
    planned = center.plannedUpdate()
    calls.push("coordinating")
  })
  backend.installOnQuit = async (...args) => calls.push(args)
  await center.showDialog(true)
  center.apply("restart")
  assert.equal(center.plannedUpdate(), null)
  await center.download()
  center.apply("restart")
  assert.equal(planned.version, release.version)
  assert.equal(planned.restart, true)
  assert.equal(planned.automatic, false)
  assert.equal(center.snapshot().dialog, false)
  assert.deepEqual(calls, ["check", "download package.deb", "coordinating"])
  await center.prepareQuit(planned)
  assert.deepEqual(calls.at(-1), [item.name, item.sha256, true])
  assert.equal(center.plannedUpdate(), null)
  await assert.rejects(center.prepareQuit(planned), /Check for updates again/)
  detach()
})

test("a verified automatic download can schedule a single update on quit without restarting", async () => {
  const { center, calls, disk, restart, backend } = installer({ downloads: true, checks: true })
  await center.start()
  center.setMethod("quit")
  center.setAutoApply(true)
  const next = restart()
  backend.installOnQuit = async (...args) => calls.push(args)
  await next.check(true)
  const pending = next.plannedUpdate()
  assert.ok(pending.automatic)
  assert.equal(pending.restart, false)
  assert.equal(disk().autoApply, true)
  assert.equal(JSON.stringify(disk()).includes("package."), false)
  assert.deepEqual(calls, ["check", "download package.deb"])
  await next.prepareQuit(pending)
  await next.prepareQuit()
  assert.deepEqual(calls.slice(2), [["package.deb", "0".repeat(64), false]])
})

test("opting out while downloading, or cancelling a scheduled install, wins over the saved choice", async () => {
  const result = Promise.withResolvers()
  const { center, release } = installer({ autoApply: true, method: "quit" }, { download: () => result.promise })
  await center.check()
  const downloading = center.download()
  center.setAutoApply(false)
  result.resolve()
  await downloading
  assert.equal(center.plannedUpdate(), null)
  center.setAutoApply(true)
  release.packages[0].ready = true
  center.setDownloads(true)
  await center.check()
  const previous = center.plannedUpdate()
  assert.equal(previous.automatic, true)
  center.cancelPlan()
  await center.check()
  assert.equal(center.plannedUpdate(), null)
  center.apply("quit")
  await assert.rejects(center.prepareQuit(previous), /Check for updates again/)
  assert.equal(center.plannedUpdate().automatic, false)
  center.choose("appimage")
  assert.equal(center.plannedUpdate(), null)
})

test("cancellation arriving after file publication prevents automatic installation", async () => {
  const result = Promise.withResolvers()
  const { center } = installer({ autoApply: true, method: "quit" }, {
    download: () => result.promise,
    cancel: async () => result.resolve(),
  })
  await center.check()
  const pending = center.download()
  await center.cancel()
  await pending
  assert.equal(center.plannedUpdate(), null)
  assert.ok(canApply(center.snapshot()))
})

test("deferral suppresses the sidebar for one day without repeatedly hiding the same offer", async () => {
  const { center, restart, release, advance } = installer({ downloads: true, method: "later", autoApply: true })
  await center.check(true)
  assert.equal(center.plannedUpdate(), null)
  assert.ok(reminderPending(center.snapshot()))
  release.packages[0].ready = true
  const resumed = restart()
  advance(86_399_999)
  await resumed.check(true)
  assert.ok(reminderPending(resumed.snapshot()))
  advance(1)
  await resumed.check(true)
  assert.equal(reminderPending(resumed.snapshot()), false)
  assert.equal(resumed.plannedUpdate(), null)
  assert.equal(selectedPackage(resumed.snapshot()).ready, true)
  resumed.apply("later")
  assert.ok(reminderPending(resumed.snapshot()))
  release.version = "0.11.0"
  resumed.setAutoApply(false)
  await resumed.check()
  assert.equal(reminderPending(resumed.snapshot()), false)
})

test("automatic restart requires a capable build and package, a verified manifest, and a live handler", async () => {
  for (const variant of ["dev", "unavailable", "manual", "unsigned", "dmg", "tar.gz", "noHandler", "ok"]) {
    const { center, backend, release, calls } = installer({ method: "restart", autoApply: true })
    const item = release.packages[0]
    if (variant === "unsigned") release.signed = false
    if (variant === "manual") item.canInstall = false
    if (variant === "dmg" || variant === "tar.gz") item.format = variant
    if (variant === "dev" || variant === "unavailable") {
      backend.status = async () => ({
        current: "0.9.9", automatic: variant !== "dev", canInstall: variant !== "unavailable", release: null,
      })
    }
    if (variant !== "noHandler") center.onRestart(() => calls.push("coordinating"))
    await center.check()
    await center.download()
    const installable = variant === "ok" || variant === "tar.gz"
    assert.equal(calls.includes("coordinating"), installable, variant)
    assert.equal(!!center.plannedUpdate(), installable, variant)
    if (variant === "noHandler") assert.match(center.snapshot().error, /not ready to restart/)
  }
})

test("changed package invalidates a queued quit even if automatic installation is enabled", async () => {
  const { center, backend, release } = installer({ downloads: true, method: "quit", autoApply: true })
  await center.check()
  const original = center.plannedUpdate()
  backend.check = async () => ({
    ...release, packages: [{ ...release.packages[0], ready: true, sha256: "1".repeat(64) }],
  })
  await center.check()
  assert.equal(center.plannedUpdate(), null)
  await assert.rejects(center.prepareQuit(original))
  await center.check()
  assert.equal(center.plannedUpdate(), null)
})

test("an installer failure is surfaced without automatically retrying the same version", async () => {
  for (const state of ["cancelled", "failed", "unknown", "rebootRequired", "restartFailed"]) {
    const outcome = { version: "0.10.0", state }
    const { center, release } = installer({ autoApply: true, method: "quit", downloads: true }, {
      status: async () => ({ current: "0.9.9", automatic: true, canInstall: true, release: null, outcome }),
    })
    release.packages[0].ready = true
    await center.check(true)
    assert.deepEqual(center.snapshot().outcome, outcome)
    assert.equal(center.plannedUpdate(), null)
    center.dismissOutcome()
    assert.equal(center.snapshot().outcome, null)
    center.apply("quit")
    assert.equal(center.plannedUpdate().automatic, false)
  }
})

test("failure to persist an installation preference leaves automatic installation off", async () => {
  const { center, storage } = installer()
  await center.start()
  storage.setItem = () => { throw new Error("read only") }
  center.setAutoApply(true)
  assert.equal(center.snapshot().prefs.autoApply, false)
  assert.match(center.snapshot().error, /could not be saved/)
})

test("cancelling a background download leaves the same version available for an explicit retry", async () => {
  const result = Promise.withResolvers()
  const started = Promise.withResolvers()
  const { center, backend, calls } = installer({ downloads: true, autoApply: true, method: "quit" }, {
    download: () => { started.resolve(); return result.promise },
    cancel: async () => result.reject("Download cancelled."),
  })
  const pending = center.check(true)
  await started.promise
  await center.cancel()
  await pending
  backend.download = async () => calls.push("download")
  await center.check()
  assert.deepEqual(calls, ["check", "check"])
  await center.download()
  assert.equal(calls.at(-1), "download")
  assert.equal(center.plannedUpdate(), null)
  center.apply("quit")
  assert.equal(center.plannedUpdate().restart, false)
})

test("pausing background downloads during a transfer does not auto-install the completed file", async () => {
  const result = Promise.withResolvers()
  const started = Promise.withResolvers()
  const { center } = installer({ downloads: true, autoApply: true, method: "quit" }, {
    download: () => { started.resolve(); return result.promise },
  })
  const pending = center.check(true)
  await started.promise
  center.setDownloads(false)
  result.resolve()
  await pending
  assert.equal(center.plannedUpdate(), null)
  assert.equal(selectedPackage(center.snapshot()).ready, true)
})
