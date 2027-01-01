// Cargo.lock includes transitive optional dependencies even when none of
// our targets enable them. Keep those advisories visible and fail the build
// for vulnerabilities reachable via normal, build or test dependencies.
import { execFileSync, spawnSync } from "node:child_process"

export function checkReport(report, tree, status, log = console.log) {
  const active = new Set()
  for (const line of tree.trim().split(/\r?\n/)) {
    const match = /^(\S+) v(\S+)(?: |$)/.exec(line)
    if (!match) throw new Error("Unexpected cargo tree output: " + line)
    active.add(match[1] + "@" + match[2])
  }
  const { list, count, found } = report.vulnerabilities
  if (!Array.isArray(list) || count !== list.length || found !== (count > 0) || status !== Number(found)) {
    throw new Error("Incomplete or inconsistent cargo-audit result")
  }

  function describe({ advisory, package: pkg }, kind) {
    if (!pkg.name || !pkg.version) throw new Error("Missing audited package identity")
    const key = pkg.name + "@" + pkg.version
    const enabled = active.has(key)
    const title = advisory ? advisory.id + " " + advisory.title : ""
    log([kind, enabled ? "in tree" : "lockfile only", key, title].join(" | "))
    return enabled
  }

  for (const [kind, entries] of Object.entries(report.warnings)) {
    for (const entry of entries) describe(entry, kind)
  }
  const blocking = list.filter((v) => describe(v, "vulnerability")).length
  log("Vulnerabilities in dependency tree: " + blocking + ". Lockfile only: " + (count - blocking) + ".")
  return blocking
}

if (import.meta.main) {
  const tree = execFileSync("cargo", [
    "tree", "--locked", "--manifest-path", "src-tauri/Cargo.toml",
    "--target", "all", "--all-features", "--prefix", "none", "--format", "{p}", "--color", "never",
  ], { encoding: "utf8" })
  const result = spawnSync("cargo", ["audit", "--file", "src-tauri/Cargo.lock", "--json"], {
    encoding: "utf8", stdio: ["ignore", "pipe", "inherit"],
  })
  if (result.error) throw result.error
  if (checkReport(JSON.parse(result.stdout), tree, result.status)) process.exitCode = 1
}
