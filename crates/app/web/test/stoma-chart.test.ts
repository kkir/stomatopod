import { checkServer, mount } from "@ui-sdk/core/testing"
import { afterEach, beforeAll, describe, expect, test } from "vitest"
import { chart, localize } from "../src/stoma-chart"

const marks = `
  <svg>
    <circle data-x="0" data-time="12:00" data-value="api · 1"></circle>
    <circle data-x="0" data-time="12:00" data-value="web · 2"></circle>
    <circle data-x="1" data-time="13:00" data-value="api · 3"></circle>
    <circle data-x="2" data-time="14:00" data-value="api · 5"></circle>
  </svg>`

const markup = `<root aria-label="Requests">${marks}<readout></readout></root>`

const activeMarks = (root: Element) =>
  [...root.querySelectorAll("[data-active]")]
    .filter((el) => el.hasAttribute("data-x"))
    .map((el) => el.getAttribute("data-value"))

describe("primitive", () => {
  test("arrows, Home and End move through time; Escape clears", async () => {
    const view = mount(chart, { count: 3 }, markup)
    try {
      const root = view.part("root")!
      const readout = view.part("readout")!
      expect(root.getAttribute("role")).toBe("group")
      expect(root.getAttribute("tabindex")).toBe("0")
      expect(readout.getAttribute("aria-live")).toBe("polite")
      expect(readout.hasAttribute("data-active")).toBe(false)

      await view.keys("Tab", "ArrowRight")
      expect(view.state.active).toBe(0)
      expect(readout.textContent).toBe("12:00: api · 1, web · 2")
      expect(readout.hasAttribute("data-active")).toBe(true)
      expect(activeMarks(root)).toEqual(["api · 1", "web · 2"])

      await view.keys("ArrowRight")
      expect(view.state.active).toBe(1)
      expect(activeMarks(root)).toEqual(["api · 3"])

      await view.keys("End")
      expect(view.state.active).toBe(2)
      await view.keys("ArrowRight")
      expect(view.state.active).toBe(2)

      await view.keys("Home")
      expect(view.state.active).toBe(0)
      await view.keys("ArrowLeft")
      expect(view.state.active).toBe(0)
      expect(view.changes.at(-1)).toMatchObject({ key: "active", source: "keyboard" })

      await view.keys("Escape")
      expect(view.state.active).toBe(null)
      expect(readout.textContent).toBe("")
      expect(readout.hasAttribute("data-active")).toBe(false)
      expect(activeMarks(root)).toEqual([])
    } finally {
      view.unmount()
    }
  })

  test("ArrowLeft from nothing starts at the latest point", async () => {
    const view = mount(chart, { count: 3 }, markup)
    try {
      await view.keys("Tab", "ArrowLeft")
      expect(view.state.active).toBe(2)
      expect(view.part("readout")!.textContent).toBe("14:00: api · 5")
    } finally {
      view.unmount()
    }
  })

  test("a chart with no points ignores keys", async () => {
    const view = mount(chart, { count: 0 }, `<root aria-label="Empty"><readout></readout></root>`)
    try {
      await view.keys("Tab", "ArrowRight", "End")
      expect(view.state.active).toBe(null)
    } finally {
      view.unmount()
    }
  })

  test("renders on the server", () => {
    checkServer(chart, { count: 3 }, markup)
  })
})

describe("local time", () => {
  test("axis labels and readout times use the viewer's zone", () => {
    const root = document.createElement("div")
    // 2026-12-04T23:30:00Z
    root.innerHTML = `
      <svg>
        <text data-ts="1796427000" data-fmt="time">23:30</text>
        <text data-ts="1796427000" data-fmt="day">Dec 4</text>
        <circle data-x="0" data-ts="1796427000" data-time="2026-12-04 23:30 UTC" data-value="1"></circle>
      </svg>`
    localize(root, "en-US", "Asia/Tokyo")
    const texts = [...root.querySelectorAll("text")].map((t) => t.textContent)
    expect(texts).toEqual(["08:30", "Dec 5"])
    const time = root.querySelector<SVGElement>("circle")!.dataset.time!
    expect(time).toContain("Dec 5, 2026")
    expect(time).toContain("08:30")
    expect(time).toMatch(/GMT\+9|JST/)
  })
})

describe("web component", () => {
  beforeAll(async () => {
    await import("../src/stoma-chart")
  })
  afterEach(() => {
    document.body.innerHTML = ""
  })

  const tick = () => new Promise((resolve) => setTimeout(resolve, 0))

  test("the server's markup becomes a keyboard-driven readout", async () => {
    document.body.innerHTML = `
      <stoma-chart count="3" aria-label="Requests">
        ${marks}
        <stoma-chart-readout></stoma-chart-readout>
      </stoma-chart>`
    await tick()
    const root = document.querySelector<HTMLElement>("stoma-chart")!
    const readout = document.querySelector("stoma-chart-readout")!
    expect(root.getAttribute("data-slot")).toBe("stoma-chart")
    expect(root.getAttribute("tabindex")).toBe("0")
    expect(readout.getAttribute("aria-live")).toBe("polite")

    root.focus()
    root.dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true, cancelable: true }))
    await tick()
    expect(readout.textContent).toBe("14:00: api · 5")
    expect(activeMarks(root)).toEqual(["api · 5"])

    root.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
    await tick()
    expect(readout.textContent).toBe("")
  })

  test("the pointer shows the nearest point and leaving clears it", async () => {
    document.body.innerHTML = `
      <stoma-chart count="3" aria-label="Requests">
        ${marks}
        <stoma-chart-readout></stoma-chart-readout>
      </stoma-chart>`
    await tick()
    const root = document.querySelector<HTMLElement>("stoma-chart")!
    for (const mark of root.querySelectorAll<SVGElement>("[data-x]")) {
      const left = Number(mark.dataset.x) * 100
      mark.getBoundingClientRect = () => ({ left, width: 10, top: 0, height: 10 }) as DOMRect
    }
    root.dispatchEvent(new PointerEvent("pointermove", { clientX: 98, bubbles: true }))
    await tick()
    expect(document.querySelector("stoma-chart-readout")!.textContent).toBe("13:00: api · 3")

    root.dispatchEvent(new PointerEvent("pointerleave", { bubbles: false }))
    await tick()
    expect(document.querySelector("stoma-chart-readout")!.textContent).toBe("")
  })
})
