//! Application config (`config.json`): model refs, update channel, feature
//! switches and the projectless working directory.

use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeMap, sync::Mutex};
use tauri::AppHandle;

static CONFIG_LOCK: Mutex<()> = Mutex::new(());

use crate::errors::{pix_error_detail, pix_error_with};

/// A provider/model pair selected in the app configuration.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRef {
    pub provider: String,
    pub model_id: String,
}

/// PiX 应用自身的更新通道：正式版（语义化版本）或预览版（每日日期版本号）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Preview,
}

#[derive(Serialize, Deserialize, Default, Clone)]
pub struct AppConfig {
    /// Settings-page UI preferences. Values keep the legacy localPreference
    /// serialization so existing validators and one-time migration stay small.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub preferences: BTreeMap<String, String>,
    /// 偏好写入的单调修订号，随每次 `app_preference_set` 递增并落盘。
    ///
    /// 前端用它区分「自己那笔写入的回执」与「后续/外部的真实变更」：值相同无法判定
    /// 身份（用户可能连点回同一个值），修订号可以，且重启后仍然单调。
    ///
    /// **线上快照必须始终输出该字段，即使是真实的 `0`**（因此不加
    /// `skip_serializing_if`）：前端要靠「有没有这个字段」区分「新后端 r0」与「完全不
    /// 支持修订号的旧后端」，否则旧配置升级后的迟到全量保存事件会被当成新事件。
    /// 磁盘上也写出了它，让旧文件的 `0` 与「从未写过」在语义上一致（都是 r0）。
    #[serde(rename = "preferencesRevision", default)]
    pub preferences_revision: u64,
    #[serde(rename = "piPath", default, skip_serializing_if = "Option::is_none")]
    pub pi_path: Option<String>,
    #[serde(
        rename = "lastProject",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub last_project: Option<String>,
    /// 应用自身更新通道，见 `app_update` 模块。
    #[serde(
        rename = "updateChannel",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub update_channel: Option<UpdateChannel>,
    /// Default model for auxiliary features such as title generation.
    /// Independent of pi's own default model in `settings.json`.
    #[serde(
        rename = "defaultModel",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub default_model: Option<ModelRef>,
    /// Custom title model; ignored while `title_follow_main` is set.
    #[serde(
        rename = "titleModel",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub title_model: Option<ModelRef>,
    /// Title generation follows the default model instead of `title_model`.
    #[serde(rename = "titleFollowMain", default, skip_serializing_if = "is_false")]
    pub title_follow_main: bool,
    /// Translation model for package resource file content translation.
    #[serde(
        rename = "translationModel",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub translation_model: Option<ModelRef>,
    /// 无项目会话的工作目录；缺省为 `~/.pix/workspace`。
    #[serde(
        rename = "projectlessDir",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub projectless_dir: Option<String>,
    /// 新会话创建 worktree 的父目录；支持绝对路径与相对项目的相对路径。
    /// 缺省为项目根目录下的 `.pix-worktrees`。
    #[serde(
        rename = "worktreeDir",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub worktree_dir: Option<String>,
    /// PiX 内置的 pi extension 开关；缺省为启用。
    #[serde(
        rename = "builtinFileChanges",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub builtin_file_changes: Option<bool>,
    /// PiX 内置的延迟发送插件开关；缺省为启用。
    #[serde(
        rename = "builtinDelayedSend",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub builtin_delayed_send: Option<bool>,
    /// 多目录项目组开关；缺省为启用。关闭后会话不再注入工作区清单，
    /// 「添加项目」退化为直接选择单目录。
    #[serde(
        rename = "workspaceGroups",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub workspace_groups: Option<bool>,
    /// SSH 远程连接配置（契约 §2.1）。复用 `ssh::config::SshConnection`，
    /// 与 `ssh_connection_save` 等 `ssh::config` 读写共用同一 schema：
    /// `app_config_save` 全量重写 config.json 时不能抹掉该字段。
    #[serde(
        rename = "sshConnections",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub ssh_connections: Option<Vec<crate::ssh::config::SshConnection>>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn config_path(_app: &AppHandle) -> Result<std::path::PathBuf, String> {
    let dir = crate::data_dir::root();
    Ok(dir.join("config.json"))
}

fn write_config(path: &std::path::Path, config: &AppConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            pix_error_detail("configDirCreateFailed", "无法创建配置目录: {detail}", e)
        })?;
    }
    let body = serde_json::to_string_pretty(config)
        .map_err(|e| pix_error_detail("configSerializeFailed", "配置序列化失败: {detail}", e))?;
    // 原子写：中途崩溃不会留下截断的 config.json。
    crate::atomic_write::write(path, body.as_bytes())
        .map_err(|e| pix_error_detail("configWriteFailed", "无法写入配置文件: {detail}", e))
}

#[tauri::command]
pub fn app_config_get(app: AppHandle) -> Result<AppConfig, String> {
    let path = config_path(&app)?;
    if !path.exists() {
        return Ok(AppConfig::default());
    }
    let raw = std::fs::read_to_string(path)
        .map_err(|e| pix_error_detail("configReadFailed", "无法读取配置文件: {detail}", e))?;
    serde_json::from_str(&raw)
        .map_err(|e| pix_error_detail("configParseFailed", "配置文件解析失败: {detail}", e))
}

fn emit_config_changed(app: &AppHandle, config: &AppConfig) {
    if let Ok(payload) = serde_json::to_value(config) {
        crate::remote::emit(app, "pi://app-config-changed", payload);
    }
}

#[tauri::command]
pub fn app_config_save(app: AppHandle, mut config: AppConfig) -> Result<(), String> {
    let _guard = CONFIG_LOCK.lock().map_err(|e| e.to_string())?;
    // Most callers save a snapshot captured earlier. Preferences have their own
    // single-key command, so a stale snapshot must never erase newer UI choices —
    // nor rewind the preference revision that identifies those writes.
    let current = app_config_get(app.clone())?;
    config.preferences = current.preferences;
    config.preferences_revision = current.preferences_revision;
    write_config(&config_path(&app)?, &config)?;
    emit_config_changed(&app, &config);
    Ok(())
}

const PREFERENCE_KEYS: [&str; 13] = [
    "locale",
    "theme",
    "terminalTheme",
    "openWith",
    "developerMode",
    "shortcuts",
    "notifyTurnComplete",
    "notifyQuestion",
    "notifySound",
    "runningBehavior",
    "processDetail",
    // Markdown 代码块的全局自动换行（TZD-133），值域 "1"/"0"。
    "markdownCodeWrap",
    // 整体界面缩放（TZD-168），值域为 50–200 的整数百分比字符串。
    "uiZoom",
];

/// Persist one settings-page preference without racing unrelated config fields.
///
/// Returns the new preference revision: the caller uses it to recognise the echo of
/// its own write (and to ignore older echoes that arrive late).
#[tauri::command]
pub fn app_preference_set(app: AppHandle, key: String, value: String) -> Result<u64, String> {
    let _guard = CONFIG_LOCK.lock().map_err(|e| e.to_string())?;
    if !PREFERENCE_KEYS.contains(&key.as_str()) {
        return Err(format!("Unsupported app preference: {key}"));
    }
    let mut config = app_config_get(app.clone())?;
    config.preferences.insert(key, value);
    config.preferences_revision = config.preferences_revision.saturating_add(1);
    write_config(&config_path(&app)?, &config)?;
    emit_config_changed(&app, &config);
    Ok(config.preferences_revision)
}

/// 无项目会话的工作目录：`dir` 为实际使用路径，`default_dir` 用于设置页展示与「恢复默认」。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectlessDirInfo {
    pub dir: String,
    pub default_dir: String,
    pub is_default: bool,
}

/// 解析并确保无项目会话目录存在；会话在该目录中运行，pi 的会话记录仍按 cwd 归档。
#[tauri::command]
pub fn projectless_dir_resolve(app: AppHandle) -> Result<ProjectlessDirInfo, String> {
    let configured = app_config_get(app)?.projectless_dir;
    let dir = crate::data_dir::resolve_projectless_dir(configured.as_deref());
    std::fs::create_dir_all(&dir).map_err(|e| {
        pix_error_with(
            "projectlessDirUnusable",
            "无法使用无项目会话目录 {dir}: {detail}",
            json!({ "dir": dir.display().to_string(), "detail": e.to_string() }),
        )
    })?;
    // 规范化后再返回：会话列表按 cwd 精确匹配，短路径/符号链接会造成两份记录。
    let resolved = dunce::canonicalize(&dir).unwrap_or(dir);
    let default_dir = crate::data_dir::default_projectless_dir();
    let is_default =
        resolved == dunce::canonicalize(&default_dir).unwrap_or_else(|_| default_dir.clone());
    Ok(ProjectlessDirInfo {
        dir: resolved.to_string_lossy().into_owned(),
        default_dir: default_dir.to_string_lossy().into_owned(),
        is_default,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_config_does_not_keep_pi_owned_fields() {
        let config = AppConfig {
            pi_path: Some("pi".into()),
            ..Default::default()
        };
        let value = serde_json::to_value(config).unwrap();
        assert_eq!(value["piPath"], "pi");
        assert!(value.get("managedSkills").is_none());
        assert!(value.get("defaultModel").is_none());
    }

    #[test]
    fn app_config_round_trips_ssh_connections() {
        use crate::ssh::config::{SshConnection, SshProbeInfo};

        // 模拟 ssh_connection_save 写入 sshConnections 后，前端再次
        // saveConfig 全量重写（useProjectActions / workspaceStartup）：
        // 反序列化 → 序列化的 round trip 必须原样保留连接与缓存字段。
        let raw = r#"{
            "lastProject": "ssh://dev@host.example.com/home/dev/proj",
            "sshConnections": [{
                "id": "ssh-9f1c2a",
                "name": "office server",
                "host": "host.example.com",
                "port": 2222,
                "user": "dev",
                "keyPath": "~/.ssh/id_ed25519",
                "createdAt": "2026-10-05T08:00:00.000Z",
                "lastUsedAt": "2026-10-05T09:00:00.000Z",
                "lastProbe": {
                    "probedAt": "2026-10-05T08:30:00.000Z",
                    "ok": true,
                    "uname": "Linux",
                    "arch": "x86_64",
                    "nodeVersion": "v22.10.0",
                    "piVersion": "0.9.3"
                }
            }]
        }"#;
        let parsed: AppConfig = serde_json::from_str(raw)
            .map_err(|e| format!("含 sshConnections 的配置必须能被 AppConfig 解析: {e}"))
            .unwrap();
        let connections = parsed.ssh_connections.as_ref().unwrap();
        assert_eq!(connections.len(), 1);
        assert_eq!(connections[0].id, "ssh-9f1c2a");
        assert_eq!(connections[0].host, "host.example.com");
        assert_eq!(connections[0].port, 2222);
        assert_eq!(
            connections[0].last_used_at.as_deref(),
            Some("2026-10-05T09:00:00.000Z")
        );
        let probe: &SshProbeInfo = connections[0].last_probe.as_ref().unwrap();
        assert!(probe.ok);
        assert_eq!(probe.pi_version.as_deref(), Some("0.9.3"));

        let value = serde_json::to_value(&parsed).unwrap();
        let round_tripped: Vec<SshConnection> =
            serde_json::from_value(value["sshConnections"].clone()).unwrap();
        assert_eq!(round_tripped, *connections);
        // 旧配置缺 sshConnections 也应正常加载，且缺省时不写出该字段。
        assert!(parsed
            .last_project
            .as_deref()
            .is_some_and(|p| p.starts_with("ssh://")));
        let legacy: AppConfig = serde_json::from_str(r#"{"lastProject":"C:/code"}"#).unwrap();
        assert_eq!(legacy.ssh_connections, None);
        assert!(serde_json::to_value(AppConfig::default())
            .unwrap()
            .get("sshConnections")
            .is_none());
    }

    #[test]
    fn app_config_round_trips_ui_preferences() {
        let mut preferences = BTreeMap::new();
        preferences.insert("theme".into(), "dark".into());
        preferences.insert("processDetail".into(), "concise".into());
        preferences.insert("terminalTheme".into(), r#"{"preset":"nord"}"#.into());
        let config = AppConfig {
            preferences,
            ..Default::default()
        };
        let value = serde_json::to_value(&config).unwrap();
        assert_eq!(value["preferences"]["theme"], "dark");
        assert_eq!(value["preferences"]["processDetail"], "concise");
        let parsed: AppConfig = serde_json::from_value(value).unwrap();
        assert_eq!(parsed.preferences, config.preferences);
        assert!(
            serde_json::to_value(AppConfig::default())
                .unwrap()
                .get("preferences")
                .is_none()
        );
    }

    #[test]
    fn preference_revision_is_monotonic_and_survives_a_full_config_save() {
        // 前端靠 `preferencesRevision` 识别「自己那笔写入的回执」：它必须随每笔写入递增、
        // 随 config.json 往返保持不变，且 `app_config_save` 不得把它改写回旧值。
        let mut config = AppConfig {
            preferences_revision: 7,
            ..Default::default()
        };
        config.preferences.insert("theme".into(), "dark".into());
        let value = serde_json::to_value(&config).unwrap();
        assert_eq!(value["preferencesRevision"], 7);

        let parsed: AppConfig = serde_json::from_value(value).unwrap();
        assert_eq!(parsed.preferences_revision, 7);
        assert_eq!(parsed.preferences["theme"], "dark");

        // 线上快照必须**显式**输出 r0：前端要能区分「新后端 r0」和「旧后端没有该字段」。
        let fresh = serde_json::to_value(AppConfig::default()).unwrap();
        assert_eq!(fresh["preferencesRevision"], 0);
        // 旧配置（没有该字段）读成 r0，再写出时就带上显式 0。
        let legacy: AppConfig = serde_json::from_str(r#"{"preferences":{"theme":"dark"}}"#).unwrap();
        assert_eq!(legacy.preferences_revision, 0);
        let rewritten = serde_json::to_value(&legacy).unwrap();
        assert_eq!(rewritten["preferencesRevision"], 0);
    }

    #[test]
    fn preference_whitelist_covers_frontend_settings() {
        // 前端 `createConfigPreference` 的 key 必须出现在白名单里，否则
        // `app_preference_set` 会直接拒绝保存，重启后无从恢复（TZD-133）。
        for key in [
            "locale",
            "theme",
            "terminalTheme",
            "openWith",
            "developerMode",
            "shortcuts",
            "notifyTurnComplete",
            "notifyQuestion",
            "notifySound",
            "runningBehavior",
            "processDetail",
            "markdownCodeWrap",
            "uiZoom",
        ] {
            assert!(PREFERENCE_KEYS.contains(&key), "missing preference key: {key}");
        }
    }

    #[test]
    fn app_config_round_trips_projectless_dir_and_stays_compatible() {
        let config = AppConfig {
            projectless_dir: Some("D:/pix/scratch".into()),
            worktree_dir: Some("../trees".into()),
            ..Default::default()
        };
        let value = serde_json::to_value(&config).unwrap();
        assert_eq!(value["projectlessDir"], "D:/pix/scratch");
        assert_eq!(value["worktreeDir"], "../trees");
        let parsed: AppConfig = serde_json::from_value(value).unwrap();
        assert_eq!(parsed.projectless_dir.as_deref(), Some("D:/pix/scratch"));
        assert_eq!(parsed.worktree_dir.as_deref(), Some("../trees"));
        // 未配置时不写入该字段；旧配置缺少它也应正常加载（用默认目录）。
        assert!(serde_json::to_value(AppConfig::default())
            .unwrap()
            .get("projectlessDir")
            .is_none());
        assert!(serde_json::to_value(AppConfig::default())
            .unwrap()
            .get("worktreeDir")
            .is_none());
        let legacy: AppConfig = serde_json::from_str(r#"{"lastProject":"C:/code"}"#).unwrap();
        assert_eq!(legacy.projectless_dir, None);
        assert_eq!(legacy.worktree_dir, None);
    }
}
