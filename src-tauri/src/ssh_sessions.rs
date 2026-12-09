//! 远程项目会话列表（契约 `docs/plans/ssh-remote-p2-contracts.md` §2 与
//! 多后端契约 §5.2）。
//!
//! 单次 exec 扫描远端会话元数据（三后端同一脚本）：默认
//! `PI_CODING_AGENT_DIR/sessions`（缺省 `~/.pi/agent/sessions`）保持 Pi 的
//! 按项目分组与既有递归语义；Pi 1.8 的 custom `sessionDir`（env > 项目
//! `.pi/settings.json` > 全局 settings）按 launch cwd 解析后只平铺扫描该目录，
//! 与默认根合并去重。远端脚本（[`ssh::payload::SESSIONS_SCRIPT`]）输出
//! `PIX_SESSION_*` 标签行并以 `PIX_SESSIONS_DONE` 收尾，本模块解析为
//! [`crate::sessions::SessionMeta`]（前端类型零改动消费）。本地会话命令
//! （`sessions.rs`）零改动。

use std::time::Duration;

use serde_json::Value;

use crate::errors::pix_error_detail;
use crate::session_search::SessionSearchHit;
use crate::sessions::SessionMeta;
use crate::ssh::backend::RemoteEndpoint;
use crate::ssh::payload;
use crate::ssh::transport::{remote_exec, AuthMethod};

/// exec 超时（契约 P2 §2.1：20s）。
const SESSIONS_EXEC_TIMEOUT: Duration = Duration::from_secs(20);
const SESSION_SEARCH_EXEC_TIMEOUT: Duration = Duration::from_secs(30);
/// 返回条数上限（对齐本地 `sessions::MAX_SESSIONS`）。
const MAX_SESSIONS: usize = 50;

/// 远程项目会话列表。`project` 为远程展示 URI（ssh/wsl/docker），`sshConnectionId`
/// 为连接 id（与 `rpc_spawn` 的 sshConnectionId 同源，连接细节的唯一权威来源）。
/// 返回类型复用 `sessions::SessionMeta`；校验链对齐 `spawn_remote`
/// （parse/mismatch/notFound/missing，见 `commands::ssh::resolve_ssh_connection`）。
#[tauri::command]
pub async fn ssh_sessions(
    project: String,
    ssh_connection_id: String,
) -> Result<Vec<SessionMeta>, String> {
    let (target, connection) =
        crate::commands::ssh::resolve_ssh_connection(&project, &ssh_connection_id)?;
    scan_remote_sessions(&connection.to_remote_endpoint(), target.path()).await
}

/// Search every session on the remote endpoint, not only the recent sessions
/// loaded for the project used to resolve the connection. The project path is
/// only Pi's launch cwd for resolving a relative custom sessionDir.
#[tauri::command]
pub async fn ssh_session_search(
    project: String,
    ssh_connection_id: String,
    query: String,
) -> Result<Vec<SessionSearchHit>, String> {
    let (target, connection) =
        crate::commands::ssh::resolve_ssh_connection(&project, &ssh_connection_id)?;
    scan_remote_session_search(&connection.to_remote_endpoint(), target.path(), &query).await
}

pub(crate) async fn scan_remote_session_search(
    endpoint: &RemoteEndpoint,
    project_path: &str,
    query: &str,
) -> Result<Vec<SessionSearchHit>, String> {
    let output = remote_exec(
        endpoint,
        &payload::build_session_search_script(project_path, query),
        SESSION_SEARCH_EXEC_TIMEOUT,
    )
    .await
    .map_err(|e| crate::commands::ssh::remote_error_coded(endpoint, &e))?;
    if let Some(detail) = output
        .stdout
        .lines()
        .find_map(|line| line.strip_prefix("PIX_SESSION_SEARCH_ERROR="))
    {
        return Err(pix_error_detail(
            "sshRemoteFailed",
            "远程操作失败: {detail}",
            detail,
        ));
    }
    parse_session_search_output(&output.stdout).ok_or_else(|| {
        pix_error_detail(
            "sshRemoteFailed",
            "远程操作失败: {detail}",
            "搜索输出缺少完成标记 PIX_SESSION_SEARCH_DONE",
        )
    })
}

fn parse_session_search_output(stdout: &str) -> Option<Vec<SessionSearchHit>> {
    if !stdout
        .lines()
        .any(|line| line.trim_end() == "PIX_SESSION_SEARCH_DONE")
    {
        return None;
    }
    Some(
        stdout
            .lines()
            .filter_map(|line| line.strip_prefix("PIX_SESSION_SEARCH="))
            .filter_map(|line| serde_json::from_str(line).ok())
            .take(crate::session_search::MAX_SESSION_SEARCH_RESULTS)
            .collect(),
    )
}

/// 扫描 + 解析：命令实现与实机集成测试（S-R2）共用的入口。
pub(crate) async fn scan_remote_sessions(
    endpoint: &RemoteEndpoint,
    project_path: &str,
) -> Result<Vec<SessionMeta>, String> {
    let script = payload::build_sessions_script(project_path);
    let output = remote_exec(endpoint, &script, SESSIONS_EXEC_TIMEOUT)
        .await
        .map_err(|e| crate::commands::ssh::remote_error_coded(endpoint, &e))?;
    // 远端明确报错（Node 缺失/扫描失败）：标签行带具体原因，直接转为 coded error。
    if let Some(detail) = output
        .stdout
        .lines()
        .find_map(|line| line.strip_prefix("PIX_SESSIONS_ERROR="))
    {
        return Err(pix_error_detail(
            "sshRemoteFailed",
            "远程操作失败: {detail}",
            detail,
        ));
    }
    parse_sessions_output(&output.stdout, project_path).ok_or_else(|| {
        // 扫描成功但 DONE 标记缺失（超时/截断）→ coded error（契约 P2 §2.1）。
        pix_error_detail(
            "sshRemoteFailed",
            "远程操作失败: {detail}",
            "扫描输出缺少完成标记 PIX_SESSIONS_DONE",
        )
    })
}

/// 远端单个会话文件的标签行原始记录。
#[derive(Debug, Default)]
struct RawSessionRecord {
    file: String,
    mtime_s: u64,
    header_line: Option<String>,
    title_line: Option<String>,
    preview_line: Option<String>,
}

/// 解析扫描输出：逐行 `split_once('=')`，仅认 `PIX_SESSION_*` 前缀标签行，
/// 其余（banner/motd）静默忽略（同 `parse_probe_output` 模式）；读到
/// `PIX_SESSIONS_DONE` 才返回结果（缺失 → `None`，由调用方报错）。
/// cwd 过滤 = 会话头 cwd 与 URI 路径或 `pwd -P` 物理路径任一相等，
/// 防别名路径把会话滤空；输出按 mtimeMs 降序、上限 50。
fn parse_sessions_output(stdout: &str, project_path: &str) -> Option<Vec<SessionMeta>> {
    if stdout
        .lines()
        .any(|line| line.starts_with("PIX_SESSIONS_ERROR="))
    {
        return None;
    }
    let mut records: Vec<RawSessionRecord> = Vec::new();
    let mut phys_cwd: Option<String> = None;
    let mut done = false;
    for line in stdout.lines() {
        if line.trim_end() == "PIX_SESSIONS_DONE" {
            done = true;
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if !key.starts_with("PIX_SESSION_") {
            continue;
        }
        match key {
            "PIX_SESSION_CWD" => {
                let value = value.trim();
                phys_cwd = (!value.is_empty()).then(|| value.to_string());
            }
            "PIX_SESSION_FILE" => records.push(RawSessionRecord {
                file: value.to_string(),
                ..Default::default()
            }),
            "PIX_SESSION_MTIME" => {
                if let Some(last) = records.last_mut() {
                    last.mtime_s = value.trim().parse().unwrap_or(0);
                }
            }
            "PIX_SESSION_HEADER" => {
                if let Some(last) = records.last_mut() {
                    last.header_line = Some(value.to_string());
                }
            }
            "PIX_SESSION_TITLE" => {
                if let Some(last) = records.last_mut() {
                    last.title_line = Some(value.to_string());
                }
            }
            "PIX_SESSION_PREVIEW" => {
                if let Some(last) = records.last_mut() {
                    last.preview_line = Some(value.to_string());
                }
            }
            _ => {}
        }
    }
    if !done {
        return None;
    }
    let mut metas: Vec<SessionMeta> = records
        .iter()
        .filter_map(|record| record_to_meta(record, project_path, phys_cwd.as_deref()))
        .collect();
    metas.sort_by(|a, b| b.mtime_ms.cmp(&a.mtime_ms).then(a.file.cmp(&b.file)));
    metas.truncate(MAX_SESSIONS);
    Some(metas)
}

/// 把一条原始记录组装为 [`SessionMeta`]：HEADER/TITLE 值按 JSON 解析，解析失败
/// 或非会话头的记录跳过（单文件损坏不清空整个列表）；`archived` 恒 `false`。
fn record_to_meta(
    record: &RawSessionRecord,
    project_path: &str,
    phys_cwd: Option<&str>,
) -> Option<SessionMeta> {
    let header: Value = serde_json::from_str(record.header_line.as_deref()?).ok()?;
    if header.get("type").and_then(|t| t.as_str()) != Some("session") {
        return None;
    }
    let cwd = header
        .get("cwd")
        .and_then(|c| c.as_str())
        .unwrap_or_default()
        .to_string();
    // URI 路径或物理路径（pwd -P 解析符号链接）任一相等即收录。
    if cwd != project_path && Some(cwd.as_str()) != phys_cwd {
        return None;
    }
    // 标题取最后一条 session_info 的 name（与本地 read_session_name 语义一致）。
    let title = record.title_line.as_deref().and_then(|line| {
        let entry: Value = serde_json::from_str(line).ok()?;
        if entry.get("type").and_then(|t| t.as_str()) != Some("session_info") {
            return None;
        }
        entry
            .get("name")
            .and_then(|n| n.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    });
    let last_user_message = record.preview_line.as_deref().and_then(|line| {
        serde_json::from_str::<String>(line)
            .ok()
            .filter(|preview| !preview.is_empty())
    });
    Some(SessionMeta {
        file: record.file.clone(),
        id: header
            .get("id")
            .and_then(|i| i.as_str())
            .unwrap_or_default()
            .to_string(),
        cwd,
        timestamp: header
            .get("timestamp")
            .and_then(|t| t.as_str())
            .map(String::from),
        mtime_ms: record.mtime_s.saturating_mul(1000),
        preview: last_user_message.clone(),
        last_user_message,
        title,
        archived: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_search_parser_ignores_banner_and_bad_rows_but_requires_done() {
        let hit = serde_json::json!({
            "session": {
                "file": "/home/u/.pi/agent/sessions/a.jsonl",
                "id": "a",
                "cwd": "/work",
                "timestamp": null,
                "mtimeMs": 1234,
                "title": "Title",
                "archived": false,
                "preview": "Preview"
            },
            "role": "assistant",
            "snippet": "a match",
            "matchCount": 2
        });
        let stdout = format!(
            "banner\nPIX_SESSION_SEARCH=not json\nPIX_SESSION_SEARCH={hit}\nPIX_SESSION_SEARCH_DONE\n"
        );
        let hits = parse_session_search_output(&stdout).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].session.id, "a");
        assert_eq!(hits[0].session.mtime_ms, 1234);
        assert_eq!(hits[0].role.as_deref(), Some("assistant"));
        assert_eq!(hits[0].match_count, 2);
        assert!(parse_session_search_output("PIX_SESSION_SEARCH={hit}\n").is_none());
    }

    fn scan_output(cwd: &str, records: &[(&str, u64, &str, Option<&str>)]) -> String {
        let mut out = format!("PIX_SESSION_CWD={cwd}\n");
        for (file, mtime, header, title) in records {
            out.push_str(&format!("PIX_SESSION_FILE={file}\n"));
            out.push_str(&format!("PIX_SESSION_MTIME={mtime}\n"));
            out.push_str(&format!("PIX_SESSION_HEADER={header}\n"));
            match title {
                Some(title) => out.push_str(&format!("PIX_SESSION_TITLE={title}\n")),
                None => out.push_str("PIX_SESSION_TITLE=\n"),
            }
        }
        out.push_str("PIX_SESSIONS_DONE\n");
        out
    }

    fn header_json(cwd: &str, id: &str) -> String {
        format!(
            r#"{{"type":"session","cwd":"{cwd}","id":"{id}","timestamp":"2026-10-06T00:00:00.000Z"}}"#
        )
    }

    #[test]
    fn parse_ignores_banner_and_requires_done_marker() {
        let stdout = concat!(
            "Welcome to Ubuntu 24.04 LTS\n",
            "Last login: Fri Oct  3 09:00:00 2026\n",
            "PIX_SESSION_CWD=/home/dev/proj\n",
            "PIX_SESSION_FILE=/home/u/.pi/agent/sessions/a.jsonl\n",
            "PIX_SESSION_MTIME=100\n",
            r#"PIX_SESSION_HEADER={"type":"session","cwd":"/home/dev/proj","id":"s1"}"#,
            "\n",
            r#"PIX_SESSION_TITLE={"type":"session_info","name":"First"}"#,
            "\n",
            "PIX_SESSIONS_DONE\n",
        );
        let metas = parse_sessions_output(stdout, "/home/dev/proj").expect("DONE 应存在");
        assert_eq!(metas.len(), 1);
        assert_eq!(metas[0].file, "/home/u/.pi/agent/sessions/a.jsonl");
        assert_eq!(metas[0].id, "s1");
        assert_eq!(metas[0].cwd, "/home/dev/proj");
        assert_eq!(metas[0].title.as_deref(), Some("First"));
        assert_eq!(metas[0].timestamp, None);
        // mtime 秒 × 1000（契约 P2 §2.1）。
        assert_eq!(metas[0].mtime_ms, 100_000);
        // 没有用户消息时 preview 为 null；远程会话不归入本地归档。
        assert_eq!(metas[0].preview, None);
        assert!(!metas[0].archived);
        // 未读到 DONE（超时/截断）→ None。
        assert!(parse_sessions_output("PIX_SESSION_CWD=/a\n", "/a").is_none());
        assert!(parse_sessions_output("", "/a").is_none());
        // 远端明确报错（Node 缺失/扫描失败）时不得伪装成空列表。
        assert!(parse_sessions_output("PIX_SESSIONS_ERROR=远端未安装 Node.js\n", "/a").is_none());
    }

    #[test]
    fn parse_filters_by_uri_path_or_physical_path() {
        let stdout = &scan_output(
            "/home/dev",
            &[
                // cwd == URI 路径。
                (
                    "/s/one.jsonl",
                    10,
                    &header_json("/dev", "one"),
                    Some(r#"{"type":"session_info","name":"One"}"#),
                ),
                // cwd == 物理路径（别名）→ 兜底收录。
                ("/s/two.jsonl", 20, &header_json("/home/dev", "two"), None),
                // 其余 cwd 不收录。
                ("/s/three.jsonl", 30, &header_json("/other", "three"), None),
            ],
        );
        let metas = parse_sessions_output(stdout, "/dev").expect("DONE 应存在");
        let mut ids: Vec<&str> = metas.iter().map(|m| m.id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, ["one", "two"]);
    }

    #[test]
    fn parse_skips_corrupt_records_and_keeps_the_rest() {
        let stdout = &scan_output(
            "/proj",
            &[
                // 非会话头（type 缺失）。
                ("/s/bad.jsonl", 5, r#"{"cwd":"/proj"}"#, None),
                // HEADER 不是 JSON。
                ("/s/worse.jsonl", 6, "not json at all", None),
                // 合法记录。
                ("/s/good.jsonl", 7, &header_json("/proj", "good"), None),
                // TITLE 不是 JSON → 标题为空但记录保留。
                (
                    "/s/notitle.jsonl",
                    8,
                    &header_json("/proj", "notitle"),
                    Some("plain text"),
                ),
            ],
        );
        let metas = parse_sessions_output(stdout, "/proj").expect("DONE 应存在");
        let ids: Vec<&str> = metas.iter().map(|m| m.id.as_str()).collect();
        // 降序：mtime 8 在 7 前。
        assert_eq!(ids, ["notitle", "good"]);
        let notitle = metas.iter().find(|m| m.id == "notitle").unwrap();
        assert_eq!(notitle.title, None);
    }

    #[test]
    fn parse_sorts_by_mtime_desc_and_caps_at_50() {
        let records: Vec<(String, u64, String, Option<String>)> = (0..60)
            .map(|i| {
                (
                    format!("/s/{i}.jsonl"),
                    i,
                    header_json("/proj", &format!("s{i}")),
                    None,
                )
            })
            .map(|(f, m, h, t)| (f, m, h, t))
            .collect();
        let records: Vec<(&str, u64, &str, Option<&str>)> = records
            .iter()
            .map(|(f, m, h, t)| (f.as_str(), *m, h.as_str(), t.as_deref()))
            .collect();
        let stdout = scan_output("/proj", &records);
        let metas = parse_sessions_output(&stdout, "/proj").expect("DONE 应存在");
        assert_eq!(metas.len(), 50);
        // 新到旧：最大 mtime 在前。
        assert_eq!(metas[0].id, "s59");
        assert_eq!(metas[0].mtime_ms, 59_000);
        assert_eq!(metas.last().unwrap().id, "s10");
    }

    #[test]
    fn parse_handles_empty_sessions_root_and_missing_title_name() {
        // 目录不存在：脚本只输出 CWD 空值 + DONE。
        let stdout = "PIX_SESSION_CWD=\nPIX_SESSIONS_DONE\n";
        let metas = parse_sessions_output(stdout, "/proj").expect("DONE 应存在");
        assert!(metas.is_empty());
        // session_info 的 name 为空白 → 标题 None。
        let stdout = scan_output(
            "/proj",
            &[(
                ("/s/a.jsonl"),
                1,
                &header_json("/proj", "a"),
                Some(r#"{"type":"session_info","name":"  "}"#),
            )],
        );
        let metas = parse_sessions_output(&stdout, "/proj").unwrap();
        assert_eq!(metas[0].title, None);
    }

    #[test]
    fn parse_decodes_latest_user_preview() {
        let mut stdout = scan_output(
            "/proj",
            &[("/s/a.jsonl", 1, &header_json("/proj", "a"), None)],
        );
        stdout = stdout.replace(
            "PIX_SESSIONS_DONE",
            "PIX_SESSION_PREVIEW=\"  latest question  \"\nPIX_SESSIONS_DONE",
        );
        let metas = parse_sessions_output(&stdout, "/proj").unwrap();
        assert_eq!(metas[0].preview.as_deref(), Some("  latest question  "));
        assert_eq!(
            metas[0].last_user_message.as_deref(),
            Some("  latest question  ")
        );
    }

    #[test]
    fn parse_filters_before_limiting_with_over_200_newer_unrelated_sessions() {
        let mut records = Vec::new();
        for i in 0..205 {
            records.push((
                format!("/s/other-{i}.jsonl"),
                1000 + i,
                header_json("/other", &format!("other-{i}")),
            ));
        }
        for i in 0..60 {
            let cwd = if i % 2 == 0 {
                "/physical/project"
            } else {
                "/alias"
            };
            records.push((
                format!("/s/project-{i}.jsonl"),
                i,
                header_json(cwd, &format!("project-{i}")),
            ));
        }
        let borrowed: Vec<_> = records
            .iter()
            .map(|(file, mtime, header)| (file.as_str(), *mtime, header.as_str(), None))
            .collect();
        let stdout = scan_output("/physical/project", &borrowed);
        let metas = parse_sessions_output(&stdout, "/alias").unwrap();
        assert_eq!(metas.len(), 50);
        let ids: Vec<_> = metas.iter().map(|meta| meta.id.clone()).collect();
        assert_eq!(
            ids,
            (10..60)
                .rev()
                .map(|i| format!("project-{i}"))
                .collect::<Vec<_>>()
        );
    }

    #[cfg(unix)]
    #[test]
    fn local_scan_returns_latest_user_message_from_the_current_branch() {
        use std::fs;
        use std::process::Command;

        let home = std::env::temp_dir().join(format!("pix-preview-{}", uuid::Uuid::new_v4()));
        let root = home.join(".pi/agent/sessions");
        fs::create_dir_all(&root).unwrap();
        let project = home.join("project");
        fs::create_dir(&project).unwrap();
        let project = project.to_str().unwrap();
        let entries = [
            serde_json::json!({"type":"session","cwd":project,"id":"session"}),
            serde_json::json!({"type":"message","id":"a","message":{"role":"user","content":"first"}}),
            serde_json::json!({"type":"message","id":"b","parentId":"a","message":{"role":"assistant","content":"answer"}}),
            serde_json::json!({"type":"message","id":"abandoned","parentId":"b","message":{"role":"user","content":"wrong branch"}}),
            serde_json::json!({"type":"message","id":"c","parentId":"b","message":{"role":"user","content":[{"type":"text","text":"latest"},{"type":"image"},{"type":"text","text":"question"}]}}),
            serde_json::json!({"type":"message","id":"d","parentId":"c","message":{"role":"assistant","content":"answer"}}),
        ];
        let body = entries
            .iter()
            .map(|entry| entry.to_string() + "\n")
            .collect::<String>();
        fs::write(root.join("one.jsonl"), body).unwrap();
        let output = Command::new("/bin/sh")
            .arg("-c")
            .arg(payload::build_sessions_script(project))
            .env("HOME", &home)
            .output()
            .unwrap();
        assert!(output.status.success());
        let stdout = String::from_utf8(output.stdout).unwrap();
        let metas = parse_sessions_output(&stdout, project).unwrap();
        assert_eq!(metas[0].preview.as_deref(), Some("latest\nquestion"));
        assert_eq!(
            metas[0].last_user_message.as_deref(),
            Some("latest\nquestion")
        );
        fs::remove_dir_all(home).unwrap();
    }

    // 真正执行扫描脚本，使用隔离的本地 HOME；不调用 SSH 或任何外部服务。
    #[cfg(unix)]
    #[test]
    fn local_scan_keeps_project_sessions_after_205_newer_other_files() {
        use std::fs;
        use std::os::unix::fs::symlink;
        use std::process::Command;
        use std::time::SystemTime;

        struct TempHome(std::path::PathBuf);
        impl Drop for TempHome {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let home =
            TempHome(std::env::temp_dir().join(format!("pix-sessions-{}", uuid::Uuid::new_v4())));
        let root = home.0.join(".pi/agent/sessions");
        fs::create_dir_all(&root).unwrap();
        let project = home.0.join("project");
        fs::create_dir(&project).unwrap();
        let physical = fs::canonicalize(&project).unwrap();
        let alias = home.0.join("project-alias");
        symlink(&physical, &alias).unwrap();
        let physical = physical.to_str().unwrap();
        let alias = alias.to_str().unwrap();
        for i in 0..265 {
            let (cwd, id, mtime) = if i < 205 {
                ("/other", format!("other-{i}"), 1000 + i)
            } else {
                let n = i - 205;
                (
                    if n % 2 == 0 { physical } else { alias },
                    format!("project-{n}"),
                    n,
                )
            };
            let file = root.join(format!("{id}.jsonl"));
            let header = serde_json::json!({"type": "session", "cwd": cwd, "id": id});
            fs::write(&file, format!("{header}\n")).unwrap();
            fs::File::options()
                .write(true)
                .open(file)
                .unwrap()
                .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + mtime))
                .unwrap();
        }
        for query in [alias, physical] {
            let output = Command::new("/bin/sh")
                .arg("-c")
                .arg(payload::build_sessions_script(query))
                .env("HOME", &home.0)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let stdout = String::from_utf8(output.stdout).unwrap();
            assert_eq!(
                stdout
                    .lines()
                    .filter(|line| line.starts_with("PIX_SESSION_FILE="))
                    .count(),
                if query == alias { 50 } else { 30 }
            );
            let metas = parse_sessions_output(&stdout, query).unwrap();
            let expected: Vec<_> = (0..60)
                .rev()
                .filter(|i| query == alias || i % 2 == 0)
                .take(50)
                .map(|i| format!("project-{i}"))
                .collect();
            assert_eq!(
                metas.iter().map(|meta| meta.id.clone()).collect::<Vec<_>>(),
                expected
            );
        }
    }

    #[cfg(unix)]
    struct FixtureHome(std::path::PathBuf);

    #[cfg(unix)]
    impl FixtureHome {
        fn new(prefix: &str) -> Self {
            Self(std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4())))
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    #[cfg(unix)]
    impl Drop for FixtureHome {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    fn write_session(file: &std::path::Path, cwd: &std::path::Path, id: &str, text: Option<&str>) {
        use std::fs;
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut body = serde_json::json!({"type": "session", "cwd": cwd, "id": id}).to_string();
        if let Some(text) = text {
            body.push('\n');
            body.push_str(
                &serde_json::json!({"type": "message", "id": "m", "message": {"role": "user", "content": text}})
                    .to_string(),
            );
        }
        body.push('\n');
        fs::write(file, body).unwrap();
    }

    #[cfg(unix)]
    fn run_fixture(
        script: &str,
        home: &std::path::Path,
        envs: &[(&str, &str)],
        stdin: Option<&str>,
    ) -> std::process::Output {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg(script)
            .env("HOME", home)
            .env_remove("PI_CODING_AGENT_DIR")
            .env_remove("PI_CODING_AGENT_SESSION_DIR")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in envs {
            command.env(key, value);
        }
        if stdin.is_some() {
            command.stdin(Stdio::piped());
        }
        let mut child = command.spawn().expect("fixture script should spawn");
        if let Some(input) = stdin {
            let mut pipe = child.stdin.take().expect("fixture stdin should be piped");
            pipe.write_all(input.as_bytes()).unwrap();
        }
        child.wait_with_output().unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn local_scan_honors_custom_session_dir_precedence_flat_scan_and_dedup() {
        use std::fs;

        let home = FixtureHome::new("pix-custom-session-dir");
        let agent = home.path().join("agent");
        let project = home.path().join("project");
        fs::create_dir_all(project.join(".pi")).unwrap();
        let physical_project = fs::canonicalize(&project).unwrap();
        let legacy = agent.join("sessions/legacy/legacy.jsonl");
        write_session(&legacy, &physical_project, "legacy", None);
        let global_dir = home.path().join("global-sessions");
        let global = global_dir.join("global.jsonl");
        write_session(&global, &physical_project, "global", None);
        fs::write(
            agent.join("settings.json"),
            r#"{"sessionDir":"../global-sessions"}"#,
        )
        .unwrap();
        let custom = project.join("custom");
        let direct = custom.join("direct.jsonl");
        write_session(&direct, &physical_project, "direct", None);
        let nested = custom.join("nested/ignored.jsonl");
        write_session(&nested, &physical_project, "nested", None);
        fs::write(
            project.join(".pi/settings.json"),
            r#"{"sessionDir":"custom"}"#,
        )
        .unwrap();
        let project = physical_project.to_str().unwrap();
        let agent = agent.to_str().unwrap();

        // 项目 sessionDir 覆盖全局；custom 目录只平铺扫描顶层。
        let stdout = String::from_utf8(
            run_fixture(
                &payload::build_sessions_script(project),
                home.path(),
                &[("PI_CODING_AGENT_DIR", agent)],
                None,
            )
            .stdout,
        )
        .unwrap();
        let mut ids: Vec<_> = parse_sessions_output(&stdout, project)
            .unwrap()
            .iter()
            .map(|meta| meta.id.clone())
            .collect();
        ids.sort();
        assert_eq!(ids, ["direct", "legacy"]);
        let direct = fs::canonicalize(direct).unwrap();
        assert!(stdout.contains(&format!("PIX_SESSION_FILE={}", direct.display())));
        assert!(!stdout.contains(&format!(
            "PIX_SESSION_FILE={}",
            fs::canonicalize(nested).unwrap().display()
        )));
        assert!(!stdout.contains(&format!(
            "PIX_SESSION_FILE={}",
            fs::canonicalize(global).unwrap().display()
        )));

        // 环境变量优先于项目设置；绝对路径直接采用。
        let env_dir = home.path().join("env-sessions");
        let env_file = env_dir.join("env.jsonl");
        write_session(&env_file, &physical_project, "env", None);
        let stdout = String::from_utf8(
            run_fixture(
                &payload::build_sessions_script(project),
                home.path(),
                &[
                    ("PI_CODING_AGENT_DIR", agent),
                    ("PI_CODING_AGENT_SESSION_DIR", env_dir.to_str().unwrap()),
                ],
                None,
            )
            .stdout,
        )
        .unwrap();
        let mut ids: Vec<_> = parse_sessions_output(&stdout, project)
            .unwrap()
            .iter()
            .map(|meta| meta.id.clone())
            .collect();
        ids.sort();
        assert_eq!(ids, ["env", "legacy"]);

        // 相对环境路径按 launch cwd（项目物理路径）解析。
        let relative_dir = physical_project.join("relative-env");
        let relative = relative_dir.join("relative.jsonl");
        write_session(&relative, &physical_project, "relative", None);
        let stdout = String::from_utf8(
            run_fixture(
                &payload::build_sessions_script(project),
                home.path(),
                &[
                    ("PI_CODING_AGENT_DIR", agent),
                    ("PI_CODING_AGENT_SESSION_DIR", "relative-env"),
                ],
                None,
            )
            .stdout,
        )
        .unwrap();
        let mut ids: Vec<_> = parse_sessions_output(&stdout, project)
            .unwrap()
            .iter()
            .map(|meta| meta.id.clone())
            .collect();
        ids.sort();
        assert_eq!(ids, ["legacy", "relative"]);

        // 默认递归扫描与 custom 平铺扫描重叠时按文件路径去重。
        let nested_dir = agent_path(home.path()).join("sessions/nested");
        let duplicate = nested_dir.join("duplicate.jsonl");
        write_session(&duplicate, &physical_project, "duplicate", None);
        let stdout = String::from_utf8(
            run_fixture(
                &payload::build_sessions_script(project),
                home.path(),
                &[
                    ("PI_CODING_AGENT_DIR", agent),
                    ("PI_CODING_AGENT_SESSION_DIR", nested_dir.to_str().unwrap()),
                ],
                None,
            )
            .stdout,
        )
        .unwrap();
        let duplicate = fs::canonicalize(duplicate).unwrap();
        assert_eq!(
            stdout
                .lines()
                .filter(|line| *line == format!("PIX_SESSION_FILE={}", duplicate.display()))
                .count(),
            1
        );
        let mut ids: Vec<_> = parse_sessions_output(&stdout, project)
            .unwrap()
            .iter()
            .map(|meta| meta.id.clone())
            .collect();
        ids.sort();
        assert_eq!(ids, ["duplicate", "legacy"]);
    }

    #[cfg(unix)]
    fn agent_path(home: &std::path::Path) -> std::path::PathBuf {
        home.join("agent")
    }

    #[cfg(unix)]
    #[test]
    fn local_search_scans_custom_session_dir_flat_only() {
        use std::fs;

        let home = FixtureHome::new("pix-custom-session-search");
        let agent = home.path().join("agent");
        let project = home.path().join("project");
        fs::create_dir_all(project.join(".pi")).unwrap();
        let physical_project = fs::canonicalize(&project).unwrap();
        let custom = project.join("custom");
        let direct = custom.join("direct.jsonl");
        write_session(
            &direct,
            &physical_project,
            "direct",
            Some("needle in direct"),
        );
        let nested = custom.join("nested/ignored.jsonl");
        write_session(
            &nested,
            &physical_project,
            "nested",
            Some("needle in nested"),
        );
        fs::write(
            project.join(".pi/settings.json"),
            r#"{"sessionDir":"custom"}"#,
        )
        .unwrap();
        let project = physical_project.to_str().unwrap();
        let output = run_fixture(
            &payload::build_session_search_script(project, "needle"),
            home.path(),
            &[("PI_CODING_AGENT_DIR", agent.to_str().unwrap())],
            None,
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        let hits = parse_session_search_output(&stdout).expect("DONE 应存在");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].session.id, "direct");
        assert_eq!(
            hits[0].session.file,
            fs::canonicalize(direct).unwrap().to_string_lossy()
        );
        assert!(!stdout.contains(fs::canonicalize(nested).unwrap().to_str().unwrap()));
    }

    #[cfg(unix)]
    #[test]
    fn local_snapshot_authorizes_custom_session_dir_by_actual_cwd_and_stays_flat() {
        use std::fs;

        let home = FixtureHome::new("pix-custom-session-snapshot");
        let project = home.path().join("project");
        fs::create_dir_all(project.join(".pi")).unwrap();
        let physical_project = fs::canonicalize(&project).unwrap();
        let custom = project.join("custom");
        let original = custom.join("original.jsonl");
        write_session(&original, &physical_project, "original", Some("hello"));
        fs::write(
            project.join(".pi/settings.json"),
            r#"{"sessionDir":"custom"}"#,
        )
        .unwrap();
        let script = payload::build_session_snapshot_script();
        let request = serde_json::json!({"op": "read", "file": original.to_str().unwrap()});
        let output = run_fixture(&script, home.path(), &[], Some(&request.to_string()));
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        let response: Value = serde_json::from_str(
            stdout
                .lines()
                .find_map(|line| line.strip_prefix("PIX_SESSION_SNAPSHOT="))
                .expect("snapshot 响应应存在"),
        )
        .unwrap();
        assert_eq!(
            response["content"].as_str(),
            Some(fs::read_to_string(&original).unwrap().as_str())
        );

        // 同一 custom 目录的嵌套文件不获得授权。
        let nested = custom.join("nested/rejected.jsonl");
        write_session(&nested, &physical_project, "nested", None);
        let request = serde_json::json!({"op": "read", "file": nested.to_str().unwrap()});
        let output = run_fixture(&script, home.path(), &[], Some(&request.to_string()));
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("Invalid session path"));

        // write 落在已授权的 custom 目录内，并写入 sidecar。
        let request = serde_json::json!({
            "op": "write",
            "file": original.to_str().unwrap(),
            "name": "copy.jsonl",
            "content": "{\"type\":\"session\",\"id\":\"copy\"}\n",
        });
        let output = run_fixture(&script, home.path(), &[], Some(&request.to_string()));
        assert!(output.status.success());
        let stdout = String::from_utf8(output.stdout).unwrap();
        let response: Value = serde_json::from_str(
            stdout
                .lines()
                .find_map(|line| line.strip_prefix("PIX_SESSION_SNAPSHOT="))
                .expect("snapshot 响应应存在"),
        )
        .unwrap();
        let copy = custom.join("copy.jsonl");
        assert_eq!(response["file"].as_str(), copy.to_str());
        assert!(copy.is_file());
        assert!(custom.join("copy.pix.json").is_file());

        // 环境变量优先于项目设置，旧项目 custom 文件随之失去授权。
        let env_dir = home.path().join("env-sessions");
        let env_file = env_dir.join("env.jsonl");
        write_session(&env_file, &physical_project, "env", None);
        let request = serde_json::json!({"op": "read", "file": env_file.to_str().unwrap()});
        let output = run_fixture(
            &script,
            home.path(),
            &[("PI_CODING_AGENT_SESSION_DIR", env_dir.to_str().unwrap())],
            Some(&request.to_string()),
        );
        assert!(output.status.success());
        let request = serde_json::json!({"op": "read", "file": original.to_str().unwrap()});
        let output = run_fixture(
            &script,
            home.path(),
            &[("PI_CODING_AGENT_SESSION_DIR", env_dir.to_str().unwrap())],
            Some(&request.to_string()),
        );
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("Invalid session path"));
    }

    // ---- 实机集成测试（契约 P2 §6）：需 WSL 测试环境（wsl-test-env.md）。
    // 运行：cargo test ssh_real -- --ignored（环境变量见 real_env）。

    use crate::ssh::backend::RemoteEndpoint;
    use crate::ssh::transport::remote_exec_with_stdin;
    use crate::ssh::transport::{remote_exec, AuthMethod};
    use crate::ssh::SshEndpoint;

    struct RealEnv {
        endpoint: SshEndpoint,
        project: String,
        host: String,
        port: u16,
        user: String,
    }

    /// 读取实机环境变量（契约 P2 §6 冻结名，任一缺失则跳过）。
    fn real_env() -> Option<RealEnv> {
        let missing: Vec<&str> = [
            "PIX_SSH_TEST_HOST",
            "PIX_SSH_TEST_PORT",
            "PIX_SSH_TEST_USER",
            "PIX_SSH_TEST_KEY_PATH",
            "PIX_SSH_TEST_PROJECT",
        ]
        .iter()
        .copied()
        .filter(|key| std::env::var(key).is_err())
        .collect();
        if !missing.is_empty() {
            eprintln!("跳过实机测试：缺少环境变量 {missing:?}");
            return None;
        }
        let host = std::env::var("PIX_SSH_TEST_HOST").unwrap();
        let port: u16 = std::env::var("PIX_SSH_TEST_PORT")
            .unwrap()
            .parse()
            .expect("PIX_SSH_TEST_PORT 必须是十进制端口");
        let user = std::env::var("PIX_SSH_TEST_USER").unwrap();
        let key_path = std::env::var("PIX_SSH_TEST_KEY_PATH").unwrap();
        let project = std::env::var("PIX_SSH_TEST_PROJECT").unwrap();
        Some(RealEnv {
            endpoint: SshEndpoint {
                host: host.clone(),
                port,
                user: Some(user.clone()),
                key_path: Some(key_path),
                auth_method: AuthMethod::Key,
                key_passphrase: None,
                password: None,
            },
            project,
            host,
            port,
            user,
        })
    }

    impl RealEnv {
        fn uri_for(&self, path: &str) -> String {
            format!("ssh://{}@{}:{}{}", self.user, self.host, self.port, path)
        }

        fn remote_endpoint(&self) -> RemoteEndpoint {
            RemoteEndpoint::Ssh(self.endpoint.clone())
        }

        async fn remote_home(&self) -> String {
            let output = remote_exec(
                &self.remote_endpoint(),
                "echo \"PIX_TEST_HOME=$HOME\"\n",
                Duration::from_secs(15),
            )
            .await
            .expect("读取远端 HOME 应成功");
            output
                .stdout
                .lines()
                .rev()
                .find_map(|line| line.strip_prefix("PIX_TEST_HOME="))
                .map(str::trim)
                .filter(|home| !home.is_empty())
                .expect("远端应输出 PIX_TEST_HOME=")
                .to_string()
        }
    }

    /// S-R1：远端 realpath 把别名符号链接归一化后，`resolve_path_rebind`
    /// 产出回绑结果，重建 URI 的 host/port/user 不变、path 为物理路径。
    #[tokio::test]
    #[ignore]
    async fn ssh_real_realpath_rebind_resolves_alias_symlink() {
        let Some(env) = real_env() else { return };
        // 实机用例共享单 sshd，统一串行执行（见 ssh_real_lock）。
        let _serial = crate::ssh::transport::ssh_real_lock();
        let home = env.remote_home().await;
        // 别名按用例独立命名，避免并行用例间的清理竞态。
        let alias = format!("{home}/pix-ssh-alias-r1");
        let setup = format!(
            "ln -sfn {} {}\n",
            payload::posix_quote(&env.project),
            payload::posix_quote(&alias)
        );
        remote_exec(&env.remote_endpoint(), &setup, Duration::from_secs(15))
            .await
            .expect("创建远端符号链接应成功");
        let uri = env.uri_for(&alias);
        let result = crate::rpc::resolve_path_rebind(&env.remote_endpoint(), &uri, &alias).await;
        // 清理符号链接（不影响断言）。
        let _ = remote_exec(
            &env.remote_endpoint(),
            &format!("rm -f {}\n", payload::posix_quote(&alias)),
            Duration::from_secs(15),
        )
        .await;
        match result.expect("回绑解析应成功") {
            crate::rpc::PathRebind::Rebound {
                resolved,
                rebound_project,
            } => {
                assert_eq!(resolved, env.project, "回绑 path 应为物理路径");
                assert_eq!(rebound_project, env.uri_for(&env.project));
            }
            other => panic!("期望 Rebound，实际 {other:?}"),
        }
    }

    /// S-R2：`ssh_sessions` 扫描——临时会话文件（PIX_TEST_ 前缀）可扫到、
    /// 删除后消失；cwd 为别名路径的会话因 PIX_SESSION_CWD 物理路径兜底仍被收录。
    #[tokio::test]
    #[ignore]
    async fn ssh_real_sessions_scan_finds_and_filters_temp_sessions() {
        let Some(env) = real_env() else { return };
        // 实机用例共享单 sshd，统一串行执行（见 ssh_real_lock）。
        let _serial = crate::ssh::transport::ssh_real_lock();
        let home = env.remote_home().await;
        // 别名按用例独立命名，避免并行用例间的清理竞态。
        let alias = format!("{home}/pix-ssh-alias-r2");
        remote_exec(
            &env.remote_endpoint(),
            &format!(
                "ln -sfn {} {}\n",
                payload::posix_quote(&env.project),
                payload::posix_quote(&alias)
            ),
            Duration::from_secs(15),
        )
        .await
        .expect("创建远端符号链接应成功");

        let marker = format!("PIX_TEST_{}", uuid::Uuid::new_v4());
        let content_main = format!(
            "{{\"type\":\"session\",\"cwd\":\"{}\",\"id\":\"{marker}\",\"timestamp\":\"2026-10-06T00:00:00.000Z\"}}\n{{\"type\":\"session_info\",\"name\":\"{marker}\"}}\n",
            env.project
        );
        let content_alias = format!(
            "{{\"type\":\"session\",\"cwd\":\"{}\",\"id\":\"{marker}-alias\",\"timestamp\":\"2026-10-06T00:00:01.000Z\"}}\n{{\"type\":\"session_info\",\"name\":\"{marker}-alias\"}}\n",
            alias
        );
        let file_main = format!("{home}/.pi/agent/sessions/{marker}.jsonl");
        let file_alias = format!("{home}/.pi/agent/sessions/{marker}-alias.jsonl");
        for (file, content) in [(&file_main, &content_main), (&file_alias, &content_alias)] {
            let script = format!(
                "mkdir -p \"$HOME/.pi/agent/sessions\" && cat > {}\n",
                payload::posix_quote(file)
            );
            let output = remote_exec_with_stdin(
                &env.remote_endpoint(),
                &script,
                content.as_bytes(),
                Duration::from_secs(15),
            )
            .await
            .expect("写入远端临时会话文件应成功");
            assert_eq!(output.exit_code, 0);
        }

        let metas = scan_remote_sessions(&env.remote_endpoint(), &env.project)
            .await
            .expect("扫描应成功");
        let main = metas
            .iter()
            .find(|meta| meta.file == file_main)
            .expect("临时会话应被扫到");
        assert_eq!(main.id, marker);
        assert_eq!(main.title.as_deref(), Some(marker.as_str()));
        assert_eq!(main.cwd, env.project);
        assert!(main.mtime_ms > 0, "远端 mtime 应换算为毫秒");
        // 协议语义（契约 P2 §2.2）：脚本只解析查询项目的物理路径（pwd -P），
        // 会话头里记录的别名 cwd 无从远端解析，以物理项目查询时不收录。
        assert!(!metas.iter().any(|meta| meta.file == file_alias));

        // 别名 URI 查询：主会话（cwd=物理路径）经 PIX_SESSION_CWD 物理路径
        // 兜底收录，别名会话（cwd=别名路径）与 URI 路径直接相等收录。
        let metas = scan_remote_sessions(&env.remote_endpoint(), &alias)
            .await
            .expect("别名扫描应成功");
        assert!(
            metas.iter().any(|meta| meta.file == file_main),
            "cwd 为物理路径的会话应因物理路径兜底被别名查询收录"
        );
        assert!(metas.iter().any(|meta| meta.file == file_alias));

        let cleanup = format!(
            "rm -f {} {} {}\n",
            payload::posix_quote(&file_main),
            payload::posix_quote(&file_alias),
            payload::posix_quote(&alias)
        );
        remote_exec(&env.remote_endpoint(), &cleanup, Duration::from_secs(15))
            .await
            .expect("清理远端临时文件应成功");
        let metas = scan_remote_sessions(&env.remote_endpoint(), &env.project)
            .await
            .expect("再次扫描应成功");
        assert!(!metas.iter().any(|meta| meta.file == file_main));
        assert!(!metas.iter().any(|meta| meta.file == file_alias));
    }
}
