// Run from the repository root after npm ci and cargo fetch --locked
// --manifest-path src-tauri/Cargo.toml. Generation itself is offline.
import { execFileSync } from "node:child_process"
import { existsSync, readFileSync, readdirSync, writeFileSync } from "node:fs"
import { homedir } from "node:os"
import { join } from "node:path"

const destination = "src/licenses/third-party.txt"
const read = (path) => readFileSync(path, "utf8").replaceAll(/\r\n?/g, "\n")
const notices = new Map()

// Only share notices whose text, including all attributions, is identical.
function add(source, text) {
  const body = text?.replaceAll(/[ \t]+$/gm, "").replace(/^\n+|\n+$/g, "")
  if (!body) throw new Error(`Missing notice for ${source}`)
  if (!notices.has(body)) notices.set(body, [])
  notices.get(body).push(source)
}

function collect(directory, label) {
  const files = readdirSync(directory)
    .filter((file) => /^(licen[sc]e|copyright|notice|copying)([._-]|$)/i.test(file))
    .sort()
  if (!files.length) throw new Error(`No notice files for ${label}`)
  for (const file of files) add(`${label} / ${file}`, read(join(directory, file)))
}

add(
  "Simple Icons · CC0 · system badges",
  `The SVGs in public/os come from Tamio v0.3.3, which identifies the badges
as Simple Icons (CC0) in Servers/OSLogo.swift.
https://github.com/missuo/tamio/tree/v0.3.3/Foundation/MachineStatusView/Sources/MachineStatusView/Resources/OSIcons.xcassets
https://simpleicons.org/
https://creativecommons.org/publicdomain/zero/1.0/

Original Tamio application credit from Application/Tamio/Mac/Mac.swift
Copyright © 2026 MOE AI LLC
Based on Rayon
© 2022 Lakr Aream
© 2026 mizorewww and catussh contributors

See the separate Tamio, terminal theme and menu bar animation notices in About.`,
)
add("Tamio v0.3.3 · MIT license", read("src/licenses/Tamio-LICENSE.txt"))

const npm = JSON.parse(read("package-lock.json")).packages
for (const [path, pkg] of Object.entries(npm)) {
  if (!path || pkg.dev || pkg.optional) continue
  const { name, version, module } = JSON.parse(read(join(path, "package.json")))
  if (version !== pkg.version) throw new Error(`Run npm ci to install ${name} ${pkg.version}`)
  const label = `npm · ${name} ${version}`
  if (name === "gsap") {
    // GSAP publishes its standard no-charge license as package metadata and a
    // web document instead of a LICENSE file in the npm tarball.
    add(`${label} / package.json license`, pkg.license + "\nhttps://gsap.com/standard-license/")
  } else {
    collect(path, label)
  }
  if (name === "@xterm/xterm") {
    // The stylesheet credits the original VT100 implementation separately.
    const css = read(join(path, "css/xterm.css"))
    add(`${label} / css/xterm.css`, css.match(/^\/\*\*[\s\S]+?\*\//)?.[0])
  }
  // These modules ship inside the compiled addons, outside npm's dependency graph.
  if (name.startsWith("@xterm/")) {
    const { sources, sourcesContent } = JSON.parse(read(join(path, module + ".map")))
    const embedded = sources
      .filter((file) => /\/(node_modules|third-party)\//.test(file))
      .map((file) => file.replace(/^(\.\.\/)+(node_modules\/)?/, ""))
    if (embedded.length) add(`${label} / embedded sources in ${module}.map`, embedded.join("\n"))
    for (const [index, file] of sources.entries()) {
      if (!file.endsWith("/vs/base/common/errors.ts") && !file.endsWith("/Base64Decoder.wasm.js")) continue
      const source = file.replace(/^(\.\.\/)+(node_modules\/)?/, "")
      add(`${label} / ${source}`, sourcesContent[index]?.match(/\/\*[\s\S]*?\*\//)?.[0])
    }
  }
  if (name === "@xterm/addon-unicode-graphemes") {
    const credits = read(join(path, "README.md"))
      .split("\n")
      .find((line) => line.includes("unicode-properties"))
    add(`${label} / README.md`, credits)
  }
}

// Keep target-specific direct dependencies for all desktop platforms. The lock
// file also contains build tools, test helpers and alternate dependency versions.
const manifest = JSON.parse(
  execFileSync("cargo", [
    "metadata",
    "--manifest-path",
    "src-tauri/Cargo.toml",
    "--frozen",
    "--no-deps",
    "--format-version",
    "1",
  ]),
).packages[0]
const packages = read("src-tauri/Cargo.lock").split("[[package]]").slice(1)
const root = packages.find((entry) => entry.startsWith(`\nname = "${manifest.name}"\n`))
const direct = new Map(Array.from(root.matchAll(/^\s+"([^"]+)",?$/gm), ([, dep]) => dep.split(" ")))
const sources = join(process.env.CARGO_HOME || join(homedir(), ".cargo"), "registry", "src")
const registries = readdirSync(sources)
  .filter((name) => name.startsWith("index.crates.io-"))
  .sort()

function crate(name) {
  const selected = direct.get(name)
  const versions = packages
    .filter((entry) => entry.startsWith(`\nname = "${name}"\n`))
    .map((entry) => entry.match(/^version = "([^"]+)"/m)[1])
    .filter((version) => !selected || selected === version)
  if (versions.length !== 1) throw new Error(`Check the locked version of ${name}`)
  const version = versions[0]
  const directory = registries
    .map((registry) => join(sources, registry, `${name}-${version}`))
    .find(existsSync)
  if (!directory) throw new Error(`Missing cached crate ${name} ${version}. Run cargo fetch first.`)
  return { version, directory, label: `crates.io · ${name} ${version}` }
}

const runtime = manifest.dependencies.filter((dep) => !dep.kind && !dep.optional).map((dep) => dep.name)
const bindings = [
  "libsqlite3-sys",
  "libssh2-sys",
  "libz-sys",
  "openssl-sys",
  "tauri-plugin-fs",
  "tauri-runtime",
  "tauri-runtime-wry",
  "tauri-utils",
]
for (const name of new Set([...runtime, ...bindings].sort())) {
  const { directory, label } = crate(name)
  if (name === "nfs") {
    // nfs 0.1.0 declares Apache-2.0 in Cargo.toml but does not include a
    // standalone notice file in the published crate archive.
    add(`${label} / Cargo.toml license`, "Apache-2.0\nhttps://crates.io/crates/nfs/0.1.0")
  } else {
    collect(directory, label)
  }
}

// The native sources carry notices distinct from those of their Rust wrappers.
function native(name, library, file, version, excerpt) {
  const { directory, label } = crate(name)
  const text = read(join(directory, file))
  add(`${library} ${version} · ${label} / ${file}`, excerpt ? text.match(excerpt)?.[0] : text)
}

function define(name, path, symbol) {
  const header = read(join(crate(name).directory, path))
  return header.match(new RegExp(`^#define ${symbol}\\s+"([^"]+)"`, "m"))[1]
}

const ssh = define("libssh2-sys", "libssh2/include/libssh2.h", "LIBSSH2_VERSION")
native("libssh2-sys", "libssh2", "libssh2/COPYING", ssh)
native("libssh2-sys", "libssh2", "libssh2/src/agent.c", ssh, /\/\* Code to talk to OpenSSH[\s\S]+?\*\//)
for (const file of ["bcrypt_pbkdf", "blowfish", "chacha", "cipher-chachapoly", "poly1305"]) {
  native("libssh2-sys", "libssh2", `libssh2/src/${file}.c`, ssh, /\/\*\n[\s\S]+?\*\//)
}
native("openssl-src", "OpenSSL", "openssl/LICENSE.txt", crate("openssl-src").version.split("+")[1])
const sqlite = define("libsqlite3-sys", "sqlite3/sqlite3.h", "SQLITE_VERSION")
native(
  "libsqlite3-sys",
  "SQLite",
  "sqlite3/sqlite3.h",
  sqlite,
  /\*\* 2001-09-15[\s\S]+?never taking more than you give\./,
)
const zlib = define("libz-sys", "src/zlib/zlib.h", "ZLIB_VERSION")
native("libz-sys", "zlib (when linked from source)", "src/zlib/LICENSE", zlib)

const content =
  [
    `TamioX third-party notices

This file covers the system badges, browser runtime packages, direct Rust
dependencies, selected native bindings and bundled C libraries. Components
vary by platform. Identical notices are listed once with their sources.

Generated by scripts/third-party-notices.mjs.`,
    ...Array.from(notices, ([body, labels]) => `${labels.join("\n")}\n\n${body}`),
  ].join("\n\n" + "=".repeat(40) + "\n\n") + "\n"

if (process.argv.includes("--check")) {
  if (read(destination) !== content)
    throw new Error("Run node scripts/third-party-notices.mjs to update notices")
} else {
  writeFileSync(destination, content)
}
