export interface Prefs {
  theme: "system" | "light" | "dark"
  language: "system" | "zh" | "en"
  font: number
  monitor: boolean
  interval: number
  timeout: number
  glass: boolean
  openSession: boolean
  confirmClose: boolean
  hiddenFiles: boolean
  redact: "none" | "sensitive" | "all"
  terminal: Record<string, string>
  clipboardWrite: boolean
}

export const defaults: Prefs = {
  theme: "system",
  language: "system",
  font: 14,
  monitor: true,
  interval: 5,
  timeout: 5,
  glass: true,
  openSession: true,
  confirmClose: true,
  hiddenFiles: false,
  redact: "none",
  terminal: {},
  clipboardWrite: false,
}

function isMap(v: unknown): v is Record<string, unknown> {
  return v !== null && typeof v === "object" && !Array.isArray(v)
}

export function preferencesFrom(input: unknown, prior = defaults): Prefs {
  if (!isMap(input)) return prior
  const pick = <T extends string>(value: unknown, values: T[], fallback: T) =>
    typeof value === "string" && values.includes(value as T) ? (value as T) : fallback
  const result: Prefs = {
    ...prior,
    theme: pick(input.theme, ["system", "light", "dark"], prior.theme),
    language: pick(input.language, ["system", "en", "zh"], prior.language),
    redact: pick(input.redact, ["none", "sensitive", "all"], prior.redact),
  }
  for (const key of [
    "monitor",
    "glass",
    "openSession",
    "confirmClose",
    "hiddenFiles",
    "clipboardWrite",
  ] as const)
    if (typeof input[key] === "boolean") result[key] = input[key]
  if (
    typeof input.timeout === "number" &&
    Number.isInteger(input.timeout) &&
    input.timeout >= 2 &&
    input.timeout <= 30
  )
    result.timeout = input.timeout
  if (typeof input.interval === "number" && [3, 5, 10, 15, 30, 60].includes(input.interval))
    result.interval = input.interval
  if (isMap(input.terminal)) {
    result.terminal = Object.fromEntries(
      Object.entries(input.terminal).filter(
        (entry): entry is [string, string] =>
          /^[a-z][a-z0-9-]{0,63}$/.test(entry[0]) &&
          typeof entry[1] === "string" &&
          entry[1].length <= 131072,
      ),
    )
    result.font = Number(result.terminal["font-size"] ?? defaults.font)
  } else if (typeof input.font === "number") {
    result.font = input.font
    result.terminal = { ...prior.terminal, "font-size": String(input.font) }
  }
  if (!Number.isFinite(result.font) || result.font < 4 || result.font > 144) {
    result.font = defaults.font
    result.terminal = { ...result.terminal }
    delete result.terminal["font-size"]
  }
  return result
}
