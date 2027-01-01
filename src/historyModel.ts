import type { Metric } from "./model.ts"

export type Peaks = (number | null)[]
export type Rule = { threshold: number; seconds: number; cooldown: number; muted: boolean; network?: boolean; notify?: boolean }
export type Alarm = { since?: number; raised?: boolean; last?: number; sent?: number }

export function collect(previous: Peaks | undefined, m: Metric): Peaks {
  return [m.cpu, m.memory, m.disk].map((v, i) => {
    if (v == null || !Number.isFinite(v) || v < 0 || v > 100) return previous?.[i] ?? null
    return Math.max(previous?.[i] ?? 0, Math.round(v))
  })
}

export function alarm(previous: Alarm, rule: Rule, value: number | null, now: number, interval: number) {
  const state: Alarm = { ...previous, last: now }
  if (value === null || rule.muted || (previous.last !== undefined &&
      (now < previous.last || now - previous.last > Math.max(15000, interval * 3000)))) {
    return { state: { last: now, sent: previous.sent } as Alarm }
  }
  if (value < rule.threshold) {
    return { state: { last: now, sent: previous.sent } as Alarm, event: previous.raised ? "Recovered" : undefined }
  }
  state.since ??= now
  if (!state.raised && now - state.since >= rule.seconds * 1000 &&
      (state.sent === undefined || now - state.sent >= rule.cooldown * 60000)) {
    state.sent = now
    state.raised = true
    return { state, event: "Threshold reached" }
  }
  return { state }
}

// Only a transport failure can count towards an unreachable alert. Backoff
// between reconnects grows to 30s. Longer gaps must not count sleep as downtime.
export function networkAlarm(previous: Alarm, rule: Rule, online: boolean, failure: boolean | null, now: number) {
  const value = online && rule.network && failure !== null ? (failure ? 100 : 0) : null
  return alarm(previous, rule, value, now, 20)
}
