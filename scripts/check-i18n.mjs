import { readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"

// Decode only quoted tokens. Checking a translation must never execute source code.
function unquote(token) {
  const escapes = { n: "\n", r: "\r", t: "\t", b: "\b", f: "\f", v: "\v", 0: "\0", "\n": "" }
  return token.slice(1, -1).replaceAll(/\r\n?/g, "\n").replace(
    /\\(u\{[\da-fA-F]+\}|u[\da-fA-F]{4}|x[\da-fA-F]{2}|[\s\S])/g,
    (_, code) => code.length > 1
      ? String.fromCodePoint(parseInt(code.slice(1).replace(/[{}]/g, ""), 16))
      : escapes[code] ?? code,
  )
}

// Only inspect values that can directly reach t(). In a conditional such as
// t(state === "open" ? "Close" : label("item")), only "Close" is a static key.
function collectKeys(args, keys) {
  for (const [i, arg] of args.entries()) {
    if (i && !["?", ":", "||", "??", "&&"].includes(args[i - 1])) continue
    if (i + 1 < args.length && ![":", ","].includes(args[i + 1])) continue
    if (Array.isArray(arg)) collectKeys(arg, keys)
    else if (arg?.key?.trim()) keys.push(arg)
  }
}

export function staticKeys(source) {
  const tokens = /\/\/[^\r\n]*|\/\*[\s\S]*?\*\/|"(?:\\[\s\S]|[^"\\\n\r])*"|'(?:\\[\s\S]|[^'\\\n\r])*'|[\w$]+|\?\.|\?\?|\|\||&&|=>|\S/g
  const template = /(?:\\[\s\S]|[^`\\$]|\$(?!\{))*(`|\$\{)/y
  const regexp = /(?:\\.|[^/\\[\r\n]|\[(?:\\.|[^\]\\\r\n])*\])+\/[a-z]*/y
  const pairs = { "(": ")", "[": "]", "{": "}" }
  const keys = []
  function scan(end) {
    const group = []
    let match
    while ((match = tokens.exec(source))) {
      const [token] = match
      if (token === end) break
      if (token.startsWith("//") || token.startsWith("/*")) continue
      if (token === "/" && (!group.length || ["=", ",", ":", "return", "=>"].includes(group.at(-1)))) {
        regexp.lastIndex = tokens.lastIndex
        if (regexp.test(source)) {
          tokens.lastIndex = regexp.lastIndex
          group.push(null)
          continue
        }
      }
      if (Object.hasOwn(pairs, token)) {
        const args = scan(pairs[token])
        if (token === "(" && group.at(-1) === "t" && ![".", "?."].includes(group.at(-2))) {
          collectKeys(args, keys)
        }
        group.push(token === "(" ? args : null)
      } else if (token === "`") {
        let literal = true
        while (tokens.lastIndex < source.length) {
          template.lastIndex = tokens.lastIndex
          const part = template.exec(source)
          if (!part) break
          tokens.lastIndex = template.lastIndex
          if (part[1] === "`") break
          literal = false
          scan("}")
        }
        group.push(literal ? { key: unquote(source.slice(match.index, tokens.lastIndex)), offset: match.index } : null)
      } else if (/^['"]/.test(token)) {
        group.push({ key: unquote(token), offset: match.index })
      } else {
        group.push(token)
      }
    }
    // RegExp.exec resets lastIndex on a failed match. Keep the cursor at EOF
    // when an incomplete expression ends inside nested parentheses.
    if (!match) tokens.lastIndex = source.length
    return group
  }
  scan()
  return keys.sort((a, b) => a.offset - b.offset)
}

function placeholders(text) {
  return (text.match(/\{\w+\}/g) ?? []).sort().join(" ")
}

export function auditTranslations(dictionaries, sources) {
  const errors = []
  const translations = new Map()
  for (const [file, json] of Object.entries(dictionaries)) {
    let data
    try {
      data = JSON.parse(json)
    } catch {
      errors.push(file + " contains invalid JSON")
      continue
    }
    if (!data || typeof data !== "object" || Array.isArray(data)) {
      errors.push(file + " must contain an object of English keys and Chinese translations")
      continue
    }
    // JSON.parse discards earlier occurrences of a repeated property. Scan the
    // original string tokens as well so escaped and literal keys compare equally.
    const seen = new Set()
    for (const [, name, colon] of json.matchAll(/("(?:\\.|[^"\\])*")\s*(:)?/g)) {
      if (!colon) continue
      const key = JSON.parse(name)
      if (seen.has(key)) errors.push(file + " repeats " + name)
      seen.add(key)
    }
    for (const [key, value] of Object.entries(data)) {
      const label = file + " " + JSON.stringify(key)
      if (!key.trim() || key === "prototype" || Object.hasOwn(Object.prototype, key)) {
        errors.push(label + " is not a valid translation key")
      } else if (typeof value !== "string" || !value.trim()) {
        errors.push(label + " requires a non-empty string translation")
      } else if (placeholders(key) !== placeholders(value)) {
        errors.push(label + " changes the placeholders")
      } else if (translations.has(key) && translations.get(key).value !== value) {
        errors.push(label + " conflicts with " + translations.get(key).file)
      } else {
        translations.set(key, { file, value })
      }
    }
  }

  const checked = new Set()
  for (const [file, source] of Object.entries(sources)) {
    for (const { key, offset } of staticKeys(source)) {
      if (checked.has(key)) continue
      checked.add(key)
      if (!translations.has(key)) {
        const line = source.slice(0, offset).split("\n").length
        errors.push(file + ":" + line + " missing Chinese translation for " + JSON.stringify(key))
      }
    }
  }
  return { errors, keys: checked, translations }
}

export function checkTranslations() {
  const files = (dir, pattern) =>
    readdirSync(dir).filter((name) => pattern.test(name)).sort().map((name) => join(dir, name))
  const read = (paths) => Object.fromEntries(paths.map((file) => [file, readFileSync(file, "utf8")]))
  return auditTranslations(
    read([join("src", "zh.json"), ...files(join("src", "i18n"), /\.json$/)]),
    read(files("src", /\.tsx?$/)),
  )
}

if (import.meta.main) {
  const { errors, keys, translations } = checkTranslations()
  console.log("Checked " + keys.size + " static keys against " + translations.size + " Chinese translations.")
  for (const error of errors) console.error(error)
  if (errors.length) process.exitCode = 1
}
