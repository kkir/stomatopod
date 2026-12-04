import { afterEach, beforeAll, describe, expect, test, vi } from "vitest"
import type { StomaRefresh } from "../src/stoma-refresh"

const markup = `
  <stoma-refresh>
    <select aria-label="Auto-refresh">
      <option value="0">Off</option>
      <option value="30">30 s</option>
      <option value="60">1 min</option>
      <option value="300">5 min</option>
    </select>
  </stoma-refresh>`

describe("stoma-refresh", () => {
  beforeAll(async () => {
    await import("../src/stoma-refresh")
  })
  afterEach(() => {
    document.body.innerHTML = ""
    localStorage.clear()
    vi.useRealTimers()
  })

  const mount = (extra = "") => {
    document.body.innerHTML = markup + extra
    const el = document.querySelector<StomaRefresh>("stoma-refresh")!
    const reload = vi.fn()
    el.reload = reload
    return { el, reload, select: el.querySelector("select")! }
  }

  test("is off by default and marks itself ready", () => {
    const { el, select } = mount()
    expect(el.hasAttribute("data-ready")).toBe(true)
    expect(select.value).toBe("0")
    expect(el.seconds).toBe(0)
  })

  test("a choice is remembered and reloads on schedule", () => {
    vi.useFakeTimers()
    const { reload, select } = mount()
    select.value = "30"
    select.dispatchEvent(new Event("change"))
    expect(localStorage.getItem("stoma:refresh")).toBe("30")
    vi.advanceTimersByTime(29_000)
    expect(reload).not.toHaveBeenCalled()
    vi.advanceTimersByTime(1_000)
    expect(reload).toHaveBeenCalledTimes(1)

    // The next page picks the choice up.
    document.body.innerHTML = ""
    const next = mount()
    expect(next.select.value).toBe("30")
    expect(next.el.seconds).toBe(30)
  })

  test("waits while someone is typing", () => {
    vi.useFakeTimers()
    localStorage.setItem("stoma:refresh", "60")
    const { reload } = mount(`<input id="q" value="cpu">`)
    const input = document.querySelector<HTMLInputElement>("#q")!
    input.value = "cpu.usage"
    vi.advanceTimersByTime(60_000)
    expect(reload).not.toHaveBeenCalled()
    input.value = "cpu"
    vi.advanceTimersByTime(5_000)
    expect(reload).toHaveBeenCalledTimes(1)
  })

  test("ignores unknown stored values", () => {
    localStorage.setItem("stoma:refresh", "7")
    const { el } = mount()
    expect(el.seconds).toBe(0)
  })
})
