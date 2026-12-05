//! Stdio MCP handshakes and paginated tools/list exchanges.
//!
//! `auto` follows Pi 1.8: ask for `initialize` first, fall back to the
//! stateless `2026-07-28` revision through `server/discover` only when the
//! server rejects it, and restart a stdio server once with `2026-07-28` when
//! it exits or refuses discovery on the process that saw `initialize`.
use super::process::{drain_stderr, kill_stdio_child, spawn_command, stderr_tail_detail};
use super::protocol::{
    discover_request, initialize_request, initialize_version, initialized_notification,
    response_result, validate_discover_result, HandshakeFailure, ProtocolMode, CHECK_TIMEOUT,
};
use super::tools::{parse_tool_defs, tools_list_request, TOOLS_MAX_PAGES, TOOLS_TIMEOUT};
use crate::errors::{pix_error, pix_error_detail};
use serde_json::Value;
use tokio::io::BufReader;
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::task::JoinHandle;

const DISCOVER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// One live stdio connection after a completed handshake.
struct StdioConnection {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr_task: Option<JoinHandle<String>>,
    wrapped: bool,
    stateless: bool,
}

impl StdioConnection {
    /// Kill the server and return its stderr tail (empty when it printed nothing).
    async fn close(mut self) -> String {
        kill_stdio_child(&mut self.child, self.wrapped).await;
        stderr_tail_detail(self.stderr_task).await
    }
}

/// Write one JSON-RPC message as a newline-terminated line.
async fn write_line(stdin: &mut ChildStdin, line: &str) -> Result<(), HandshakeFailure> {
    use tokio::io::AsyncWriteExt;
    stdin
        .write_all(line.as_bytes())
        .await
        .map_err(HandshakeFailure::Write)?;
    stdin
        .write_all(b"\n")
        .await
        .map_err(HandshakeFailure::Write)?;
    stdin.flush().await.map_err(HandshakeFailure::Write)
}

/// Read JSON-RPC lines until the response to `id` arrives: Ok(result payload)
/// on success, the JSON-RPC error message on error, HandshakeFailure when the
/// process dies or the pipe breaks first.
async fn read_rpc_response(
    stdout: &mut BufReader<ChildStdout>,
    id: i64,
) -> Result<Value, HandshakeFailure> {
    use tokio::io::AsyncBufReadExt;
    let mut line = String::new();
    loop {
        line.clear();
        match stdout.read_line(&mut line).await {
            Ok(0) => return Err(HandshakeFailure::Exited),
            Ok(_) => {}
            Err(e) => return Err(HandshakeFailure::Read(e)),
        }
        if let Ok(value) = serde_json::from_str::<Value>(line.trim()) {
            if let Some(result) = response_result(&value, id) {
                return result
                    .map(|result| result.clone())
                    .map_err(HandshakeFailure::Rpc);
            }
        }
    }
}

async fn request_with_timeout(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
    request: &str,
    id: i64,
    timeout: std::time::Duration,
) -> Result<Value, HandshakeFailure> {
    write_line(stdin, request).await?;
    match tokio::time::timeout(timeout, read_rpc_response(stdout, id)).await {
        Ok(result) => result,
        Err(_) => Err(HandshakeFailure::Timeout),
    }
}

async fn initialize_once(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
) -> Result<String, HandshakeFailure> {
    let result =
        request_with_timeout(stdin, stdout, &initialize_request(), 1, CHECK_TIMEOUT).await?;
    match initialize_version(&result) {
        Ok(version) => Ok(version),
        Err(super::protocol::InitializeFailure::Rejected(message)) => {
            Err(HandshakeFailure::Rpc(message))
        }
        Err(super::protocol::InitializeFailure::Unsupported(message)) => {
            Err(HandshakeFailure::Invalid(message))
        }
    }
}

async fn discover_once(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
    id: i64,
    timeout: std::time::Duration,
) -> Result<(), HandshakeFailure> {
    let result = request_with_timeout(stdin, stdout, &discover_request(id), id, timeout).await?;
    validate_discover_result(&result).map_err(HandshakeFailure::Rpc)
}

/// Failure while opening a stdio connection. `Rejected` means an auto
/// connection may restart the server once in forced stateless mode.
enum OpenFailure {
    Fatal(String),
    Rejected(String),
}

/// Spawn one process and perform the selected handshake. Auto mode first asks
/// for `initialize`; any JSON-RPC rejection then tries `server/discover` on
/// the same process. Other failures are final because the server did not
/// answer (timeout, closed pipe, spawn error).
async fn open_once(def: &Value, mode: ProtocolMode) -> Result<StdioConnection, OpenFailure> {
    let (mut cmd, wrapped) = spawn_command(def).map_err(OpenFailure::Fatal)?;
    let mut child = cmd.spawn().map_err(|e| {
        OpenFailure::Fatal(pix_error_detail(
            "mcpCheckSpawnFailed",
            "无法启动服务器进程: {detail}",
            e,
        ))
    })?;
    let Some(mut stdin) = child.stdin.take() else {
        kill_stdio_child(&mut child, wrapped).await;
        return Err(OpenFailure::Fatal(pix_error(
            "mcpCheckWriteFailed",
            "无法写入服务器标准输入",
        )));
    };
    let Some(stdout) = child.stdout.take() else {
        kill_stdio_child(&mut child, wrapped).await;
        return Err(OpenFailure::Fatal(pix_error(
            "mcpCheckReadFailed",
            "无法读取服务器标准输出",
        )));
    };
    let mut stdout = BufReader::new(stdout);
    let stderr_task = drain_stderr(&mut child);

    let handshake: Result<bool, HandshakeFailure> = match mode {
        ProtocolMode::Stateless => discover_once(&mut stdin, &mut stdout, 1, CHECK_TIMEOUT)
            .await
            .map(|_| true),
        ProtocolMode::Auto => match initialize_once(&mut stdin, &mut stdout).await {
            Ok(_) => Ok(false),
            Err(HandshakeFailure::Rpc(_)) => {
                match discover_once(&mut stdin, &mut stdout, 2, DISCOVER_TIMEOUT).await {
                    Ok(()) => Ok(true),
                    // A timeout means the legacy server ignores unknown requests: restarting it
                    // with the stateless revision would not help.
                    Err(HandshakeFailure::Timeout) => Err(HandshakeFailure::Timeout),
                    Err(_) => {
                        kill_stdio_child(&mut child, wrapped).await;
                        let detail = stderr_tail_detail(stderr_task).await;
                        return Err(OpenFailure::Rejected(format!(
                            "服务器拒绝了 initialize 和 server/discover{detail}"
                        )));
                    }
                }
            }
            Err(failure) => Err(failure),
        },
    };

    match handshake {
        Ok(stateless) => Ok(StdioConnection {
            child,
            stdin,
            stdout,
            stderr_task,
            wrapped,
            stateless,
        }),
        Err(failure) => {
            kill_stdio_child(&mut child, wrapped).await;
            let detail = stderr_tail_detail(stderr_task).await;
            Err(OpenFailure::Fatal(failure.into_error(detail)))
        }
    }
}

async fn open_stdio(def: &Value, mode: ProtocolMode) -> Result<StdioConnection, String> {
    match mode {
        ProtocolMode::Stateless => {
            open_once(def, ProtocolMode::Stateless)
                .await
                .map_err(|failure| match failure {
                    OpenFailure::Fatal(error) | OpenFailure::Rejected(error) => error,
                })
        }
        ProtocolMode::Auto => match open_once(def, ProtocolMode::Auto).await {
            Ok(connection) => Ok(connection),
            Err(OpenFailure::Fatal(error)) => Err(error),
            // Pi starts a stdio server once more when it rejects `initialize` and then
            // exits or refuses `server/discover`; in practice those servers only
            // implement the stateless revision on a fresh process.
            Err(OpenFailure::Rejected(rejection)) => {
                match open_once(def, ProtocolMode::Stateless).await {
                    Ok(connection) => Ok(connection),
                    // Report the original rejection, like Pi's auto connection does.
                    Err(_) => Err(rejection),
                }
            }
        },
    }
}

pub(super) async fn check_stdio(def: &Value) -> Result<u128, String> {
    let mode = ProtocolMode::from_def(def)?;
    let started = std::time::Instant::now();
    let connection = open_stdio(def, mode).await?;
    let latency = started.elapsed().as_millis();
    connection.close().await;
    Ok(latency)
}

/// stdio tools/list: connect with the configured protocol mode, then page
/// through `tools/list` on the negotiated revision.
pub(super) async fn fetch_stdio_tools(def: &Value) -> Result<Vec<Value>, String> {
    let mode = ProtocolMode::from_def(def)?;
    let mut connection = open_stdio(def, mode)
        .await
        .map_err(|error| pix_error_detail("mcpToolsFailed", "获取工具定义失败: {detail}", error))?;

    let exchange = async {
        if !connection.stateless {
            // The notification is fire-and-forget; servers answer only the requests.
            let _ = write_line(&mut connection.stdin, &initialized_notification()).await;
        }
        let mut tools: Vec<Value> = Vec::new();
        let mut cursor: Option<String> = None;
        for id in 2..(2 + TOOLS_MAX_PAGES as i64) {
            write_line(
                &mut connection.stdin,
                &tools_list_request(id, cursor.as_deref(), connection.stateless),
            )
            .await?;
            let result = read_rpc_response(&mut connection.stdout, id).await?;
            tools.extend(parse_tool_defs(&result));
            cursor = result
                .get("nextCursor")
                .and_then(|v| v.as_str())
                .map(String::from);
            if cursor.is_none() {
                break;
            }
        }
        Ok::<Vec<Value>, HandshakeFailure>(tools)
    };
    let outcome = tokio::time::timeout(TOOLS_TIMEOUT, exchange).await;
    let detail = connection.close().await;
    match outcome {
        Ok(Ok(tools)) => Ok(tools),
        Ok(Err(failure)) => Err(pix_error_detail(
            "mcpToolsFailed",
            "获取工具定义失败: {detail}",
            format!("{failure}{detail}"),
        )),
        Err(_) => Err(pix_error_detail(
            "mcpToolsTimeout",
            "获取工具定义超时（30 秒）{detail}",
            detail,
        )),
    }
}

/// Mock stdio MCP servers exercising legacy initialize, stateless discovery,
/// and the auto fallback/restart paths. They need `node` on PATH — always true
/// in a development environment — and skip otherwise.
#[cfg(test)]
mod fetch_stdio_tests {
    use super::*;

    /// Legacy server with two pages; `initialize` returns the requested old
    /// revision and a complete result shape.
    const LEGACY_SERVER: &str = r#"
import { createInterface } from "node:readline";
const page1 = { tools: [
  { name: "alpha", description: "Alpha tool", inputSchema: { type: "object", properties: { a: { type: "string" } } } },
  { name: "beta", title: "Beta titled", inputSchema: { type: "object" } },
], nextCursor: "page2" };
const page2 = { tools: [
  { name: "gamma", inputSchema: "not-an-object" },
  { description: "no name" },
] };
const rl = createInterface({ input: process.stdin });
for await (const line of rl) {
  let msg;
  try { msg = JSON.parse(line); } catch { continue; }
  if (msg.method === "initialize") {
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: {
      protocolVersion: msg.params?.protocolVersion ?? "2024-11-05",
      capabilities: { tools: {} },
      serverInfo: { name: "mock-legacy", version: "1.0.0" },
    } }) + "\n");
  } else if (msg.method === "tools/list") {
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: msg.params?.cursor === "page2" ? page2 : page1 }) + "\n");
  }
}
"#;

    /// Stateless-only server: rejects initialize, then answers discover and
    /// tools/list with stateless request metadata.
    const STATELESS_SERVER: &str = r#"
import { createInterface } from "node:readline";
const page = { tools: [{ name: "stateless", description: "Stateless tool", inputSchema: { type: "object" } }] };
const rl = createInterface({ input: process.stdin });
for await (const line of rl) {
  let msg;
  try { msg = JSON.parse(line); } catch { continue; }
  if (msg.method === "initialize") {
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, error: { code: -32601, message: "initialize not supported" } }) + "\n");
  } else if (msg.method === "server/discover") {
    if (!msg.params?._meta?.["io.modelcontextprotocol/protocolVersion"]) {
      process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, error: { code: -32602, message: "missing stateless metadata" } }) + "\n");
    } else {
      process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: {
        supportedVersions: ["2026-07-28"], capabilities: { tools: {} },
      } }) + "\n");
    }
  } else if (msg.method === "tools/list") {
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: page }) + "\n");
  }
}
"#;

    /// Rejects initialize and exits, forcing the auto path to restart with
    /// the stateless revision. The marker file makes the second process
    /// answer discovery even though it never saw initialize.
    const RESTART_SERVER: &str = r#"
import { existsSync, writeFileSync } from "node:fs";
import { createInterface } from "node:readline";
const marker = process.argv[2];
const first = !existsSync(marker);
if (first) writeFileSync(marker, "seen");
const rl = createInterface({ input: process.stdin });
for await (const line of rl) {
  let msg;
  try { msg = JSON.parse(line); } catch { continue; }
  if (msg.method === "initialize" && first) {
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, error: { code: -32601, message: "no initialize" } }) + "\n");
  } else if (msg.method === "server/discover" && first) {
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, error: { code: -32601, message: "no discover on this process" } }) + "\n");
  } else if (msg.method === "server/discover" && !first) {
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: {
      supportedVersions: ["2026-07-28"], capabilities: { tools: {} },
    } }) + "\n");
  } else if (msg.method === "tools/list" && !first) {
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: {
      tools: [{ name: "restarted", inputSchema: { type: "object" } }],
    } }) + "\n");
  }
}
"#;

    fn node() -> Option<String> {
        let names: &[&str] = if cfg!(windows) {
            &["node.exe", "node.cmd", "node"]
        } else {
            &["node"]
        };
        for dir in std::env::split_paths(&std::env::var_os("PATH")?) {
            for name in names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate.to_string_lossy().into_owned());
                }
            }
        }
        None
    }

    fn write_mock(dir: &tempfile::TempDir, name: &str, source: &str) -> std::path::PathBuf {
        let path = dir.path().join(name);
        std::fs::write(&path, source).unwrap();
        path
    }

    #[tokio::test]
    async fn fetch_stdio_tools_auto_uses_legacy_initialize() {
        let Some(node) = node() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mock = write_mock(&dir, "legacy.mjs", LEGACY_SERVER);
        let def = serde_json::json!({ "command": node, "args": [mock.to_string_lossy()] });
        let tools = fetch_stdio_tools(&def).await.expect("fetch should succeed");
        assert_eq!(tools.len(), 3);
        assert_eq!(tools[0]["name"], "alpha");
        assert_eq!(tools[0]["description"], "Alpha tool");
        assert_eq!(tools[0]["inputSchema"]["properties"]["a"]["type"], "string");
        assert_eq!(tools[1]["name"], "beta");
        // Title fallback applied, like pi's tool definitions.
        assert_eq!(tools[1]["description"], "Beta titled");
        assert!(
            tools[2].get("inputSchema").is_none(),
            "non-object schema is dropped"
        );
    }

    #[tokio::test]
    async fn fetch_stdio_tools_auto_falls_back_to_stateless_discovery() {
        let Some(node) = node() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mock = write_mock(&dir, "stateless.mjs", STATELESS_SERVER);
        let def = serde_json::json!({ "command": node, "args": [mock.to_string_lossy()] });
        let tools = fetch_stdio_tools(&def).await.expect("fetch should succeed");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "stateless");
    }

    #[tokio::test]
    async fn fetch_stdio_tools_forced_stateless_skips_initialize() {
        let Some(node) = node() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mock = write_mock(&dir, "forced.mjs", STATELESS_SERVER);
        let def = serde_json::json!({
            "command": node,
            "args": [mock.to_string_lossy()],
            "protocol": "2026-07-28",
        });
        let tools = fetch_stdio_tools(&def).await.expect("fetch should succeed");
        assert_eq!(tools[0]["name"], "stateless");
    }

    #[tokio::test]
    async fn fetch_stdio_tools_auto_restarts_stateless_only_server() {
        let Some(node) = node() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mock = write_mock(&dir, "restart.mjs", RESTART_SERVER);
        let marker = dir.path().join("seen");
        let def = serde_json::json!({
            "command": node,
            "args": [mock.to_string_lossy(), marker.to_string_lossy()],
        });
        let tools = fetch_stdio_tools(&def).await.expect("fetch should succeed");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "restarted");
    }
}
