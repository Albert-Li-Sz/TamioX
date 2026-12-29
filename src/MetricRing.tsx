import { pct } from "./model"
import { usageColor } from "./monitorModel"

export function Ring({
  value,
  title,
  cache = 0,
  hint,
}: {
  value?: number
  title: string
  cache?: number
  hint?: string
}) {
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
