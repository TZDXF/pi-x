import { computed, ref, watch, type ComputedRef, type Ref } from "vue"
import { beginAppScroll } from "@/lib/scrollWrites"

/** 距底部多少像素内仍算“在底部”（沿用 vue-stick-to-bottom 的 70px）。 */
export const NEAR_BOTTOM_PX = 70

export interface ConversationFollowOptions {
  /** `false` 表示打开时就在阅读历史（不吸底）；其余值按“跟随底部”启动。 */
  initial?: unknown
}

/**
 * 会话底部跟随的唯一状态源（TZD-135 的根修复，替代 vue-stick-to-bottom）。
 *
 * 旧实现里“是否跟随底部”同时存在于两处：本组件的 `readingHistory` 和库内部的
 * `escapedFromLock` / `isAtBottom`。库只看几何：任何一次向下的 `scrollTop` 变化
 * （虚拟行行高补偿、流式贴底、浏览器夹取）都会把跟随重新打开，于是用户向上阅读时
 * 只要有一次补偿写入落到底部附近，后续每个 chunk 都会把面板吸回底部——也就是反复
 * 出现的“滚轮向上却跳到最底、再也翻不上去”。
 *
 * 这里只保留一个状态：
 *
 * - `readingHistory === true`：读者在阅读历史，**任何**尺寸变化都不写 `scrollTop`；
 * - `readingHistory === false`：内容增长时同步贴底（ResizeObserver 里，布局后、绘制前）；
 * - 只有读者的向下手势真正到达底部（调用方用 `shouldResumeBottomLock` 判定）或显式
 *   `scrollToBottom()`（发送、按钮）才会恢复跟随。
 *
 * 几何判定（是否贴底、按钮显隐）仍是派生数据，不参与意图。
 */
export interface ConversationFollow {
  scrollRef: Ref<HTMLElement | null>
  contentRef: Ref<HTMLElement | null>
  /** 读者正在阅读历史（吸底跟随已解除）。 */
  readingHistory: Ref<boolean>
  isAtBottom: ComputedRef<boolean>
  isNearBottom: ComputedRef<boolean>
  /** 兼容旧库上下文的形状；语义等同于“已解除吸底”。 */
  escapedFromLock: ComputedRef<boolean>
  scrollToBottom: () => Promise<boolean>
  stopScroll: () => void
  /** 视口或内容尺寸变化：跟随状态决定是否贴底，并刷新几何。 */
  handleResize: () => void
  /** 视口滚动后同步几何（不改变阅读意图）。 */
  noteScroll: () => void
  setOptions: (next: ConversationFollowOptions) => void
}

export function useConversationFollow(options: ConversationFollowOptions = {}): ConversationFollow {
  const scrollRef = ref<HTMLElement | null>(null)
  const contentRef = ref<HTMLElement | null>(null)
  const readingHistory = ref(options.initial === false)
  const nearBottom = ref(false)

  const maxScrollTop = (el: HTMLElement) => Math.max(0, el.scrollHeight - el.clientHeight)
  const distanceToBottom = (el: HTMLElement) => Math.max(0, maxScrollTop(el) - el.scrollTop)

  function updateGeometry() {
    const el = scrollRef.value
    if (!el) return
    nearBottom.value = distanceToBottom(el) <= NEAR_BOTTOM_PX
  }

  function pin() {
    const el = scrollRef.value
    // 阅读历史中绝不写滚动位置：这正是旧实现被库抢走位置的地方。
    if (!el || readingHistory.value) return
    const max = maxScrollTop(el)
    if (max <= 0 || el.scrollTop >= max) return
    // 标记为应用发起的滚动：写入产生的 scroll 事件不得被当成“读者向下滚到底”。
    beginAppScroll(el, max, el.scrollTop)
    el.scrollTop = max
  }

  function handleResize() {
    pin()
    updateGeometry()
  }

  function noteScroll() {
    updateGeometry()
  }

  function stopScroll() {
    readingHistory.value = true
    updateGeometry()
  }

  async function scrollToBottom() {
    const el = scrollRef.value
    readingHistory.value = false
    if (!el) return false
    const max = maxScrollTop(el)
    beginAppScroll(el, max, el.scrollTop)
    // 发送/按钮是“回到最新”的显式意图：直接落位，内容增长由 pin 继续跟随。
    if (el.scrollTop !== max) el.scrollTop = max
    nearBottom.value = true
    return true
  }

  function setOptions(next: ConversationFollowOptions) {
    // 仅在视口尚未接管时接受新的初始意图；运行中的跟随状态只由读者手势改变。
    if (!scrollRef.value && next.initial === false) readingHistory.value = true
  }

  watch(
    scrollRef,
    el => {
      if (!el) return
      // 视口刚接上（模板 ref 在 mounted 后才可用）：跟随状态要立刻落到底。
      // 旧实现靠库的 resize 回调补这一步；没有库时必须在接上视口时自己贴底。
      pin()
      updateGeometry()
    },
    { flush: "post" },
  )

  return {
    scrollRef,
    contentRef,
    readingHistory,
    isAtBottom: computed(() => !readingHistory.value || nearBottom.value),
    isNearBottom: computed(() => nearBottom.value),
    escapedFromLock: computed(() => readingHistory.value),
    scrollToBottom,
    stopScroll,
    handleResize,
    noteScroll,
    setOptions,
  }
}
