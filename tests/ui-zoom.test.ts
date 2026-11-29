import { afterEach, expect, test, vi } from "vitest"
import { readFileSync } from "node:fs"
import {
  chromeMetrics,
  clampZoomPercent,
  eventZoomCombos,
  matchUiZoomAction,
  modifierVariants,
  nextZoomPercent,
  parseZoomPercent,
  serializeZoomPercent,
  UI_ZOOM_DEFAULT_PERCENT,
  UI_ZOOM_MAX_PERCENT,
  UI_ZOOM_MIN_PERCENT,
  UI_ZOOM_STEP_PERCENT,
} from "@/lib/uiZoomKeys"

const defaults = { zoomIn: "ctrl+=", zoomOut: "ctrl+-", zoomReset: "ctrl+0" }

function keyEvent(key: string, mods: Record<string, boolean> = {}) {
  return {
    key,
    ctrlKey: !!mods.ctrl,
    altKey: !!mods.alt,
    shiftKey: !!mods.shift,
    metaKey: !!mods.meta,
    isComposing: !!mods.composing,
  }
}

// ---- 键位匹配（TZD-168 验收判据 1/5） ----

test("zoom keys match Ctrl variants, Shift-+ and numpad keys", () => {
  // 成员要求的 Ctrl+-：主键区减号。
  expect(matchUiZoomAction(eventZoomCombos(keyEvent("-", { ctrl: true })), defaults)).toBe("out")
  // Ctrl+= 与 Ctrl+Shift+=（event.key 是 "+"，且 Sheft 也算在 combo 里）。
  expect(matchUiZoomAction(eventZoomCombos(keyEvent("=", { ctrl: true })), defaults)).toBe("in")
  expect(matchUiZoomAction(eventZoomCombos(keyEvent("+", { ctrl: true, shift: true })), defaults)).toBe("in")
  // 小键盘：加号/减号/等号都是单字符 key，走同一条归一规则。
  expect(matchUiZoomAction(eventZoomCombos(keyEvent("+", { ctrl: true })), defaults)).toBe("in")
  expect(matchUiZoomAction(eventZoomCombos(keyEvent("=", { ctrl: true, shift: true })), defaults)).toBe("in")
  // Ctrl+0 重置。
  expect(matchUiZoomAction(eventZoomCombos(keyEvent("0", { ctrl: true })), defaults)).toBe("reset")
})

test("Cmd (meta) is an interchangeable variant of Ctrl, in both directions", () => {
  expect(modifierVariants("ctrl+-")).toEqual(["ctrl+-", "meta+-"])
  expect(modifierVariants("meta+=")).toEqual(["meta+=", "ctrl+="])
  // 变体沿用 comboFromEvent 的规范顺序（ctrl, alt, shift, meta）。
  expect(modifierVariants("ctrl+shift+=")).toEqual(["ctrl+shift+=", "shift+meta+="])
  // 无修饰键的绑定不会被换成同一个组合。
  expect(modifierVariants("-")).toEqual(["-"])
  expect(modifierVariants("")).toEqual([])

  for (const combo of ["-", "=", "0"]) {
    expect(matchUiZoomAction(eventZoomCombos(keyEvent(combo, { meta: true })), defaults)).not.toBeNull()
  }
  // Ctrl 与 Cmd 同时按下时不产生命中（避免双修饰键被静默当成缩放）。
  expect(matchUiZoomAction(eventZoomCombos(keyEvent("-", { ctrl: true, meta: true })), defaults)).toBeNull()
})

test("bare keys, IME input, other keys and missing modifiers never zoom", () => {
  expect(eventZoomCombos(keyEvent("-", {}))).toEqual([])
  expect(eventZoomCombos(keyEvent("+", { shift: true }))).toEqual(["shift+=", "="])
  expect(matchUiZoomAction(eventZoomCombos(keyEvent("+", { shift: true })), defaults)).toBeNull()
  expect(eventZoomCombos(keyEvent("-", { ctrl: true, composing: true }))).toEqual([])
  expect(eventZoomCombos(keyEvent("", { ctrl: true }))).toEqual([])
  expect(matchUiZoomAction(eventZoomCombos(keyEvent("k", { ctrl: true })), defaults)).toBeNull()
  expect(matchUiZoomAction([], defaults)).toBeNull()
  expect(matchUiZoomAction(["ctrl++"], defaults)).toBeNull()
})

test("Alt/Option combinations stay distinct and unbound actions are ignored", () => {
  expect(matchUiZoomAction(eventZoomCombos(keyEvent("-", { ctrl: true, alt: true })), defaults)).toBeNull()
  // 未绑定（空 combo）的动作不匹配任何键。
  expect(matchUiZoomAction(eventZoomCombos(keyEvent("-", { ctrl: true })), { ...defaults, zoomOut: "" })).toBeNull()
})

test("a rebound zoom action follows the stored combo", () => {
  const custom = { zoomIn: "ctrl+shift+=", zoomOut: "ctrl+alt+-", zoomReset: "meta+0" }
  expect(matchUiZoomAction(eventZoomCombos(keyEvent("+", { ctrl: true, shift: true })), custom)).toBe("in")
  expect(matchUiZoomAction(eventZoomCombos(keyEvent("=", { ctrl: true })), custom)).toBeNull()
  expect(matchUiZoomAction(eventZoomCombos(keyEvent("-", { ctrl: true, alt: true })), custom)).toBe("out")
  // 存储的 meta 绑定同样接受 Ctrl 变体（macOS 上两套都认）。
  expect(matchUiZoomAction(eventZoomCombos(keyEvent("0", { ctrl: true })), custom)).toBe("reset")
})

// ---- 步进与边界（验收判据 2） ----

test("zoom steps are monotonic and clamp silently at 50%/200%", () => {
  let percent = UI_ZOOM_DEFAULT_PERCENT
  for (let i = 0; i < 20; i++) {
    const next = nextZoomPercent(percent, "in")
    if (next === percent) break
    expect(next).toBe(percent + UI_ZOOM_STEP_PERCENT)
    percent = next
  }
  expect(percent).toBe(UI_ZOOM_MAX_PERCENT)
  // 到边界后继续按同一个键：值不变（静默停住，不报错）。
  expect(nextZoomPercent(UI_ZOOM_MAX_PERCENT, "in")).toBe(UI_ZOOM_MAX_PERCENT)

  percent = UI_ZOOM_DEFAULT_PERCENT
  for (let i = 0; i < 20; i++) {
    const next = nextZoomPercent(percent, "out")
    if (next === percent) break
    expect(next).toBe(percent - UI_ZOOM_STEP_PERCENT)
    percent = next
  }
  expect(percent).toBe(UI_ZOOM_MIN_PERCENT)
  expect(nextZoomPercent(UI_ZOOM_MIN_PERCENT, "out")).toBe(UI_ZOOM_MIN_PERCENT)
})

test("reset returns to exactly 100% and stepping back and forth is symmetric", () => {
  expect(nextZoomPercent(170, "reset")).toBe(100)
  expect(nextZoomPercent(50, "reset")).toBe(100)
  expect(nextZoomPercent(100, "reset")).toBe(100)
  // 上一步与下一步互逆，100% 一定落在步进网格上。
  expect(nextZoomPercent(nextZoomPercent(100, "in"), "out")).toBe(100)
  // 越界的当前值先夹紧再步进。
  expect(nextZoomPercent(999, "out")).toBe(UI_ZOOM_MAX_PERCENT - UI_ZOOM_STEP_PERCENT)
  expect(nextZoomPercent(-5, "in")).toBe(UI_ZOOM_MIN_PERCENT + UI_ZOOM_STEP_PERCENT)
  expect(nextZoomPercent(Number.NaN, "in")).toBe(UI_ZOOM_DEFAULT_PERCENT + UI_ZOOM_STEP_PERCENT)
})

test("clamp and serialization keep the stored value inside the allowed range", () => {
  expect(clampZoomPercent(50)).toBe(50)
  expect(clampZoomPercent(49)).toBe(50)
  expect(clampZoomPercent(201)).toBe(200)
  expect(clampZoomPercent(100.4)).toBe(100)
  expect(clampZoomPercent(Number.POSITIVE_INFINITY)).toBe(100)
  expect(serializeZoomPercent(110)).toBe("110")
  expect(serializeZoomPercent(500)).toBe("200")
})

// ---- macOS 窗口 chrome 的几何（TZD-168 追加：缩放时红绿灯要对得上） ----

test("chromeMetrics folds the titlebar back by the zoom factor so the traffic lights stay put", () => {
  // 平台事实：page zoom 只缩放 CSS px，AppKit 的原生红绿灯不受影响。所以标题栏高度与
  // 红绿灯占位必须按缩放反向折算，渲染到屏幕的 device px 才恒定（dpr = 2）：
  //   50%  → 56px CSS → 56 device px，与 100% 的设计态一致
  //   200% → 14px CSS → 28 device px，仍然够放 27 device px 高的三颗灯
  expect(chromeMetrics(50)).toEqual({ factor: 0.5, titlebarHeight: 56, titlebarLead: 152 })
  expect(chromeMetrics(100)).toEqual({ factor: 1, titlebarHeight: 28, titlebarLead: 76 })
  expect(chromeMetrics(160)).toEqual({ factor: 1.6, titlebarHeight: 17.5, titlebarLead: 47.5 })
  expect(chromeMetrics(200)).toEqual({ factor: 2, titlebarHeight: 14, titlebarLead: 38 })

  // 渲染到屏幕的 device px 恒定：标题栏 56、lead 152，四档都一样。
  for (const percent of [50, 100, 160, 200]) {
    const metrics = chromeMetrics(percent)
    expect(Math.round(metrics.titlebarHeight * metrics.factor * 2)).toBe(56)
    expect(Math.round(metrics.titlebarLead * metrics.factor * 2)).toBe(152)
  }

  // 非法值回落到 100%（不能写出除零的 calc 值）。
  expect(chromeMetrics(Number.NaN)).toEqual(chromeMetrics(100))
  expect(chromeMetrics(Number.POSITIVE_INFINITY)).toEqual(chromeMetrics(100))
  // 越界先夹紧：低于 50% 按 50%、高于 200% 按 200%，不会出现把标题栏折成负数的因子。
  expect(chromeMetrics(10)).toEqual(chromeMetrics(50))
  expect(chromeMetrics(300)).toEqual(chromeMetrics(200))
})

// ---- 偏好值解析 / 回落（验收判据 4） ----

test("uiZoom parsing falls back to 100% for missing, invalid and out-of-range values", () => {
  expect(parseZoomPercent("150")).toBe(150)
  expect(parseZoomPercent(undefined)).toBe(100)
  expect(parseZoomPercent(null)).toBe(100)
  expect(parseZoomPercent("")).toBe(100)
  expect(parseZoomPercent("abc")).toBe(100)
  // 二义写法不猜：越界、比例式、非整数浮点一律回落到 100%。
  expect(parseZoomPercent("10")).toBe(100)
  expect(parseZoomPercent("300")).toBe(100)
  expect(parseZoomPercent("1.5")).toBe(100)
  expect(parseZoomPercent("100.6")).toBe(101)
})

// ---- 偏好 + 落地：模块接线（验收判据 4/6） ----

const mocks = vi.hoisted(() => ({
  preferences: {} as Record<string, string>,
  writes: [] as { key: string; value: string }[],
  zoom: [] as number[],
  /** 让前 N 次 `set_webview_zoom` 失败（模拟一次 IPC 故障）。 */
  zoomFailures: 0,
  /** 按事件名登记的监听器（`app-config-changed` 用来模拟外部快照）。 */
  listeners: new Map<string, (event: { payload: any }) => void>(),
  /** 浏览器预览 / 远程端：`isDesktop` 为假时不应下发 webview 命令。 */
  desktop: true,
}))

vi.mock("@/api/transport", () => ({
  get isDesktop() {
    return mocks.desktop
  },
  invoke: async (command: string, args: Record<string, unknown>) => {
    if (command === "app_config_get") return { preferences: { ...mocks.preferences }, preferencesRevision: 1 }
    if (command === "app_preference_set") {
      mocks.writes.push({ key: args.key as string, value: args.value as string })
      mocks.preferences[args.key as string] = args.value as string
    }
    if (command === "set_webview_zoom") {
      mocks.zoom.push(args.scaleFactor as number)
      if (mocks.zoomFailures > 0) {
        mocks.zoomFailures -= 1
        throw new Error("webview zoom failed")
      }
    }
    return undefined
  },
  listen: async (name: string, handler: (event: { payload: any }) => void) => {
    mocks.listeners.set(name, handler)
    return () => {}
  },
}))

afterEach(() => {
  vi.unstubAllGlobals()
})

async function zoomHarness(stored: Record<string, string>, previous?: typeof import("@/lib/uiZoom")) {
  mocks.preferences = { ...stored }
  mocks.writes = []
  mocks.zoom = []
  mocks.zoomFailures = 0
  mocks.listeners.clear()
  mocks.desktop = true
  // uiZoom 的偏好是模块级状态：每轮重新加载，避免沿用上一轮的已生效值。
  vi.resetModules()
  const { initializeConfigPreferences } = await import("@/lib/configPreference")
  await initializeConfigPreferences()
  const zoom = await import("@/lib/uiZoom")
  await previous?.flushUiZoom()
  return zoom
}

test("restoring uiZoom applies the saved level to the webview", async () => {
  const zoom = await zoomHarness({ uiZoom: "130" })
  await zoom.flushUiZoom()
  expect(zoom.uiZoomPercent.value).toBe(130)
  expect(mocks.zoom).toEqual([1.3])
})

test("zoom actions step, stop at the bounds and persist as integers", async () => {
  const zoom = await zoomHarness({})

  await zoom.applyUiZoomAction("in")
  await zoom.flushUiZoom()
  expect(zoom.uiZoomPercent.value).toBe(110)
  expect(mocks.writes.at(-1)).toEqual({ key: "uiZoom", value: "110" })
  expect(mocks.zoom).toEqual([1, 1.1])

  await zoom.applyUiZoomAction("out")
  await zoom.flushUiZoom()
  expect(zoom.uiZoomPercent.value).toBe(100)
  expect(mocks.zoom).toEqual([1, 1.1, 1])

  // 已到 100% 时重置不重写偏好。
  mocks.writes = []
  await zoom.applyUiZoomAction("reset")
  expect(mocks.writes).toEqual([])

  // 一直按到上界：值停在 200，最后一次写入就是 200。
  mocks.writes = []
  for (let i = 0; i < 20; i++) await zoom.applyUiZoomAction("in")
  await zoom.flushUiZoom()
  expect(zoom.uiZoomPercent.value).toBe(200)
  expect(mocks.writes.at(-1)).toEqual({ key: "uiZoom", value: "200" })
  expect(mocks.writes.length).toBeLessThan(20)
})

test("an invalid stored uiZoom falls back to 100% and is not applied", async () => {
  const zoom = await zoomHarness({ uiZoom: "999" })
  await zoom.flushUiZoom()
  expect(zoom.uiZoomPercent.value).toBe(100)
  expect(mocks.zoom).toEqual([1])
})

test("dispatch consumes a default zoom key and ignores unrelated keys", async () => {
  const zoom = await zoomHarness({})
  const preventDefault = vi.fn()
  const event = { ...keyEvent("-", { ctrl: true }), preventDefault }
  expect(zoom.dispatchUiZoomKeydown(event as unknown as KeyboardEvent)).toBe(true)
  expect(preventDefault).toHaveBeenCalledOnce()
  await zoom.flushUiZoom()
  expect(zoom.uiZoomPercent.value).toBe(90)

  const unrelated = { ...keyEvent("k", { ctrl: true }), preventDefault: vi.fn() }
  expect(zoom.dispatchUiZoomKeydown(unrelated as unknown as KeyboardEvent)).toBe(false)
  expect(unrelated.preventDefault).not.toHaveBeenCalled()

  // 输入框里也照样缩放：缩放是窗口级能力，不经过可编辑目标判断。
  const editable = { ...keyEvent("=", { ctrl: true }), preventDefault: vi.fn(), target: { closest: () => ({}) } }
  expect(zoom.dispatchUiZoomKeydown(editable as unknown as KeyboardEvent)).toBe(true)
})

test("a failed webview command is retried by the next sync of the same level", async () => {
  // 一次 IPC 失败不能让「偏好里的百分比」与「界面缩放」长期不一致：`setWebviewZoom`
  // 不吞错，`appliedPercent` 被置空，下一笔同值同步（外部快照 / 重新恢复）会重试。
  const zoom = await zoomHarness({ uiZoom: "120" })
  // 让首次下发失败（`zoomHarness` 会把计数器归零，所以要在它之后设置）。
  mocks.zoomFailures = 1
  await zoom.flushUiZoom()
  expect(zoom.uiZoomPercent.value).toBe(120)
  // 首次下发失败，界面没被设置（命令抛错）。
  expect(mocks.zoom).toEqual([1.2])

  // 外部快照再次给出同一个 120：应重新下发，而不是被 appliedPercent 的去重挡掉。
  await vi.waitFor(() =>
    expect(mocks.listeners.has("pi://app-config-changed"), "config listener must subscribe").toBe(true),
  )
  mocks.listeners.get("pi://app-config-changed")!({ payload: { preferences: { uiZoom: "120" } } })
  await zoom.flushUiZoom()
  // 第二次真的重下发了（不是被 appliedPercent 的去重挡掉）。
  expect(mocks.zoom).toEqual([1.2, 1.2])
  await zoom.flushUiZoom()
}, 10000)

test("a user binding on `ctrl+shift+=` beats the zoom Shift variant (real dispatch order)", async () => {
  // 真实顺序：先 `dispatchUiZoomKeydown`，再 `dispatchShortcut`（与 useAppShortcuts 一致）。
  // 存储里的旧 `ctrl+shift++` 归一成 `ctrl+shift+=`，而 `app.zoomIn` 默认是 `ctrl+=`；
  // 缩放不能把用户这颗键静默吃掉（TZD-168 复验 P1 残留）。
  const store: Record<string, string> = {
    uiZoom: "100",
    shortcuts: JSON.stringify({ "app.archives": "ctrl+shift++" }),
  }
  const zoom = await zoomHarness(store)
  const { dispatchShortcut, registerShortcutHandler } = await import("@/lib/shortcuts")
  let archiveHits = 0
  registerShortcutHandler("app.archives", () => archiveHits++)

  const pressed = { ...keyEvent("+", { ctrl: true, shift: true }), preventDefault: vi.fn() }
  const zoomConsumed = zoom.dispatchUiZoomKeydown(pressed as unknown as KeyboardEvent)
  if (!zoomConsumed) dispatchShortcut(pressed as unknown as KeyboardEvent)
  await zoom.flushUiZoom()

  // 缩放既没消费也没自己 preventDefault（是中央派发器接手后才 preventDefault 的）。
  expect(zoomConsumed).toBe(false)
  expect(archiveHits).toBe(1)
  expect(zoom.uiZoomPercent.value).toBe(100)
  expect(mocks.zoom).toEqual([1])
})

test("zoom still fires when nothing else owns the `=` family", async () => {
  // 反证的另一半：没人占这颗键时，`Ctrl+Shift+=` 必须仍然放大。
  const zoom = await zoomHarness({ uiZoom: "100" })
  const preventDefault = vi.fn()
  const pressed = { ...keyEvent("+", { ctrl: true, shift: true }), preventDefault } as unknown as KeyboardEvent
  expect(zoom.dispatchUiZoomKeydown(pressed)).toBe(true)
  expect(preventDefault).toHaveBeenCalledOnce()
  await zoom.flushUiZoom()
  expect(zoom.uiZoomPercent.value).toBe(110)

  // `ctrl+=` 也没被占时，`Ctrl+=` 同样放大。
  const plainEvent = { ...keyEvent("=", { ctrl: true }), preventDefault: vi.fn() } as unknown as KeyboardEvent
  expect(zoom.dispatchUiZoomKeydown(plainEvent)).toBe(true)
})

test("the same key reaches the action once zoomIn is rebound away from `ctrl+=`", async () => {
  // 对照组：把 `app.zoomIn` 改到 `alt+shift+z` 后，`Ctrl+Shift++` 必须命中归档。两条用例
  // 合起来坐实「是缩放的默认 Shift 变体抢键」，而不是归一出错。
  const store: Record<string, string> = {
    uiZoom: "100",
    shortcuts: JSON.stringify({ "app.archives": "ctrl+shift++", "app.zoomIn": "alt+shift+z" }),
  }
  const zoom = await zoomHarness(store)
  const { dispatchShortcut, registerShortcutHandler } = await import("@/lib/shortcuts")
  let archiveHits = 0
  registerShortcutHandler("app.archives", () => archiveHits++)

  const pressed = { ...keyEvent("+", { ctrl: true, shift: true }), preventDefault: vi.fn() } as unknown as KeyboardEvent
  expect(zoom.dispatchUiZoomKeydown(pressed)).toBe(false)
  expect(dispatchShortcut(pressed)).toBe(true)
  expect(archiveHits).toBe(1)
  expect(zoom.uiZoomPercent.value).toBe(100)
})

test("the zoom factor is written to the root element before the first frame", async () => {
  // macOS 的窗口 chrome 靠根元素上的 `--ui-zoom-factor` 反向折算（见 base.css）。
  // 这里断言「首帧前就有值」：偏好恢复那一次 `onChange` 同步就把变量写到 <html>，
  // 不是等 webview 命令回来才写（否则会先按 100% 的标题栏画一帧再跳）。
  const root = {
    props: new Map<string, string>(),
    style: {
      setProperty(name: string, value: string) {
        root.props.set(name, value)
      },
    },
  }
  vi.stubGlobal("document", { documentElement: root })

  const zoom = await zoomHarness({ uiZoom: "50" })
  // 恢复时同步写入正确的因子，此时 webview 命令还在队列里。
  expect(root.props.get("--ui-zoom-factor")).toBe("0.5")
  expect(zoom.uiZoomChromeMetrics()).toEqual({ factor: 0.5, titlebarHeight: 56, titlebarLead: 152 })
  await zoom.flushUiZoom()
  expect(mocks.zoom).toEqual([0.5])

  // 每次级别变化都跟着更新（缩放动作走偏好写入 → onChange）。
  await zoom.applyUiZoomAction("in")
  expect(root.props.get("--ui-zoom-factor")).toBe("0.6")
  await zoom.applyUiZoomAction("reset")
  expect(root.props.get("--ui-zoom-factor")).toBe("1")
})

test("browser preview keeps --ui-zoom-factor at 1 so the window chrome is unchanged there", async () => {
  const root = {
    props: new Map<string, string>(),
    style: {
      setProperty(name: string, value: string) {
        root.props.set(name, value)
      },
    },
  }
  vi.stubGlobal("document", { documentElement: root })
  mocks.desktop = false
  mocks.preferences = {}
  mocks.writes = []
  mocks.zoom = []
  mocks.zoomFailures = 0
  vi.resetModules()
  const { initializeConfigPreferences } = await import("@/lib/configPreference")
  await initializeConfigPreferences()
  const zoom = await import("@/lib/uiZoom")
  // 浏览器预览没有 page zoom：因子恒为 1，macOS 分支的 calc() 等价于原来的 28px/76px。
  expect(root.props.get("--ui-zoom-factor")).toBe("1")
  await zoom.applyUiZoomAction("in")
  expect(root.props.get("--ui-zoom-factor")).toBe("1.1")
  expect(mocks.zoom).toEqual([])
})

test("browser preview / remote keeps the preference but never touches the webview", async () => {
  mocks.desktop = false
  mocks.preferences = {}
  mocks.writes = []
  mocks.zoom = []
  mocks.zoomFailures = 0
  vi.resetModules()
  const { initializeConfigPreferences } = await import("@/lib/configPreference")
  await initializeConfigPreferences()
  const zoom = await import("@/lib/uiZoom")
  expect(zoom.uiZoomPercent.value).toBe(100)
  await zoom.applyUiZoomAction("in")
  await zoom.flushUiZoom()
  expect(zoom.uiZoomPercent.value).toBe(110)
  expect(mocks.zoom).toEqual([])
  expect(mocks.writes.at(-1)).toEqual({ key: "uiZoom", value: "110" })
})

test("the three zoom actions are registered defaults without conflicts", async () => {
  const { SHORTCUT_ACTION_DEFS, findShortcutConflict, shortcutCombo } = await import("@/lib/shortcuts")
  for (const id of ["app.zoomIn", "app.zoomOut", "app.zoomReset"] as const) {
    expect(SHORTCUT_ACTION_DEFS[id].scope).toBe("global")
    // 设置页要能显示中文/英文名称，标签 key 必须落在 shortcuts.actions 下。
    expect(SHORTCUT_ACTION_DEFS[id].labelKey).toMatch(/^shortcuts\.actions\./)
    expect(findShortcutConflict(shortcutCombo(id), id)).toBeNull()
    // 键位里不能出现 `+`：combo 以 `+` 分段，写 `+` 会破坏解析与显示。
    expect(shortcutCombo(id)).not.toMatch(/\+\+/)
  }
  expect(shortcutCombo("app.zoomIn")).toBe("ctrl+=")
  expect(shortcutCombo("app.zoomOut")).toBe("ctrl+-")
  expect(shortcutCombo("app.zoomReset")).toBe("ctrl+0")
})

test("the zoom keys are wired ahead of the phase/dialog gates in the global handler", () => {
  const handler = readFileSync(new URL("../src/composables/useAppShortcuts.ts", import.meta.url), "utf8")
  const zoomDispatch = handler.indexOf("dispatchUiZoomKeydown(event)")
  expect(zoomDispatch).toBeGreaterThan(0)
  // 缩放要在 `phase !== "chat"` 与 `ui.activeDialog` 这两道 return 之前处理。
  expect(zoomDispatch).toBeLessThan(handler.indexOf('phase.value !== "chat"'))
  expect(zoomDispatch).toBeLessThan(handler.indexOf("ui.activeDialog"))
  // 既有的 dialog 抑制保持原样。
  expect(handler).toContain("if (ui.activeDialog) return")
})

test("the macOS chrome variables are derived from the zoom factor without touching other platforms", () => {
  const css = readFileSync(new URL("../src/styles/base.css", import.meta.url), "utf8")
  const macosStart = css.indexOf(':root[data-platform="macos"]')
  expect(macosStart).toBeGreaterThan(0)
  const macosBlock = css.slice(macosStart, css.indexOf("}", macosStart))
  // macOS 分支按缩放反向折算，并由 1 兜底。
  expect(macosBlock).toContain("--ui-zoom-factor: 1")
  expect(macosBlock).toContain("calc(28px / var(--ui-zoom-factor))")
  expect(macosBlock).toContain("calc(76px / var(--ui-zoom-factor))")
  // 公共分支保持 36px / 0px：Windows、Linux 与浏览器预览不受影响。
  const commonStart = css.indexOf(":root {")
  const commonBlock = css.slice(commonStart, css.indexOf("}", commonStart))
  expect(commonBlock).toContain("--titlebar-height: 36px")
  expect(commonBlock).toContain("--titlebar-lead: 0px")
  expect(commonBlock).not.toContain("--ui-zoom-factor")
  expect(commonBlock).not.toContain("calc(")

  // 首帧无跳变：缩放模块的加载必须在 createApp 之前（与平台探测同理）。
  const main = readFileSync(new URL("../src/main.ts", import.meta.url), "utf8")
  const zoomImport = main.indexOf('await import("./lib/uiZoom")')
  expect(zoomImport).toBeGreaterThan(0)
  expect(zoomImport).toBeLessThan(main.indexOf("createApp(RemoteEntry)"))
  expect(zoomImport).toBeGreaterThan(main.indexOf("await initializeConfigPreferences()"))
})
