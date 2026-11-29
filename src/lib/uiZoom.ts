/**
 * 整体界面缩放（TZD-168）。
 *
 * 三条线分工明确：
 * 1. 纯规则（键位候选、步进与边界、偏好值解析）在 `uiZoomKeys.ts`，可以直接单测；
 * 2. 偏好持久化走 `createConfigPreference`（`preferences.uiZoom`，整数百分比 50–200），
 *    写入是乐观的：落盘失败只告警，界面上的缩放已经生效；
 * 3. 落地是 webview 原生 page zoom（后端 `set_webview_zoom` → WRY `set_zoom`，1.0 = 100%），
 *    因此对话框、侧栏、代码块与终端外壳一起等比变化。浏览器预览与远程端没有这个
 *    能力：`setWebviewZoom` 在 `isDesktop` 为假时直接 resolve，界面保持 100%（不做 CSS
 *    缩放降级：远程端与桌面端表现不一致会比「远端不能缩放」更难解释）。
 *
 * 为什么要「自己处理键位」而不是只注册到 `dispatchShortcut`：缩放在设置页、欢迎页
 * 与弹窗打开时都该有效，而中央派发器在非会话页与 dialog 打开时被主动抑制。
 * 动作仍登记在 `SHORTCUT_ACTION_DEFS`，所以设置页能看见、能改、能做冲突检测。
 */
import { createConfigPreference } from "@/lib/configPreference"
import { isShortcutModified, isZoomActionId, resolveShortcut, shortcutCombo } from "@/lib/shortcuts"
import {
  chromeMetrics,
  clampZoomPercent,
  eventZoomCombos,
  matchUiZoomAction,
  nextZoomPercent,
  parseZoomPercent,
  serializeZoomPercent,
  UI_ZOOM_DEFAULT_PERCENT,
  type ChromeMetrics,
  type UiZoomAction,
  type UiZoomBindings,
} from "@/lib/uiZoomKeys"

/** 偏好键名：后端 `app_preference_set` 的白名单需同步（src-tauri/src/commands/config.rs）。 */
export const UI_ZOOM_PREFERENCE_KEY = "uiZoom"

function zoomBindings(): UiZoomBindings {
  return {
    zoomIn: shortcutCombo("app.zoomIn"),
    zoomOut: shortcutCombo("app.zoomOut"),
    zoomReset: shortcutCombo("app.zoomReset"),
  }
}

/** 已写到 webview 的百分比：同步由每次偏好变更触发，避免重复下同一笔命令。 */
let appliedPercent: number | null = null
/** 最近一笔 webview 命令：只为测试等它排空，生产路径不需要等待。 */
let pendingApply: Promise<void> = Promise.resolve()

/**
 * 把百分比写到主窗口 webview；浏览器预览与远程端在 `setWebviewZoom` 内直接返回。
 *
 * `appliedPercent` 只是去重：命令**成功**后才保留，失败就置空 —— 下一笔同值变更（外部快照、
 * 重新恢复偏好）会因此重试，而不是让「偏好里的百分比」与「界面缩放」长期不一致。
 */
function applyToWebview(percent: number) {
  if (appliedPercent === percent) return
  appliedPercent = percent
  pendingApply = pendingApply
    .then(() => import("@/api/client/config"))
    .then(({ setWebviewZoom }) => setWebviewZoom(percent / 100))
    .catch(error => {
      // `setWebviewZoom` 不吞错（只有非桌面端才 resolve），所以这里能真正看到 IPC 失败。
      appliedPercent = null
      console.warn("[pi] failed to apply interface zoom:", error)
    })
}

/** `--ui-zoom-factor` 的变量名：CSS 与测试共用。 */
const UI_ZOOM_FACTOR_VAR = "--ui-zoom-factor"

/**
 * 把当前缩放因子写到根元素（`--ui-zoom-factor`），供 macOS 的窗口 chrome 反向折算。
 *
 * 为什么要写：page zoom 只缩放 CSS px，AppKit 的原生红绿灯不受影响。若标题栏按原尺寸
 * 写 CSS px，缩放后标题栏会变高/变矮而灯不动（50% 时栏比灯矮、200% 时灯贴到栏最上沿），
 * 50% 时 `--titlebar-lead` 也缩到 38pt，自绘按钮会压到绿灯上。`src/styles/base.css` 的
 * `:root[data-platform="macos"]` 用 `calc(28px / var(--ui-zoom-factor))` 把它折回去，
 * 渲染到屏幕的 device px 恒定 → 红绿灯始终与标题栏垂直居中，也与 Safari / Chrome 的
 * page zoom（内容缩放、chrome 不动）一致。非 macOS 平台不引用这个变量，写它无副作用；
 * 浏览器预览 / 远程端恒为 1，行为与今天完全一样。
 *
 * 首帧前必须有值：`main.ts` 在 `createApp` 之前 `await import("./lib/uiZoom")`，而
 * `createConfigPreference` 在创建时立刻 `sync()` 一次（调用这里的 `onChange`），
 * 所以第一帧就是已对齐的状态，不会先按 100% 画一次再跳。
 */
function syncChromeMetrics(percent: number): ChromeMetrics {
  const metrics = chromeMetrics(percent)
  if (typeof document !== "undefined") {
    document.documentElement.style.setProperty(UI_ZOOM_FACTOR_VAR, String(metrics.factor))
  }
  return metrics
}

/** 当前窗口 chrome 的折算结果（设置页/测试读这里；也用于断言首帧顺序）。 */
export function uiZoomChromeMetrics(percent = uiZoomPercent.value): ChromeMetrics {
  return chromeMetrics(percent)
}

/** 等待已排队的缩放命令落地（测试用；生产路径不阻塞）。 */
export function flushUiZoom(): Promise<void> {
  return pendingApply
}

const preference = createConfigPreference<number>({
  key: UI_ZOOM_PREFERENCE_KEY,
  defaultValue: UI_ZOOM_DEFAULT_PERCENT,
  read: parseZoomPercent,
  serialize: serializeZoomPercent,
  // 创建时、每次写入与外部快照（另一窗口 / 远程端）都会触发，缩放始终跟随偏好。
  onChange: value => {
    // 先钉住窗口 chrome（同步、无 IPC），再下发 webview 缩放。
    syncChromeMetrics(value)
    applyToWebview(value)
  },
})

/** 当前缩放百分比（100 表示 100%）；设置页与测试读这里。 */
export const uiZoomPercent = preference.value

// 创建偏好时 `sync()` 已经写过一次；这里再写一次是为「偏好读取被前置初始化短路」与
// 热更新重载模块两种情况兜底，保证根元素上的因子不会缺失（默认 1 = 今天的行为）。
syncChromeMetrics(uiZoomPercent.value)

/**
 * 一次缩放动作：先夹紧下一步（边界处静默停住），值没变就不写偏好，
 * 免得在边界上反复按键把 config.json 无意义地重写一遍。
 */
export async function applyUiZoomAction(action: UiZoomAction, current = uiZoomPercent.value) {
  const base = clampZoomPercent(current)
  const next = nextZoomPercent(base, action)
  // 到边界 / 已经 100% 再按重置：静默停住，不报错、不弹 toast，也不重写偏好。
  if (next === base) return
  await preference.set(next)
}

/**
 * 窗口级缩放键处理器：命中返回 true（事件已被消费）。
 * 调用方应在会话阶段 / dialog 抑制判断**之前**调用。
 *
 * **用户显式绑定优先**：`eventZoomCombos` 对物理 `+` 会同时产出 `ctrl+shift+=` 与
 * `ctrl+=`，而 `app.zoomIn` 默认就是 `ctrl+=`。若这颗**精确** combo 被某个非缩放动作占着
 * 且该动作来自用户覆盖（`isShortcutModified`），就把键让给中央派发器 —— 新增的默认缩放
 * 绑定不能静默抢走用户已有的键位。
 * 用户没占时缩放照旧生效：未占 `ctrl+shift+=` 与 `ctrl+=` 时，两套变体都仍然放大。
 *
 * 代价：dialog 打开 / 非会话页时，被让出的那颗键既不缩放也不触发动作（那两种上下文里
 * 中央派发器本来就被抑制）。
 *
 * 缩放的 Shift 变体不改变 `comboFromEvent`，也不改变派发位置。
 */
export function dispatchUiZoomKeydown(event: KeyboardEvent): boolean {
  const combos = eventZoomCombos(event)
  if (!combos.length) return false
  const action = matchUiZoomAction(combos, zoomBindings())
  if (!action) return false
  // 精确命中优先于 Shift 变体：被用户改过的非缩放绑定占住这颗键时，让给中央派发器。
  for (const combo of combos) {
    const owner = resolveShortcut(combo)
    if (owner && !isZoomActionId(owner) && isShortcutModified(owner)) return false
  }
  event.preventDefault()
  void applyUiZoomAction(action)
  return true
}
