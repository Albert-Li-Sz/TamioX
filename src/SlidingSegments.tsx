import { useEffect, useLayoutEffect, useRef, type AriaRole, type ReactNode, type RefObject } from "react"

const useIsomorphicLayoutEffect = typeof document !== "undefined" ? useLayoutEffect : useEffect

export function SlidingSegments({
  children,
  className = "",
  role,
  "aria-label": label,
  containerRef,
}: {
  children: ReactNode
  className?: string
  role?: AriaRole
  "aria-label"?: string
  containerRef?: RefObject<HTMLDivElement | null>
}) {
  const internalRef = useRef<HTMLDivElement>(null)
  const ref = containerRef ?? internalRef
  useIsomorphicLayoutEffect(() => {
    const bar = ref.current
    if (!bar) return
    let frame = 0
    let initialized = false

    function position() {
      const container = ref.current
      if (!container) return
      const active = container.querySelector<HTMLButtonElement>(
        ":scope > button.active, :scope > .protocolChooser > button.active",
      )
      if (!active || !container.clientWidth) {
        container.style.setProperty("--tab-visible", "0")
        return
      }
      // Compute coordinates relative to the container so wrapped items such as
      // protocol choosers align identically to direct button children.
      const barRect = container.getBoundingClientRect()
      const activeRect = active.getBoundingClientRect()
      const x = activeRect.left - barRect.left + container.scrollLeft
      const y = activeRect.top - barRect.top + container.scrollTop
      const width = activeRect.width
      const height = activeRect.height
      container.style.setProperty("--tab-x", x + "px")
      container.style.setProperty("--tab-y", y + "px")
      container.style.setProperty("--tab-width", width + "px")
      container.style.setProperty("--tab-height", height + "px")
      container.style.setProperty("--tab-visible", "1")
      if (!initialized) {
        initialized = true
        frame = window.requestAnimationFrame(() => {
          container.dataset.ready = "true"
        })
      }
      if (x < container.scrollLeft) container.scrollLeft = Math.max(0, x - 2)
      else if (x + width > container.scrollLeft + container.clientWidth) {
        container.scrollLeft = x + width - container.clientWidth + 2
      }
    }

    const observer = typeof ResizeObserver === "function" ? new ResizeObserver(position) : undefined
    const container = bar
    function observeButtons() {
      observer?.disconnect()
      observer?.observe(container)
      for (const button of container.querySelectorAll(":scope > button, :scope > .protocolChooser > button")) {
        observer?.observe(button)
      }
      position()
    }
    observeButtons()
    const changes = typeof MutationObserver === "function" ? new MutationObserver(observeButtons) : undefined
    changes?.observe(bar, { subtree: true, childList: true, attributeFilter: ["class"] })
    return () => {
      if (frame) window.cancelAnimationFrame(frame)
      observer?.disconnect()
      changes?.disconnect()
    }
  }, [])

  return (
    <div
      className={("segments slidingSegments " + className).trim()}
      ref={ref}
      role={role}
      aria-label={label}
    >
      {children}
    </div>
  )
}
