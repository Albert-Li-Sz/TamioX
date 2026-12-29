import assert from "node:assert/strict"
import { test } from "node:test"
import { createUpdateCenter, selectedPackage } from "../src/updateState.ts"

function fixture(preferences = {}, overrides = {}) {
  let time = Date.UTC(2026, 10, 15)
  let disk = JSON.stringify(preferences)
  const storage = {
    getItem: () => disk,
    setItem: (_, value) => {
      disk = value
    },
  }
  const calls = []
  const release = {
    version: "0.10.0",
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
    ...overrides,
  }
  const restart = () => createUpdateCenter(backend, storage, () => time)
  return {
    center: restart(),
    restart,
    calls,
    release,
    backend,
    advance: (ms) => {
      time += ms
    },
    disk: () => JSON.parse(disk),
  }
}

test("background operations require opt-in and an eligible build", async () => {
  const { center, calls } = fixture()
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

test("only check once per day across restarts, keeping a hint but no executable data", async () => {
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
  advance(86_399_999)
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

test("re-enabling daily checks alone does not restart automatic downloads", async () => {
  const { center, calls } = fixture({ checks: true, downloads: true })
  await center.start()
  center.setChecks(false)
  center.setChecks(true)
  await center.check(true)
  assert.equal(center.snapshot().prefs.downloads, false)
  assert.deepEqual(calls, ["check"])
})
