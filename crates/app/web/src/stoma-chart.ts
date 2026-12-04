import { createChange, definePrimitive, type ChangeDetails } from "@ui-sdk/core"
import { createParts } from "@ui-sdk/web"

type Reason = "list-navigation" | "item-hover" | "escape-key" | "pointer-leave"

type ChartOptions = {
  count?: number
  onActiveChange?: (active: number | null, details: ChangeDetails<Reason>) => void
}

/** Formats for `data-fmt` on axis labels, in the viewer's time zone. */
const FORMATS: Record<string, Intl.DateTimeFormatOptions> = {
  time: { hour: "2-digit", minute: "2-digit", hourCycle: "h23" },
  day: { month: "short", day: "numeric" },
  month: { year: "numeric", month: "2-digit" },
  datetime: {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
    hourCycle: "h23",
    timeZoneName: "short",
  },
}

/** Format for a point's time in the readout. */
const POINT: Intl.DateTimeFormatOptions = {
  year: "numeric",
  month: "short",
  day: "numeric",
  hour: "2-digit",
  minute: "2-digit",
  hourCycle: "h23",
  timeZoneName: "short",
}

/**
 * Rewrite times the server rendered in UTC into the viewer's time zone:
 * axis labels with `data-ts` (epoch seconds) and `data-fmt`, and each mark's
 * `data-time` from its `data-ts`. Without JavaScript the UTC text stays.
 */
function localize(root: Element, locale?: string, timeZone?: string) {
  const fmt = (options: Intl.DateTimeFormatOptions) =>
    new Intl.DateTimeFormat(locale, { ...options, timeZone })
  const formatters = new Map<string, Intl.DateTimeFormat>()
  const point = fmt(POINT)
  for (const el of root.querySelectorAll<SVGElement | HTMLElement>("[data-ts]")) {
    const ms = Number(el.dataset.ts) * 1000
    if (!Number.isFinite(ms)) continue
    const kind = el.dataset.fmt
    if (kind && kind in FORMATS) {
      let f = formatters.get(kind)
      if (!f) {
        f = fmt(FORMATS[kind])
        formatters.set(kind, f)
      }
      el.textContent = f.format(ms)
    } else if (el.dataset.time !== undefined) {
      el.dataset.time = point.format(ms)
    }
  }
}

const marksAt = (root: Element, x: number) => root.querySelectorAll<SVGElement>(`[data-x="${x}"]`)

function readout(root: Element, x: number | null) {
  if (x === null) return ""
  const marks = [...marksAt(root, x)]
  if (marks.length === 0) return ""
  const values = marks.map((m) => m.dataset.value).join(", ")
  return `${marks[0].dataset.time}: ${values}`
}

function nearest(root: Element, clientX: number): number | null {
  let best: number | null = null
  let distance = Infinity
  for (const mark of root.querySelectorAll<SVGGraphicsElement>("[data-x]")) {
    const box = mark.getBoundingClientRect()
    const d = Math.abs(box.left + box.width / 2 - clientX)
    if (d < distance) {
      distance = d
      best = Number(mark.dataset.x)
    }
  }
  return best
}

const chart = definePrimitive({
  name: "stoma-chart",
  options: { count: "number", onActiveChange: "callback" },
  state: (_options: ChartOptions) => ({ active: null as number | null }),
  api: (context) => {
    const change = createChange(context)
    const last = () => Math.max(0, (context.options().count ?? 0) - 1)
    const active = () => context.store.get().active
    return {
      show: (x: number | null, reason: Reason, event?: Event) =>
        change("active", x === null ? null : Math.min(Math.max(x, 0), last()), { reason, event }),
      keydown(event: KeyboardEvent) {
        if ((context.options().count ?? 0) === 0) return
        const current = active()
        const step: Record<string, number | null> = {
          ArrowRight: current === null ? 0 : current + 1,
          ArrowLeft: current === null ? last() : current - 1,
          Home: 0,
          End: last(),
        }
        if (event.key === "Escape") {
          if (current === null) return
          event.preventDefault()
          change("active", null, { reason: "escape-key", event })
          return
        }
        if (!(event.key in step)) return
        event.preventDefault()
        const next = Math.min(Math.max(step[event.key] ?? 0, 0), last())
        change("active", next, { reason: "list-navigation", event })
      },
    }
  },
  agent: { actions: ["show"] },
  slots: (slot) => ({
    root: slot({
      role: "group",
      keys: ["ArrowLeft", "ArrowRight", "Home", "End", "Escape"],
      attrs: () => ({ tabindex: "0", "aria-roledescription": "chart" }),
      on: {
        keydown: (event, { api }) => api.keydown(event as KeyboardEvent),
        pointermove: (event, { el, api }) => {
          if (el) api.show(nearest(el, (event as PointerEvent).clientX), "item-hover", event)
        },
        pointerleave: (event, { api }) => api.show(null, "pointer-leave", event),
      },
      bind: (el, part) => {
        localize(el)
        const paint = () => {
          const x = part.store.get().active
          for (const mark of el.querySelectorAll("[data-active]")) mark.removeAttribute("data-active")
          if (x !== null) for (const mark of marksAt(el, x)) mark.setAttribute("data-active", "")
        }
        paint()
        return part.store.subscribe(paint)
      },
    }),
    readout: slot({
      attrs: (state) => ({
        "aria-live": "polite",
        "data-active": state.active === null ? undefined : "",
      }),
      bind: (el, part) => {
        const root = el.closest("[data-slot=stoma-chart]") ?? el
        const write = () => {
          el.textContent = readout(root, part.store.get().active)
        }
        write()
        return part.store.subscribe(write)
      },
    }),
  }),
})

createParts(chart, {
  root: { tag: "stoma-chart", display: "block" },
  readout: { tag: "stoma-chart-readout", display: "block" },
})

export { chart, localize, nearest, readout, type ChartOptions }
