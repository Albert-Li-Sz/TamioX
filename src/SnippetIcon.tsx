import { useEffect, useState } from "react"
import { call, desktop } from "./api"
import {
  Bug,
  ChartColumn,
  CheckCircle2,
  Cloud,
  Clock,
  CodeXml,
  Cpu,
  FileText,
  Flame,
  Folder,
  Gauge,
  Globe,
  Hammer,
  HardDrive,
  KeyRound,
  Lock,
  MemoryStick,
  Network,
  Play,
  Package,
  Power,
  RotateCw,
  Search,
  Server,
  ShieldCheck,
  SlidersHorizontal,
  Square,
  SquareTerminal,
  Trash2,
  Wrench,
  Zap,
  Wifi,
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
  ["checkmark.seal", [CheckCircle2, "Verified"]],
  ["cloud", [Cloud, "Cloud"]],
  ["gauge.medium", [Gauge, "Metrics"]],
  ["play.fill", [Play, "Run"]],
  ["stop.fill", [Square, "Stop"]],
  ["shield.checkered", [ShieldCheck, "Security"]],
  ["slider.horizontal.3", [SlidersHorizontal, "Settings"]],
  ["wifi", [Wifi, "Network"]],
])

export const snippetSymbols = [...icons.keys()]
export function snippetSymbolName(symbol: string) {
  return icons.get(symbol)?.[1] ?? symbol
}

// Share the lookup across the editor, cards and all open terminal panes.
const images = new Map<string, Promise<string | null>>()
function systemImage(name: string) {
  let result = images.get(name)
  if (!result) {
    if (images.size >= 256) images.delete(images.keys().next().value!)
    result = call<string | null>("snippet_symbol", { name }).catch(() => {
      images.delete(name)
      return null
    })
    images.set(name, result)
  }
  return result
}

export function SnippetIcon({
  symbol,
  fallback = SquareTerminal,
  size = 16,
}: {
  symbol?: string
  fallback?: LucideIcon
  size?: number
}) {
  const name = symbol || "terminal"
  const [image, setImage] = useState<{ name: string; mask: string }>()
  useEffect(() => {
    if (!desktop || !navigator.platform.startsWith("Mac") || name.length > 128) return
    let live = true
    void systemImage(name).then((png) => {
      if (png && live) setImage({ name, mask: "url(data:image/png;base64," + png + ") center/contain no-repeat" })
    })
    return () => {
      live = false
    }
  }, [name])
  if (image?.name === name)
    return (
      <span
        aria-hidden="true"
        style={{
          display: "block",
          width: size,
          height: size,
          background: "currentColor",
          WebkitMask: image.mask,
          mask: image.mask,
        }}
      />
    )
  const Icon = icons.get(name)?.[0] ?? fallback
  return <Icon aria-hidden="true" style={{ width: size, height: size }} />
}
