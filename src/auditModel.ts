// Full output is fetched only for a selected operation. It never travels with
// the catalog or the list of matching tasks.
export type AuditHost = {
  id: string
  name: string
  protocol?: string
  status: string
  exitCode: number | null
  elapsedMs: number
  error: string
  truncated: boolean
  outputBytes: number
  cleared: boolean
  clearedReason?: "expired" | "capacity"
}

export type AuditRecord = {
  id: string
  time: number
  device: string
  client: string
  source: string
  conversationId: string
  conversationTitle: string
  task: string
  taskId: string
  tool: string
  summary: string
  detail: string
  status: string
  error: string
  elapsedMs: number
  decision: string
  grantId: string
  scope: string
  decidedAt: number
  expiresAt: number
  hosts: AuditHost[]
  restored: boolean
}

export type AuditPolicy = { outputDays: number; historyDays: number; limitMib: number }
export type AuditQuery = {
  serverId?: string
  text: string
  client: string
  host: string
  tool: string
  project: string
  conversation: string
  status: string
  from: number
  to: number
  before: number
  grantId: string
}

export type AuditFacet = { value: string; count: number }
export type AuditFacets = {
  client: AuditFacet[]
  host: AuditFacet[]
  tool: AuditFacet[]
  project: AuditFacet[]
  conversation: AuditFacet[]
}
export type AuditPage = {
  records: AuditRecord[]
  next: number
  policy: AuditPolicy
  bytes: number
  facets: AuditFacets
}
