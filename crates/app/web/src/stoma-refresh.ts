/**
 * `<stoma-refresh>`: an "Auto-refresh" picker for console pages. The choice
 * (off, 30 s, 1 min, 5 min) is kept in localStorage, so it follows the viewer
 * from page to page. The page reloads by fetching its URL again (a GET, so a
 * form result is never resubmitted), and only while the tab is visible and
 * nobody is typing in a field; scroll position is kept.
 *
 * Markup: the server renders the element around a `<select>`, hidden until
 * the element is defined (`data-ready` is set on connect).
 */

const KEY = "stoma:refresh"
const SCROLL = "stoma:refresh-scroll"

export const CHOICES = [0, 30, 60, 300] as const

/** True while someone is typing or has unsaved edits in a form field. */
export function editing(doc: Document): boolean {
  const active = doc.activeElement
  if (active instanceof HTMLInputElement || active instanceof HTMLTextAreaElement) return true
  if (active instanceof HTMLSelectElement && !active.closest("stoma-refresh")) return true
  for (const el of doc.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>("input, textarea")) {
    if (el.type === "hidden" || el.type === "checkbox" || el.type === "radio") continue
    if (el.value !== el.defaultValue) return true
  }
  return false
}

function stored(): number {
  try {
    const n = Number(localStorage.getItem(KEY))
    return (CHOICES as readonly number[]).includes(n) ? n : 0
  } catch {
    return 0
  }
}

function store(seconds: number) {
  try {
    if (seconds > 0) localStorage.setItem(KEY, String(seconds))
    else localStorage.removeItem(KEY)
  } catch {
    // Storage may be blocked; the choice then lasts for this page only.
  }
}

export class StomaRefresh extends HTMLElement {
  seconds = 0
  #timer: ReturnType<typeof setTimeout> | undefined
  #due = 0
  #select: HTMLSelectElement | null = null

  /** Navigate to the same URL; replaced in tests. */
  reload = () => {
    try {
      sessionStorage.setItem(SCROLL, String(window.scrollY))
    } catch {
      // Ignore: the page still refreshes, at the top.
    }
    window.location.replace(window.location.href)
  }

  connectedCallback() {
    this.#select = this.querySelector("select")
    this.seconds = stored()
    if (this.#select) {
      this.#select.value = String(this.seconds)
      this.#select.addEventListener("change", this.#onChange)
    }
    document.addEventListener("visibilitychange", this.#onVisible)
    this.setAttribute("data-ready", "")
    this.#restoreScroll()
    this.#schedule()
  }

  disconnectedCallback() {
    clearTimeout(this.#timer)
    this.#select?.removeEventListener("change", this.#onChange)
    document.removeEventListener("visibilitychange", this.#onVisible)
  }

  #restoreScroll() {
    try {
      const y = sessionStorage.getItem(SCROLL)
      if (y === null) return
      sessionStorage.removeItem(SCROLL)
      window.scrollTo(0, Number(y) || 0)
    } catch {
      // Nothing to restore.
    }
  }

  #onChange = () => {
    this.seconds = Number(this.#select?.value) || 0
    store(this.seconds)
    this.#schedule()
  }

  #onVisible = () => {
    if (document.visibilityState === "visible" && this.seconds > 0 && Date.now() >= this.#due) {
      this.tick()
    }
  }

  #schedule(delay = this.seconds * 1000) {
    clearTimeout(this.#timer)
    if (this.seconds <= 0) return
    this.#due = Date.now() + delay
    this.#timer = setTimeout(() => this.tick(), delay)
  }

  /** Reload now if the page is idle, otherwise try again shortly. */
  tick() {
    if (this.seconds <= 0) return
    if (document.visibilityState !== "visible") return // #onVisible picks it up
    if (editing(document)) {
      this.#schedule(5000)
      return
    }
    this.reload()
  }
}

if (!customElements.get("stoma-refresh")) customElements.define("stoma-refresh", StomaRefresh)
