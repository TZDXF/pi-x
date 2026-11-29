/**
 * 界面缩放（TZD-168）的纯逻辑：键位匹配、步进与边界、偏好值解析。
 *
 * 这里刻意不 import 任何运行环境模块（webview / 传输层 / 平台探测），
 * 因此键位与数值规则可以直接单测；偏好持久化与 webview 落地在 `uiZoom.ts`。
 *
 * 键位口径（见 `SHORTCUT_ACTION_DEFS` 的 `app.zoomIn` / `app.zoomOut` / `app.zoomReset`）：
 * 1. 组合键字符串以 `+` 分段，因此键位一律写 `=`，绝不写 `+`（`ctrl++` 无法分段，
 *    也会让 `formatComboParts` 显示成空片段）。
 * 2. 实际按键可能是 `=`（Ctrl+=）、`+`（Shift+=）或小键盘的 `+`/`-`/`=`：
 *    `+` 归一成 `=`，并同时给出「带 Shift」与「不带 Shift」两种候选，
 *    这样 `ctrl+=` 与 `ctrl+shift+=` 两种绑定都能命中同一颗物理键。
 * 3. Ctrl 与 Cmd（meta）互为变体：macOS 上两套都生效，Windows 上 meta 变体
 *    对应 Win 键组合，实际不会被按下，因此不需要按平台分支（不 sniff UA）。
 */

export type UiZoomAction = "in" | "out" | "reset"

/** 百分比口径：100 表示 100%。默认、步进与边界。 */
export const UI_ZOOM_DEFAULT_PERCENT = 100
export const UI_ZOOM_MIN_PERCENT = 50
export const UI_ZOOM_MAX_PERCENT = 200
export const UI_ZOOM_STEP_PERCENT = 10

const MODIFIER_ORDER = ["ctrl", "alt", "shift", "meta"] as const

export interface UiZoomBindings {
  zoomIn: string
  zoomOut: string
  zoomReset: string
}

function canonicalCombo(modifiers: readonly string[], key: string): string {
  const ordered = MODIFIER_ORDER.filter(modifier => modifiers.includes(modifier))
  return [...ordered, key].join("+")
}

function splitCombo(combo: string): { modifiers: string[]; key: string } | null {
  if (!combo) return null
  const parts = combo.split("+")
  const key = parts.pop() ?? ""
  if (!key) return null
  return { modifiers: parts, key }
}

/** 事件的 key 归一：`+`（Shift+= / 小键盘加号）按 `=` 绑定，空格沿用既有写法。 */
function normalizeEventKey(key: string): string {
  if (key === "+") return "="
  if (key === " ") return "space"
  return key.toLowerCase()
}

/**
 * 一次 keydown 可能对应的缩放组合键。
 *
 * 修饰键顺序与 `comboFromEvent` 一致；`+` 会额外产出一个「去掉 Shift」的候选，
 * 因为那颗物理键不带 Shift 时 `event.key` 就是 `=`。
 */
export function eventZoomCombos(event: {
  key: string
  ctrlKey: boolean
  altKey: boolean
  shiftKey: boolean
  metaKey: boolean
  isComposing: boolean
}): string[] {
  if (event.isComposing) return []
  if (typeof event.key !== "string" || !event.key) return []
  const rawKey = event.key
  const key = normalizeEventKey(rawKey)
  if (!key) return []
  const modifiers: string[] = []
  if (event.ctrlKey) modifiers.push("ctrl")
  if (event.altKey) modifiers.push("alt")
  if (event.shiftKey) modifiers.push("shift")
  if (event.metaKey) modifiers.push("meta")
  // 裸键永不触发缩放：既避免在输入框里抢字，也与 `dispatchShortcut` 的可编辑目标规则一致。
  if (!modifiers.length) return []
  const combos = [canonicalCombo(modifiers, key)]
  // Shift 变体：`+` 与 `=` 是同一颗物理键（Shift+= 的 key 是 `+`，个别布局/小键盘仍报 `=`），
  // 两种上报都同时尝试「带 Shift」与「不带 Shift」的绑定。
  if (event.shiftKey && (rawKey === "+" || rawKey === "=")) {
    combos.push(
      canonicalCombo(
        modifiers.filter(modifier => modifier !== "shift"),
        key,
      ),
    )
  }
  return combos
}

/**
 * 同一个绑定的 Ctrl / Cmd 互换变体。
 * macOS 惯用 Cmd，而本应用既有快捷键统一写 `ctrl`：两套都认最省事。
 */
export function modifierVariants(combo: string): string[] {
  const parsed = splitCombo(combo)
  if (!parsed) return []
  const variants = [canonicalCombo(parsed.modifiers, parsed.key)]
  const swapped = parsed.modifiers.map(modifier =>
    modifier === "ctrl" ? "meta" : modifier === "meta" ? "ctrl" : modifier,
  )
  const swappedCombo = canonicalCombo(swapped, parsed.key)
  if (swappedCombo !== variants[0]) variants.push(swappedCombo)
  return variants
}

/** 命中哪个缩放动作；未命中返回 null。未绑定的动作（空 combo）不参与匹配。 */
export function matchUiZoomAction(combos: readonly string[], bindings: UiZoomBindings): UiZoomAction | null {
  if (!combos.length) return null
  for (const [action, combo] of Object.entries(bindings) as [keyof UiZoomBindings, string][]) {
    if (!combo) continue
    const variants = modifierVariants(combo)
    if (combos.some(candidate => variants.includes(candidate))) {
      return action === "zoomIn" ? "in" : action === "zoomOut" ? "out" : "reset"
    }
  }
  return null
}

/** 只做整数化与边界夹紧，不重建步进，避免把恢复的中间值改成另一档。 */
export function clampZoomPercent(percent: number): number {
  if (!Number.isFinite(percent)) return UI_ZOOM_DEFAULT_PERCENT
  const rounded = Math.round(percent)
  return Math.min(UI_ZOOM_MAX_PERCENT, Math.max(UI_ZOOM_MIN_PERCENT, rounded))
}

/** 下一步缩放值：单调、边界处静默停住（返回值不变即表示已到边界）。 */
export function nextZoomPercent(current: number, action: UiZoomAction): number {
  if (action === "reset") return UI_ZOOM_DEFAULT_PERCENT
  const base = clampZoomPercent(current)
  return clampZoomPercent(base + (action === "in" ? UI_ZOOM_STEP_PERCENT : -UI_ZOOM_STEP_PERCENT))
}

/**
 * 读取持久化的 `uiZoom` 偏好：值域是 50–200 的整数百分比。
 * 缺失、非数字、越界一律回落到 100%（不接受「1.5 表示 150%」这种二义写法）；
 * 范围内的非整数四舍五入到最近一档，避免手改配置后停在半档。
 */
export function parseZoomPercent(raw: string | null | undefined): number {
  if (raw === null || raw === undefined) return UI_ZOOM_DEFAULT_PERCENT
  const trimmed = String(raw).trim()
  if (!trimmed) return UI_ZOOM_DEFAULT_PERCENT
  const value = Number(trimmed)
  if (!Number.isFinite(value)) return UI_ZOOM_DEFAULT_PERCENT
  if (value < UI_ZOOM_MIN_PERCENT || value > UI_ZOOM_MAX_PERCENT) return UI_ZOOM_DEFAULT_PERCENT
  return Math.round(value)
}

// ---- macOS 窗口 chrome 的几何（TZD-168 成员追加：缩放时红绿灯要对得上） ----
//
// 平台事实：webview 的 page zoom 只缩放 CSS px，**不影响** AppKit 画的窗口红绿灯。
// 所以 `--titlebar-height` / `--titlebar-lead` 若原样写入 CSS px，会被 page zoom 一起
// 放大/缩小：50% 时标题栏只剩 14pt（灯比栏还"高"），200% 时变成 56pt（灯贴在栏最上沿），
// 50% 的 lead 也从 76pt 缩到 38pt，自绘按钮直接压到绿灯上。
//
// 因此 macOS 上把这两个基准尺寸按缩放因子**反向**折算（见 `src/styles/base.css` 的
// `calc(28px / var(--ui-zoom-factor))`），渲染到屏幕上的 device px 恒定，红绿灯始终
// 与标题栏垂直居中；这与 Safari / Chrome 的 page zoom 一致：内容缩放，窗口 chrome 不动。

/** 100% 缩放下的 macOS 标题栏高度（CSS px，设计态）。 */
export const MACOS_TITLEBAR_HEIGHT_CSS_PX = 28
/** 100% 缩放下的 macOS 红绿灯占位宽度（CSS px）：AppKit 从 x=9 画三颗 14pt 按钮。 */
export const MACOS_TITLEBAR_LEAD_CSS_PX = 76

export interface ChromeMetrics {
  /** page zoom 因子（1 = 100%）：CSS px 渲染时会乘以它。 */
  factor: number
  /** 反向折算后的标题栏高度（CSS px）：page zoom 后仍是 28pt。 */
  titlebarHeight: number
  /** 反向折算后的红绿灯占位（CSS px）：page zoom 后仍留出原生红绿灯的宽度。 */
  titlebarLead: number
}

/**
 * 缩放百分比 → macOS 窗口 chrome 的反向折算尺寸。
 *
 * 越界与非法值先按 `clampZoomPercent` 处理（NaN / Infinity 回落到 100%），因此返回值
 * 恒为有限的 0.5–2 因子，不会写出 `calc()` 除零的无效声明。
 */
export function chromeMetrics(percent: number): ChromeMetrics {
  const factor = clampZoomPercent(percent) / 100
  return {
    factor,
    titlebarHeight: MACOS_TITLEBAR_HEIGHT_CSS_PX / factor,
    titlebarLead: MACOS_TITLEBAR_LEAD_CSS_PX / factor,
  }
}

/** 序列化成整数百分比字符串，写回时同样夹紧边界。 */
export function serializeZoomPercent(percent: number): string {
  return String(clampZoomPercent(percent))
}
