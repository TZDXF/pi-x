import { open as chooseDirectory } from "@tauri-apps/plugin-dialog"
import { invoke, isDesktop, listen } from "../transport"
import type { UpdateChannel } from "./updates"
import type { SshConnection } from "./ssh"

export interface TrustStatus {
  projectPath: string
  parentPath: string | null
  hasTrustRequiringResources: boolean
  decision: boolean | null
  /** pi 的 defaultProjectTrust 策略；旧后端不返回时按 "ask" 处理。 */
  policy?: string
  needsDecision: boolean
}

export interface ModelRef {
  provider: string
  modelId: string
}

export interface AppConfig {
  /** Settings-page preferences, serialized by configPreference.ts. */
  preferences?: Record<string, string>
  /** 偏好写入的单调修订号，由 `app_preference_set` 递增（旧后端缺省 0）。 */
  preferencesRevision?: number
  piPath?: string
  lastProject?: string
  /** 应用自身更新通道（app_update.rs），缺省为 stable */
  updateChannel?: UpdateChannel
  /** Default model for auxiliary features such as title generation; independent of pi's default model. */
  defaultModel?: ModelRef
  /** Custom title model; ignored while titleFollowMain is set. */
  titleModel?: ModelRef
  /** Title generation follows the default model instead of titleModel. */
  titleFollowMain?: boolean
  /** Translation model for package resource content. */
  translationModel?: ModelRef
  /** 无项目会话的工作目录；缺省为 `~/.pix/workspace`。 */
  projectlessDir?: string
  /** 新会话创建 worktree 的父目录；支持绝对路径与相对项目的相对路径，缺省为项目根目录下的 `.pix-worktrees`。 */
  worktreeDir?: string
  /** PiX 内置文件变更插件；缺省为启用。 */
  builtinFileChanges?: boolean
  /** PiX 内置延迟发送插件；缺省为启用。 */
  builtinDelayedSend?: boolean
  /** 多目录项目组；缺省为启用，关闭后「添加项目」直接选择单目录且会话不注入工作区清单。 */
  workspaceGroups?: boolean
  /** SSH 远程连接配置（契约 §2.1）；凭据不落盘。 */
  sshConnections?: SshConnection[]
}

export type CacheWarmingMode = "off" | "streaming" | "idle"

export interface PiSettings {
  defaultProvider?: string | null
  defaultModel?: string | null
  defaultThinkingLevel?: import("../protocol").ThinkingLevel
  modelThinkingLevels?: Record<string, import("../protocol").ThinkingLevel>
  skills: string[]
  /** pi 全局 settings.json 的 `retry` 段；enabled 是旧版 pi 的缺省值。 */
  retry: { maxRetries: number; enabled?: boolean }
  /** pi 全局 settings.json 的 `compaction.enabled`；旧版 pi 缺省 true。 */
  compaction?: { enabled: boolean }
  /** pi 全局 settings.json 的 `followUpMode`：排队跟进消息的投递节奏。 */
  followUpMode?: import("../protocol").QueueDeliveryMode
  /** 提示缓存预热；null 表示当前 Pi 不支持。modes 列出该版本接受的取值。 */
  cacheWarming?: CacheWarmingMode | null
  cacheWarmingModes?: CacheWarmingMode[]
  selfUpdateCommand?: string[] | null
  selfUpdateCommandSupported?: boolean
  selfUpdateCommandOverridden?: boolean
  collapseChangelog?: boolean
  sessionShareDestination?: "auto" | "gist" | "radius" | null
}
export const getPiSettings = () => invoke<PiSettings>("pi_settings_get")
export const savePiSettings = (
  settings: Partial<
    Pick<
      PiSettings,
      | "defaultProvider"
      | "defaultModel"
      | "skills"
      | "followUpMode"
      | "cacheWarming"
      | "selfUpdateCommand"
      | "collapseChangelog"
      | "sessionShareDestination"
    >
  > & {
    retry?: { maxRetries?: number; enabled?: boolean }
    compaction?: { enabled: boolean }
  },
) => invoke<void>("pi_settings_save", { settings })

/** 原生托盘菜单读不到 webview 的语言包，由前端把当前语言的菜单文案同步给 Rust。 */
export function setTrayLabels(show: string, quit: string): Promise<void> {
  if (!isDesktop) return Promise.resolve()
  return invoke<void>("set_tray_labels", { showLabel: show, quitLabel: quit })
}

/** 切换主窗口 devtools；仅桌面端可用，返回切换后的打开状态。
 *  默认 release 产物不含 devtools，后端报错时按未打开处理。 */
export function toggleDevtools(): Promise<boolean> {
  if (!isDesktop) return Promise.resolve(false)
  return invoke<boolean>("devtools_toggle").catch(() => false)
}

/** 设置主窗口 webview 的整体缩放（1 = 100%，TZD-168）。
 *  浏览器预览与远程端没有该能力（远程端后端会回 `desktopOnlyAction`），按无操作处理；
 *  缩放本身仍由前端偏好与按键驱动，写失败不影响当前会话。 */
export function setWebviewZoom(scaleFactor: number): Promise<void> {
  if (!isDesktop) return Promise.resolve()
  return invoke<void>("set_webview_zoom", { scaleFactor }).catch(error => {
    console.warn("[pi] failed to set webview zoom:", error)
  })
}

export const getConfig = () => invoke<AppConfig>("app_config_get")

export const saveConfig = (config: AppConfig) => invoke<void>("app_config_save", { config })
/** 写入一条偏好；返回主机的新修订号（旧后端可能返回 undefined，按无修订号处理）。 */
export const saveConfigPreference = (key: string, value: string) =>
  invoke<number | undefined>("app_preference_set", { key, value })
export const onAppConfigChanged = (handler: (config: AppConfig) => void) =>
  listen<AppConfig>("pi://app-config-changed", event => handler(event.payload))

export interface ProjectlessDirInfo {
  /** 实际使用的工作目录（已规范化）。 */
  dir: string
  /** 默认目录 `~/.pix/workspace`，用于设置页展示与「恢复默认」。 */
  defaultDir: string
  /** 当前是否使用默认目录（未配置或配置即默认值）。 */
  isDefault: boolean
}

/** 解析无项目会话目录并由后端按需创建；未配置时返回 `~/.pix/workspace`。 */
export const resolveProjectlessDir = () => invoke<ProjectlessDirInfo>("projectless_dir_resolve")

/** 桌面端目录选择器；浏览器/远程返回 null（无法访问主机文件系统）。 */
export async function chooseDirectoryPath(title: string): Promise<string | null> {
  if (!isDesktop) return null
  const picked = await chooseDirectory({ directory: true, title })
  return typeof picked === "string" ? picked : null
}

export interface GlobalPromptFile {
  fileName: string
  content: string
  exists: boolean
}

export const listGlobalPrompts = () => invoke<GlobalPromptFile[]>("global_prompt_list")

export const saveGlobalPrompt = (fileName: string, prompt: string) =>
  invoke<void>("global_prompt_save", { fileName, prompt })

export const trustStatus = (project: string) => invoke<TrustStatus>("trust_status", { project })

export const trustSave = (project: string, trusted: boolean, trustParent: boolean) =>
  invoke<unknown>("trust_save", { project, trusted, trustParent })

/** 远程信任状态（契约 §4.2）；返回形状与本地 trust_status 一致。放在 config 以避免 ssh↔config 依赖环。 */
export const sshTrustStatus = (project: string, sshConnectionId: string) =>
  invoke<TrustStatus>("ssh_trust_status", { project, sshConnectionId })

/** 保存远程信任决策；返回决策后的状态。 */
export const sshTrustSave = (project: string, sshConnectionId: string, trusted: boolean, trustParent: boolean) =>
  invoke<TrustStatus>("ssh_trust_save", { project, sshConnectionId, trusted, trustParent })
