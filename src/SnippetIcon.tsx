import {
  Bug,
  ChartColumn,
  Clock,
  CodeXml,
  Cpu,
  FileText,
  Flame,
  Folder,
  Globe,
  Hammer,
  HardDrive,
  KeyRound,
  Lock,
  MemoryStick,
  Network,
  Package,
  Power,
  RotateCw,
  Search,
  Server,
  SquareTerminal,
  Trash2,
  Wrench,
  Zap,
  type LucideIcon,
} from "lucide-react"

// Keep Tamio's SF Symbol identifiers in the vault so imported snippets retain their icons.
const icons = new Map<string, [LucideIcon, string]>([
  ["terminal", [SquareTerminal, "Terminal"]],
  ["chevron.left.forwardslash.chevron.right", [CodeXml, "Code brackets"]],
  ["arrow.clockwise", [RotateCw, "Reload"]],
  ["power", [Power, "Power"]],
  ["trash", [Trash2, "Trash"]],
  ["externaldrive", [HardDrive, "Drive"]],
  ["cpu", [Cpu, "CPU"]],
  ["memorychip", [MemoryStick, "Memory"]],
  ["network", [Network, "Network"]],
  ["globe", [Globe, "Globe"]],
  ["lock", [Lock, "Lock"]],
  ["key", [KeyRound, "Key"]],
  ["shippingbox", [Package, "Package"]],
  ["hammer", [Hammer, "Hammer"]],
  ["wrench.and.screwdriver", [Wrench, "Tools"]],
  ["doc.text", [FileText, "Document"]],
  ["folder", [Folder, "Folder"]],
  ["clock", [Clock, "Clock"]],
  ["bolt", [Zap, "Lightning"]],
  ["flame", [Flame, "Flame"]],
  ["ladybug", [Bug, "Bug"]],
  ["chart.bar", [ChartColumn, "Bar chart"]],
  ["server.rack", [Server, "Server"]],
  ["magnifyingglass", [Search, "Search"]],
])

export const snippetSymbols = [...icons.keys()]
export function snippetSymbolName(symbol: string) {
  return icons.get(symbol)?.[1] ?? symbol
}
export function SnippetIcon({ symbol }: { symbol?: string }) {
  const Icon = icons.get(symbol ?? "terminal")?.[0] ?? SquareTerminal
  return <Icon aria-hidden="true" />
}
