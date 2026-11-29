import { computed, readonly, ref } from "vue"
import { createConfigPreference } from "@/lib/configPreference"

/**
 * Central keyboard-shortcut registry.
 *
 * A shortcut is stored as a canonical combo string, e.g. "ctrl+shift+e".
 * Modifier order is fixed (ctrl, alt, shift, meta) and the key part is the
 * lowercased `KeyboardEvent.key`, so recorded combos match subsequent events
 * on the same keyboard layout. Users may rebind any configurable action;
 * overrides persist under `preferences.shortcuts` in ~/.pix/config.json.
 */

export type ShortcutScope = "global" | "chat" | "editor" | "sidebar"

export interface ShortcutActionDef {
  scope: ShortcutScope
  /** i18n key under the top-level `shortcuts.actions` section. */
  labelKey: string
  default: string
}

export const SHORTCUT_ACTION_DEFS = {
  "app.searchTasks": { scope: "global", labelKey: "shortcuts.actions.searchTasks", default: "ctrl+k" },
  "app.newSession": { scope: "global", labelKey: "shortcuts.actions.newSession", default: "ctrl+n" },
  "app.focusComposer": { scope: "global", labelKey: "shortcuts.actions.focusComposer", default: "ctrl+i" },
  "app.toggleSidebar": { scope: "global", labelKey: "shortcuts.actions.toggleSidebar", default: "ctrl+b" },
  "app.settings": { scope: "global", labelKey: "shortcuts.actions.settings", default: "ctrl+," },
  "app.schedules": { scope: "global", labelKey: "shortcuts.actions.schedules", default: "ctrl+shift+l" },
  "app.archives": { scope: "global", labelKey: "shortcuts.actions.archives", default: "ctrl+shift+h" },
  "app.prevSession": { scope: "global", labelKey: "shortcuts.actions.prevSession", default: "alt+arrowup" },
  "app.nextSession": { scope: "global", labelKey: "shortcuts.actions.nextSession", default: "alt+arrowdown" },
  // 整体界面缩放（TZD-168）。这三项由 `lib/uiZoom.ts` 在窗口级处理器里先行派发
  // （缩放要在设置页 / 欢迎页 / 弹窗打开时也生效，中央派发器在那几种情况下被抑制），
  // 但仍登记在这里，设置页因此能看到、能改、能做冲突检测。
  // 键位一律写 `=`：`+` 会破坏 combo 的 `+` 分段；物理键 `+` 由 uiZoomKeys 归一。
  "app.zoomIn": { scope: "global", labelKey: "shortcuts.actions.zoomIn", default: "ctrl+=" },
  "app.zoomOut": { scope: "global", labelKey: "shortcuts.actions.zoomOut", default: "ctrl+-" },
  "app.zoomReset": { scope: "global", labelKey: "shortcuts.actions.zoomReset", default: "ctrl+0" },
  // Intentionally unbound by default: Esc must never stop a run (TZD-134). Calling
  // <StopButton> and the RPC entries stay the primary ways out; a user who wants a
  // key records one in settings, and that saved binding keeps working.
  "chat.stop": { scope: "chat", labelKey: "shortcuts.actions.stop", default: "" },
  "chat.forkLast": { scope: "chat", labelKey: "shortcuts.actions.forkLast", default: "ctrl+shift+f" },
  "chat.copyLastAnswer": { scope: "chat", labelKey: "shortcuts.actions.copyLastAnswer", default: "ctrl+shift+c" },
  "chat.scrollTop": { scope: "chat", labelKey: "shortcuts.actions.scrollTop", default: "ctrl+home" },
  "chat.scrollBottom": { scope: "chat", labelKey: "shortcuts.actions.scrollBottom", default: "ctrl+end" },
  "chat.cycleModel": { scope: "chat", labelKey: "shortcuts.actions.cycleModel", default: "ctrl+alt+m" },
  "chat.cycleThinkingLevel": {
    scope: "chat",
    labelKey: "shortcuts.actions.cycleThinkingLevel",
    default: "ctrl+alt+t",
  },
  "editor.attachFile": { scope: "editor", labelKey: "shortcuts.actions.attachFile", default: "ctrl+shift+a" },
  "editor.toggleDelayedSend": {
    scope: "editor",
    labelKey: "shortcuts.actions.toggleDelayedSend",
    default: "ctrl+shift+d",
  },
  "sidebar.review": { scope: "sidebar", labelKey: "shortcuts.actions.review", default: "ctrl+shift+r" },
  "sidebar.files": { scope: "sidebar", labelKey: "shortcuts.actions.files", default: "ctrl+shift+e" },
  "sidebar.terminal": { scope: "sidebar", labelKey: "shortcuts.actions.terminal", default: "ctrl+`" },
  "sidebar.browser": { scope: "sidebar", labelKey: "shortcuts.actions.browser", default: "ctrl+shift+u" },
  "sidebar.closeTab": { scope: "sidebar", labelKey: "shortcuts.actions.closeTab", default: "ctrl+shift+w" },
  "sidebar.nextTab": { scope: "sidebar", labelKey: "shortcuts.actions.nextTab", default: "ctrl+pagedown" },
  "sidebar.prevTab": { scope: "sidebar", labelKey: "shortcuts.actions.prevTab", default: "ctrl+pageup" },
} as const satisfies Record<string, ShortcutActionDef>

export type ShortcutActionId = keyof typeof SHORTCUT_ACTION_DEFS

export const SHORTCUT_ACTION_IDS = Object.keys(SHORTCUT_ACTION_DEFS) as ShortcutActionId[]

/** Display-only keys handled directly by the composer; never configurable. */
export const LOCKED_SHORTCUTS = [
  { id: "editor.send", labelKey: "shortcuts.actions.send", default: "enter" },
  { id: "editor.newline", labelKey: "shortcuts.actions.newline", default: "shift+enter" },
] as const

export type LockedShortcutId = (typeof LOCKED_SHORTCUTS)[number]["id"]

const MODIFIER_ORDER = ["ctrl", "alt", "shift", "meta"] as const
const MODIFIER_KEYS = new Set<string>(MODIFIER_ORDER)

function isShortcutActionId(value: string): value is ShortcutActionId {
  return Object.prototype.hasOwnProperty.call(SHORTCUT_ACTION_DEFS, value)
}

/**
 * 读取端的旧绑定兼容。
 *
 * combo 以 `+` 分段，所以 `Shift+=` 过去可能被存成尾接 `++` 的 `ctrl+shift++`。现在
 * `comboFromEvent` 把 `+` 归一成 `=`（那颗物理键不带 Shift 时就是 `=`），若不在读取时
 * 折成同形值，这类旧存储 / 手改绑定会静默失效（设置页还会显示一个空 KeyHint）。
 * 归一**只在内存里**做，不回写磁盘。
 */
function normalizeStoredCombo(combo: string): string {
  return combo.endsWith("++") ? `${combo.slice(0, -1)}=` : combo
}

function loadOverrides(raw: string | null): Partial<Record<ShortcutActionId, string>> {
  try {
    if (!raw) return {}
    const parsed: unknown = JSON.parse(raw)
    if (typeof parsed !== "object" || parsed === null) return {}
    const overrides: Partial<Record<ShortcutActionId, string>> = {}
    for (const [id, combo] of Object.entries(parsed as Record<string, unknown>)) {
      if (!isShortcutActionId(id) || typeof combo !== "string" || !combo) continue
      const normalized = normalizeStoredCombo(combo)
      if (isBlockedStopBinding(id, normalized)) continue
      overrides[id] = normalized
    }
    return overrides
  } catch {
    /* Storage is optional. */
    return {}
  }
}

const preference = createConfigPreference<Partial<Record<ShortcutActionId, string>>>({
  key: "shortcuts",
  legacyKey: "pix.shortcuts",
  defaultValue: {},
  read: loadOverrides,
  serialize: overrides => {
    const entries = Object.entries(overrides).filter(([, combo]) => !!combo)
    return JSON.stringify(Object.fromEntries(entries))
  },
})
const overrides = preference.value

/** The combo currently bound to an action (override or default); "" means unbound. */
export function shortcutCombo(id: ShortcutActionId): string {
  const combo = overrides.value[id] ?? SHORTCUT_ACTION_DEFS[id].default
  return isBlockedStopBinding(id, combo) ? "" : combo
}

/** Esc must never stop a run, even through a hand-edited or legacy stored binding. */
function isBlockedStopBinding(id: ShortcutActionId, combo: string): boolean {
  return id === "chat.stop" && combo === "escape"
}

export function isShortcutModified(id: ShortcutActionId): boolean {
  const combo = overrides.value[id]
  if (!combo) return false
  // 比的是归一后的值：`ctrl++` 这种畸形存储归一后可能恰好等于默认，不该多出一个「重置」按钮。
  return normalizeStoredCombo(combo) !== SHORTCUT_ACTION_DEFS[id].default
}

/** Bind a new combo, or pass null to fall back to the default. */
export function setShortcutOverride(id: ShortcutActionId, combo: string | null) {
  const next = { ...overrides.value }
  const normalized = combo ? normalizeStoredCombo(combo) : ""
  if (!normalized || isBlockedStopBinding(id, normalized) || normalized === SHORTCUT_ACTION_DEFS[id].default)
    delete next[id]
  else next[id] = normalized
  return preference.set(next)
}

export function resetAllShortcuts() {
  return preference.set({})
}

/** The action currently bound to a combo, ignoring `excludeId`. */
export function resolveShortcut(combo: string, excludeId?: ShortcutActionId): ShortcutActionId | null {
  if (!combo) return null
  for (const id of SHORTCUT_ACTION_IDS) {
    if (id === excludeId) continue
    // Unbound actions (e.g. the default `chat.stop`) match nothing.
    if (shortcutCombo(id) === combo) return id
  }
  return null
}

/** 界面缩放的三项：只有它们认 `ctrl+=` / `ctrl+shift+=` 的 Shift 变体。 */
export const ZOOM_ACTION_IDS = ["app.zoomIn", "app.zoomOut", "app.zoomReset"] as const

export function isZoomActionId(id: ShortcutActionId): boolean {
  return (ZOOM_ACTION_IDS as readonly ShortcutActionId[]).includes(id)
}

/**
 * 缩放专属的冲突面归一。
 *
 * `Shift+=` 与 `=` 是同一颗物理键（Shift 按下时 `event.key` 是 `+`，`comboFromEvent`
 * 把它记成 `=`），而界面缩放同时认 `ctrl+=` 与 `ctrl+shift+=`（见 `lib/uiZoomKeys.ts`
 * 的 Shift 变体）。
 *
 * 这个折叠**只对缩放三项生效**：它们确实同一冲突面。非缩放动作保持精确语义 ——
 * 缩放让出该家族后，`ctrl+=` 与 `ctrl+shift+=` 两个不同动作在运行时是真能共存的，
 * 不能因为粗粒度折叠把合法组合拒掉。
 */
function zoomConflictKey(combo: string): string {
  if (!combo) return ""
  const parts = combo.split("+")
  const key = parts.pop() ?? ""
  if (key !== "=") return [...parts, key].join("+")
  return [...parts.filter(modifier => modifier !== "shift"), key].join("+")
}

/** Conflict lookup for the settings page; locked keys occupy their combo too. */
export function findShortcutConflict(
  combo: string,
  excludeId?: ShortcutActionId,
): ShortcutActionId | LockedShortcutId | null {
  if (!combo) return null
  // 派发层仍只认精确 combo（缩放的 Shift 变体由 `lib/uiZoom.ts` 自己处理），这里只做
  // 「这一颗键会不会永远打不出来」的检查：缩放按折叠后的冲突面比较，其它动作精确比较。
  const zoomTarget = zoomConflictKey(combo)
  for (const id of SHORTCUT_ACTION_IDS) {
    if (id === excludeId) continue
    const bound = shortcutCombo(id)
    if (!bound) continue
    if (isZoomActionId(id) ? zoomConflictKey(bound) === zoomTarget : bound === combo) return id
  }
  const locked = LOCKED_SHORTCUTS.find(entry => entry.default === combo)
  return locked?.id ?? null
}

const KEY_DISPLAY: Record<string, string> = {
  escape: "Esc",
  enter: "Enter",
  space: "Space",
  tab: "Tab",
  arrowup: "↑",
  arrowdown: "↓",
  arrowleft: "←",
  arrowright: "→",
  home: "Home",
  end: "End",
  pageup: "PgUp",
  pagedown: "PgDn",
  delete: "Del",
  backspace: "Backspace",
}
const MODIFIER_DISPLAY: Record<string, string> = { ctrl: "Ctrl", alt: "Alt", shift: "Shift", meta: "Meta" }

/** Split a combo into display segments, e.g. ["Ctrl", "Shift", "E"]. */
export function formatComboParts(combo: string): string[] {
  return combo.split("+").map(part => {
    if (MODIFIER_DISPLAY[part]) return MODIFIER_DISPLAY[part]
    if (KEY_DISPLAY[part]) return KEY_DISPLAY[part]
    if (part.length === 1) return part.toUpperCase()
    return part.charAt(0).toUpperCase() + part.slice(1)
  })
}

function normalizeEventKey(key: string): string {
  if (typeof key !== "string") return ""
  // `+`（Shift+= / 小键盘加号）按 `=` 记：combo 以 `+` 分段，键位里写 `+` 会导致
  // 分不出哪一段是键、`formatComboParts` 也会出现空片段。见 `lib/uiZoomKeys.ts`。
  if (key === "+") return "="
  return key === " " ? "space" : key.toLowerCase()
}

/** Canonical combo for a keyboard event, or null for pure modifiers / IME. */
export function comboFromEvent(event: {
  key: string
  ctrlKey: boolean
  altKey: boolean
  shiftKey: boolean
  metaKey: boolean
  isComposing: boolean
}): string | null {
  if (event.isComposing) return null
  const key = normalizeEventKey(event.key)
  if (!key || MODIFIER_KEYS.has(key)) return null
  const parts: string[] = []
  if (event.ctrlKey) parts.push("ctrl")
  if (event.altKey) parts.push("alt")
  if (event.shiftKey) parts.push("shift")
  if (event.metaKey) parts.push("meta")
  parts.push(key)
  return parts.join("+")
}

function comboHasModifier(combo: string): boolean {
  return combo.split("+").some(part => MODIFIER_KEYS.has(part))
}

function isEditableTarget(target: EventTarget | null): boolean {
  const el = target as HTMLElement | null
  return (
    !!el &&
    typeof el.closest === "function" &&
    !!el.closest(
      'input, textarea, select, [contenteditable=""], [contenteditable="true"], [contenteditable="plaintext-only"]',
    )
  )
}

type ShortcutHandler = (event: KeyboardEvent) => void
const handlers = new Map<ShortcutActionId, ShortcutHandler>()

/** Register the executor for an action; returns an unregister function. */
export function registerShortcutHandler(id: ShortcutActionId, handler: ShortcutHandler): () => void {
  handlers.set(id, handler)
  return () => {
    if (handlers.get(id) === handler) handlers.delete(id)
  }
}

// Dialogs (fork / preview / prompt edit) suppress shortcut dispatch entirely.
const suppressedTokens = ref<ReadonlySet<string>>(new Set())

export function setShortcutsSuppressed(token: string, active: boolean) {
  const next = new Set(suppressedTokens.value)
  if (active) next.add(token)
  else next.delete(token)
  suppressedTokens.value = next
}

export const shortcutsSuppressed = readonly(computed(() => suppressedTokens.value.size > 0))

/**
 * Resolve and dispatch a keydown against registered handlers.
 * Returns true when the event was consumed.
 */
export function dispatchShortcut(event: KeyboardEvent): boolean {
  if (event.defaultPrevented || shortcutsSuppressed.value) return false
  const combo = comboFromEvent(event)
  if (!combo) return false
  const id = resolveShortcut(combo)
  if (!id) return false
  const editable = isEditableTarget(event.target)
  // Editor-scope actions only fire while typing; bare keys never hijack text
  // input, so a user-recorded stop key only fires outside the composer (Esc
  // has no default binding at all: TZD-134).
  if (SHORTCUT_ACTION_DEFS[id].scope === "editor" && !editable) return false
  if (editable && !comboHasModifier(combo)) return false
  const handler = handlers.get(id)
  if (!handler) return false
  event.preventDefault()
  handler(event)
  return true
}
