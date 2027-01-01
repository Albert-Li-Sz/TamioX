import { pct } from "./model"
import { usageColor } from "./monitorModel"

type UsageProps = {
  value?: number
  title: string
  cache?: number
  hint?: string
}

export function UsageBar({ value, title, cache = 0, hint }: UsageProps) {
  const used = Math.min(100, Math.max(0, value ?? 0))
  return (
    <div className="usageBar" title={hint}>
      <b>{pct(value)}</b>
      <span>{title}</span>
      {value != null && (
        <div className="usageTrack" aria-hidden="true">
          <i style={{ width: used + "%", background: usageColor(used, "var(--accent)") }} />
          {cache > 0.5 && <i style={{ width: Math.min(100 - used, cache) + "%" }} />}
        </div>
      )}
    </div>
  )
}

export function Ring({ value, title, cache = 0, hint }: UsageProps) {
  const n = Math.min(100, Math.max(0, value ?? 0))
  return (
    <div className="gauge" title={hint}>
      <div className="ring">
        <svg viewBox="0 0 40 40" width="40" height="40" fill="none" strokeWidth="4" aria-hidden="true">
          <circle cx="20" cy="20" r="18" stroke="var(--line)" />
          {cache > 0.5 && (
            <circle
              cx="20"
              cy="20"
              r="18"
              pathLength="100"
              stroke="var(--tertiary)"
              strokeDasharray={`${Math.min(100 - n, cache)} 100`}
              strokeDashoffset={-n}
            />
          )}
          {n > 0.5 && (
            <circle
              cx="20"
              cy="20"
              r="18"
              pathLength="100"
              stroke={usageColor(n)}
              strokeLinecap="round"
              strokeDasharray={`${n} 100`}
            />
          )}
        </svg>
        <b>{pct(value)}</b>
      </div>
      {title}
    </div>
  )
}
