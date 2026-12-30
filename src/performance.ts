export type PerformanceSample = {
  name: string
  duration: number
  at: number
  detail?: Record<string, string | number | boolean>
}

const samples: PerformanceSample[] = []
const MAX_SAMPLES = 100

function clock() {
  return globalThis.performance?.now() ?? Date.now()
}

// Keep a small in-memory window so performance regressions can be inspected
// during a session without writing timing data into the vault or audit log.
export function measurePerformance<T>(
  name: string,
  operation: () => Promise<T>,
  detail?: Record<string, string | number | boolean>,
): Promise<T>
export function measurePerformance<T>(
  name: string,
  operation: () => T | Promise<T>,
  detail?: Record<string, string | number | boolean>,
): T | Promise<T> {
  const started = clock()
  const finish = () => {
    const sample: PerformanceSample = { name, duration: Math.max(0, clock() - started), at: Date.now(), detail }
    samples.push(sample)
    if (samples.length > MAX_SAMPLES) samples.splice(0, samples.length - MAX_SAMPLES)
    if (typeof window !== "undefined") window.dispatchEvent(new CustomEvent("tamiox-performance", { detail: sample }))
  }
  try {
    const result = operation()
    if (result && typeof (result as Promise<unknown>).then === "function") {
      return (result as Promise<T>).finally(finish)
    }
    finish()
    return result
  } catch (error) {
    finish()
    throw error
  }
}

export function performanceSamples() {
  return samples.slice()
}
