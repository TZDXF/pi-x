import { describe, expect, test } from "vitest"
import { NEAR_BOTTOM_PX, useConversationFollow } from "@/composables/useConversationFollow"

/**
 * 底部跟随只有**一个**状态：阅读历史（readingHistory）。尺寸变化只能在这个状态允许时
 * 写滚动位置。旧实现里库用几何自己判断“是否跟随”，一次向下补偿就能重新打开跟随，
 * 于是用户向上阅读时会被持续吸回底部（反复出现的“滚轮向上却跳底”）。
 */
function fakeViewport(options: { height?: number; scrollHeight?: number; top?: number } = {}) {
  const state = {
    scrollTop: options.top ?? 0,
    scrollHeight: options.scrollHeight ?? 2000,
    clientHeight: options.height ?? 600,
    writes: 0,
  }
  return {
    get scrollTop() {
      return state.scrollTop
    },
    set scrollTop(value: number) {
      state.writes += 1
      const max = Math.max(0, state.scrollHeight - state.clientHeight)
      state.scrollTop = Math.max(0, Math.min(value, max))
    },
    get scrollHeight() {
      return state.scrollHeight
    },
    set scrollHeight(value: number) {
      state.scrollHeight = value
    },
    get clientHeight() {
      return state.clientHeight
    },
    get writes() {
      return state.writes
    },
    grow(by: number) {
      state.scrollHeight += by
    },
  }
}

describe("useConversationFollow", () => {
  test("following pins the viewport to the bottom when content grows", () => {
    const follow = useConversationFollow({ initial: "instant" })
    const viewport = fakeViewport()
    follow.scrollRef.value = viewport as unknown as HTMLElement
    follow.handleResize()
    expect(viewport.scrollTop).toBe(1400)
    viewport.grow(200)
    follow.handleResize()
    expect(viewport.scrollTop).toBe(1600)
  })

  test("a reader who scrolled up never has the position written by a layout change", () => {
    const follow = useConversationFollow({ initial: "instant" })
    const viewport = fakeViewport()
    follow.scrollRef.value = viewport as unknown as HTMLElement
    follow.stopScroll()
    expect(follow.readingHistory.value).toBe(true)
    viewport.scrollTop = 700
    const writes = viewport.writes
    viewport.grow(400)
    follow.handleResize()
    follow.noteScroll()
    expect(viewport.scrollTop).toBe(700)
    expect(viewport.writes).toBe(writes)
  })

  test("scrolling back to the bottom restores following for later growth", () => {
    const follow = useConversationFollow({ initial: "instant" })
    const viewport = fakeViewport()
    follow.scrollRef.value = viewport as unknown as HTMLElement
    follow.stopScroll()
    expect(follow.isAtBottom.value).toBe(false)
    void follow.scrollToBottom()
    expect(follow.readingHistory.value).toBe(false)
    expect(viewport.scrollTop).toBe(1400)
    viewport.grow(100)
    follow.handleResize()
    expect(viewport.scrollTop).toBe(1500)
  })

  test("isAtBottom keeps the near-bottom band from the old library", () => {
    const follow = useConversationFollow({ initial: "instant" })
    const viewport = fakeViewport()
    follow.scrollRef.value = viewport as unknown as HTMLElement
    follow.stopScroll()
    viewport.scrollTop = 1400 - NEAR_BOTTOM_PX + 1
    follow.noteScroll()
    expect(follow.isNearBottom.value).toBe(true)
    expect(follow.isAtBottom.value).toBe(true)
    viewport.scrollTop = 1400 - NEAR_BOTTOM_PX - 20
    follow.noteScroll()
    expect(follow.isNearBottom.value).toBe(false)
    expect(follow.isAtBottom.value).toBe(false)
  })

  test("attaching a viewport while following pins it immediately", async () => {
    const follow = useConversationFollow({ initial: "instant" })
    const viewport = fakeViewport()
    follow.scrollRef.value = viewport as unknown as HTMLElement
    // watch 以 post 刷新执行：视口接上后必须立刻落到底（否则首屏停在顶部）。
    await Promise.resolve()
    await new Promise(resolve => setTimeout(resolve, 0))
    expect(viewport.scrollTop).toBe(1400)
  })

  test("opening in reading mode never follows", () => {
    const follow = useConversationFollow({ initial: false })
    expect(follow.readingHistory.value).toBe(true)
    const viewport = fakeViewport({ top: 300 })
    follow.scrollRef.value = viewport as unknown as HTMLElement
    follow.handleResize()
    expect(viewport.scrollTop).toBe(300)
  })
})
