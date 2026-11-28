import { beforeEach, expect, test, vi } from "vitest"
import { ref } from "vue"
import { useAppShortcuts } from "@/composables/useAppShortcuts"

// 缩放派发的**行为**用例（TZD-168 复验第 4 条）。
//
// `tests/ui-zoom.test.ts` 里那条 `readFileSync` + `indexOf` 的断言只证字符串位置，不证运行
// 时真的派发；这里把 `dispatchUiZoomKeydown` 换成可控替身，按调用顺序与抑制关系断言。
const zoomDispatch = vi.hoisted(() => vi.fn<(event: KeyboardEvent) => boolean>(() => false))

vi.mock("@/lib/uiZoom", () => ({
  dispatchUiZoomKeydown: (event: KeyboardEvent) => zoomDispatch(event),
}))

beforeEach(() => {
  zoomDispatch.mockReset()
  zoomDispatch.mockReturnValue(false)
})

function harness(overrides: Record<string, unknown> = {}) {
  const dispatchShortcut = vi.fn()
  const toggleDevtools = vi.fn()
  const context = {
    developerModeEnabled: ref(false),
    isDesktop: true,
    phase: ref("chat"),
    ui: { activeDialog: null as string | null },
    toggleDevtools,
    shortcuts: { dispatchShortcut, registerShortcutHandler: () => () => {} },
    ...overrides,
  }
  const { onGlobalKeydown, disposeShortcuts } = useAppShortcuts(
    context as unknown as Parameters<typeof useAppShortcuts>[0],
  )
  return { onGlobalKeydown, disposeShortcuts, dispatchShortcut, toggleDevtools, context }
}

test("a consumed zoom key stops the dispatcher from seeing it", () => {
  const { onGlobalKeydown, dispatchShortcut } = harness()
  zoomDispatch.mockReturnValue(true)
  const event = { key: "-", ctrlKey: true, preventDefault: vi.fn() }
  onGlobalKeydown(event as unknown as KeyboardEvent)
  expect(zoomDispatch).toHaveBeenCalledOnce()
  expect(zoomDispatch.mock.calls[0]![0]).toBe(event)
  // 命中即提前 return：既有派发器完全不被调用。
  expect(dispatchShortcut).not.toHaveBeenCalled()
})

test("an unconsumed key still reaches the shortcut dispatcher", () => {
  const { onGlobalKeydown, dispatchShortcut } = harness()
  zoomDispatch.mockReturnValue(false)
  const event = { key: "k", ctrlKey: true }
  onGlobalKeydown(event as unknown as KeyboardEvent)
  expect(zoomDispatch).toHaveBeenCalledOnce()
  expect(dispatchShortcut).toHaveBeenCalledExactlyOnceWith(event)
})

test("zoom keys are dispatched outside the chat phase and with a dialog open", () => {
  // 需求：缩放不受 `phase === "chat"` 与 `ui.activeDialog` 限制。
  for (const state of [
    { phase: ref("pick"), ui: { activeDialog: null } },
    { phase: ref("chat"), ui: { activeDialog: "extension" } },
  ]) {
    zoomDispatch.mockClear()
    const { onGlobalKeydown, dispatchShortcut } = harness(state)
    zoomDispatch.mockReturnValue(true)
    const event = { key: "0", ctrlKey: true, preventDefault: vi.fn() }
    onGlobalKeydown(event as unknown as KeyboardEvent)
    expect(zoomDispatch).toHaveBeenCalledOnce()
    // 既有快捷键仍被抑制（dialog / 非会话页），缩放没有绕过它。
    expect(dispatchShortcut).not.toHaveBeenCalled()
  }
})

test("dialog suppression still applies to non-zoom shortcuts", () => {
  const { onGlobalKeydown, dispatchShortcut } = harness({ ui: { activeDialog: "extension" } })
  zoomDispatch.mockReturnValue(false)
  const event = { key: "k", ctrlKey: true }
  onGlobalKeydown(event as unknown as KeyboardEvent)
  expect(dispatchShortcut).not.toHaveBeenCalled()

  zoomDispatch.mockClear()
  const nonChat = harness({ phase: ref("pick") })
  nonChat.onGlobalKeydown(event as unknown as KeyboardEvent)
  expect(nonChat.dispatchShortcut).not.toHaveBeenCalled()
})

test("devtools keys still work when zoom does not consume them", () => {
  const { onGlobalKeydown, toggleDevtools } = harness({ developerModeEnabled: ref(true) })
  const event = { key: "F12", ctrlKey: true, shiftKey: true, altKey: false, preventDefault: vi.fn() }
  onGlobalKeydown(event as unknown as KeyboardEvent)
  expect(zoomDispatch).toHaveBeenCalledOnce()
  expect(toggleDevtools).toHaveBeenCalledOnce()
  expect(event.preventDefault).toHaveBeenCalledOnce()
})

// 原有的 devtools / 会话动作用例保留在下方（与缩放无关，作为既有行为的护栏）。
test("devtools shortcuts ignore missing keys and keep valid shortcuts working", () => {
  const { onGlobalKeydown, disposeShortcuts, dispatchShortcut, toggleDevtools } = harness({
    developerModeEnabled: ref(true),
  })

  for (const key of [undefined, null, "", 42]) {
    const event = { key, ctrlKey: true, shiftKey: true, altKey: false, preventDefault: vi.fn() }
    expect(() => onGlobalKeydown(event as unknown as KeyboardEvent)).not.toThrow()
    expect(event.preventDefault).not.toHaveBeenCalled()
  }
  expect(toggleDevtools).not.toHaveBeenCalled()
  expect(dispatchShortcut).not.toHaveBeenCalled()

  for (const key of ["F12", "i", "I"]) {
    const event = { key, ctrlKey: true, shiftKey: true, altKey: false, preventDefault: vi.fn() }
    onGlobalKeydown(event as unknown as KeyboardEvent)
    expect(event.preventDefault).toHaveBeenCalledOnce()
  }
  expect(toggleDevtools).toHaveBeenCalledTimes(3)

  const regularEvent = { key: "k", ctrlKey: true } as KeyboardEvent
  onGlobalKeydown(regularEvent)
  expect(dispatchShortcut).toHaveBeenCalledExactlyOnceWith(regularEvent)
  disposeShortcuts()
})

test("new session shortcut delegates to the layout-aware app action", () => {
  const handlers = new Map<string, () => void>()
  const newSessionFromChat = vi.fn()
  const newProjectSession = vi.fn()
  useAppShortcuts({
    phase: ref("chat"),
    newSessionFromChat,
    newProjectSession,
    shortcuts: {
      dispatchShortcut: vi.fn(),
      registerShortcutHandler: (name, handler) => {
        handlers.set(name, handler)
        return () => {}
      },
    },
  } as unknown as Parameters<typeof useAppShortcuts>[0])
  handlers.get("app.newSession")!()
  expect(newSessionFromChat).toHaveBeenCalledOnce()
  expect(newProjectSession).not.toHaveBeenCalled()
})
