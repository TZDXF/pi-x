//! Shared MCP protocol messages, version selection and JSON-RPC matching.
//!
//! Pi 1.8 starts with the latest legacy `initialize` revision (`2025-11-25`)
//! and only falls back to the stateless `2026-07-28` revision when a server
//! rejects `initialize`. `"protocol": "2026-07-28"` in mcp.json forces the
//! stateless revision and skips `initialize` entirely.
use crate::errors::pix_error_detail;
use serde_json::{json, Map, Value};
use std::time::Duration;
pub(super) const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
/// Pi 1.8 asks for the newest legacy revision first; servers may negotiate an
/// older one from the supported list below.
pub(super) const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";
pub(super) const STATELESS_PROTOCOL_VERSION: &str = "2026-07-28";
pub(super) const AUTO_PROTOCOL: &str = "auto";
pub(super) const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &[
    LATEST_PROTOCOL_VERSION,
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
];

/// Protocol mode from `mcp.json`; absent means Pi's default `auto`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProtocolMode {
    Auto,
    Stateless,
}

impl ProtocolMode {
    pub(super) fn from_def(def: &Value) -> Result<Self, String> {
        match def.get("protocol") {
            None | Some(Value::Null) => Ok(Self::Auto),
            Some(Value::String(value)) if value == AUTO_PROTOCOL => Ok(Self::Auto),
            Some(Value::String(value)) if value == STATELESS_PROTOCOL_VERSION => {
                Ok(Self::Stateless)
            }
            Some(Value::String(value)) => Err(pix_error_detail(
                "mcpProtocolInvalid",
                "该服务器的 protocol 不受支持: {detail}",
                value,
            )),
            Some(value) => Err(pix_error_detail(
                "mcpProtocolInvalid",
                "该服务器的 protocol 必须是 auto 或 2026-07-28: {detail}",
                value,
            )),
        }
    }
}

fn client_info() -> Value {
    json!({ "name": "pix", "version": env!("CARGO_PKG_VERSION") })
}

/// Metadata every stateless (2026-07-28) request carries in `params._meta`.
fn stateless_meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": STATELESS_PROTOCOL_VERSION,
        "io.modelcontextprotocol/clientInfo": client_info(),
        "io.modelcontextprotocol/clientCapabilities": {},
    })
}

/// Merge the stateless request metadata into request params, keeping existing keys.
pub(super) fn stateless_params(params: Option<Map<String, Value>>) -> Value {
    let mut params = params.unwrap_or_default();
    let existing_meta = params
        .remove("_meta")
        .and_then(|meta| meta.as_object().cloned())
        .unwrap_or_default();
    let mut meta = existing_meta;
    if let Value::Object(defaults) = stateless_meta() {
        for (key, value) in defaults {
            meta.insert(key, value);
        }
    }
    params.insert("_meta".to_string(), Value::Object(meta));
    Value::Object(params)
}

/// JSON-RPC `initialize` request; id 1 is matched in responses.
pub(super) fn initialize_request() -> String {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": LATEST_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": client_info()
        }
    })
    .to_string()
}

/// JSON-RPC `server/discover`, the stateless revision's only connection request.
pub(super) fn discover_request(id: i64) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "server/discover",
        "params": stateless_params(None)
    })
    .to_string()
}

/// Why an `initialize` result is not a usable legacy negotiation. Pi 1.8
/// answers malformed or stateless initialize results with `server/discover`,
/// but stops on an unsupported version without falling back.
#[derive(Debug)]
pub(super) enum InitializeFailure {
    Rejected(String),
    Unsupported(String),
}

/// Validate an `initialize` result and return the negotiated legacy version.
pub(super) fn initialize_version(result: &Value) -> Result<String, InitializeFailure> {
    let protocol = result
        .get("protocolVersion")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            InitializeFailure::Rejected("无效的 MCP initialize 结果：缺少 protocolVersion".into())
        })?;
    if protocol == STATELESS_PROTOCOL_VERSION {
        return Err(InitializeFailure::Rejected(
            "服务器在 initialize 中返回了 2026-07-28（无状态协议）".into(),
        ));
    }
    if !SUPPORTED_PROTOCOL_VERSIONS.contains(&protocol) {
        return Err(InitializeFailure::Unsupported(format!(
            "MCP 服务器选择了不支持的协议版本 {protocol}"
        )));
    }
    let capabilities = result.get("capabilities").filter(|value| value.is_object());
    let server_info = result.get("serverInfo").filter(|value| value.is_object());
    if capabilities.is_none() || server_info.is_none() {
        return Err(InitializeFailure::Rejected(
            "无效的 MCP initialize 结果".into(),
        ));
    }
    Ok(protocol.to_string())
}

/// Validate a `server/discover` result for the stateless revision.
pub(super) fn validate_discover_result(result: &Value) -> Result<(), String> {
    let supported = result
        .get("supportedVersions")
        .and_then(Value::as_array)
        .ok_or_else(|| "无效的 MCP server/discover 结果：缺少 supportedVersions".to_string())?;
    if !supported
        .iter()
        .any(|version| version.as_str() == Some(STATELESS_PROTOCOL_VERSION))
    {
        return Err("MCP 服务器未声明支持 2026-07-28".to_string());
    }
    if !result.get("capabilities").is_some_and(Value::is_object) {
        return Err("无效的 MCP server/discover 结果：缺少 capabilities".to_string());
    }
    Ok(())
}

/// Match a parsed JSON-RPC response to `id`: Some(Ok(result)) = success
/// result, Some(Err(text)) = JSON-RPC error, None = a different message.
pub(super) fn response_result<'a>(value: &'a Value, id: i64) -> Option<Result<&'a Value, String>> {
    let object = value.as_object()?;
    if !rpc_id_matches(object.get("id"), id) {
        return None;
    }
    if let Some(result) = object.get("result") {
        return Some(Ok(result));
    }
    let error = object.get("error");
    let message = error
        .and_then(|e| e.get("message"))
        .and_then(|m| m.as_str())
        .unwrap_or("request error");
    Some(Err(message.to_string()))
}

/// Pi also matches string ids echoed by servers (for example `"1"` for `1`).
fn rpc_id_matches(value: Option<&Value>, id: i64) -> bool {
    match value {
        Some(Value::Number(number)) => number.as_i64() == Some(id),
        Some(Value::String(text)) => text.parse::<i64>().ok() == Some(id),
        _ => false,
    }
}

/// How a handshake failed. Error strings are built only after the child is
/// gone so the stderr tail can be attached to the message.
pub(super) enum HandshakeFailure {
    Write(std::io::Error),
    Read(std::io::Error),
    /// stdout hit EOF: the process died before answering.
    Exited,
    Timeout,
    /// The server answered with a JSON-RPC error.
    Rpc(String),
    /// The server answered, but with a result this client cannot use and
    /// which is not a reason to try the stateless revision.
    Invalid(String),
}

impl std::fmt::Display for HandshakeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HandshakeFailure::Write(e) => write!(f, "{e}"),
            HandshakeFailure::Read(e) => write!(f, "{e}"),
            HandshakeFailure::Exited => write!(f, "服务器进程在返回结果前退出"),
            HandshakeFailure::Timeout => write!(f, "等待响应超时"),
            HandshakeFailure::Rpc(message) | HandshakeFailure::Invalid(message) => {
                write!(f, "{message}")
            }
        }
    }
}

impl HandshakeFailure {
    /// Build the coded error; `detail` is the pre-formatted stderr suffix
    /// (empty when the server printed nothing).
    pub(super) fn into_error(self, detail: String) -> String {
        match self {
            HandshakeFailure::Write(e) => pix_error_detail(
                "mcpCheckWriteFailed",
                "写入 initialize 请求失败: {detail}",
                e,
            ),
            HandshakeFailure::Read(e) => {
                pix_error_detail("mcpCheckReadFailed", "读取服务器输出失败: {detail}", e)
            }
            HandshakeFailure::Exited => {
                pix_error_detail("mcpCheckExited", "服务器进程在握手前退出{detail}", detail)
            }
            HandshakeFailure::Timeout => pix_error_detail(
                "mcpCheckTimeout",
                "连接检测超时（15 秒），服务器未响应 MCP 握手{detail}",
                detail,
            ),
            HandshakeFailure::Rpc(message) | HandshakeFailure::Invalid(message) => message,
        }
    }
}

/// JSON-RPC `notifications/initialized`, sent after a legacy initialize result.
pub(super) fn initialized_notification() -> String {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    })
    .to_string()
}

/// Extract the JSON-RPC response with `id` from an HTTP body that is either
/// plain JSON or an SSE stream of `data:` lines. None = no matching response.
pub(super) fn extract_rpc_body(
    body: &str,
    content_type: &str,
    id: i64,
) -> Option<Result<Value, String>> {
    if content_type.contains("text/event-stream") {
        for line in body.lines() {
            let data = line.strip_prefix("data:").map(str::trim).unwrap_or("");
            if let Ok(value) = serde_json::from_str::<Value>(data) {
                if let Some(result) = response_result(&value, id) {
                    return Some(result.cloned());
                }
            }
        }
        None
    } else {
        let value: Value = serde_json::from_str(body.trim()).ok()?;
        response_result(&value, id).map(|result| result.cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_is_the_default_protocol_and_only_pi_18_modes_are_accepted() {
        assert_eq!(
            ProtocolMode::from_def(&json!({})).unwrap(),
            ProtocolMode::Auto
        );
        assert_eq!(
            ProtocolMode::from_def(&json!({ "protocol": "auto" })).unwrap(),
            ProtocolMode::Auto
        );
        assert_eq!(
            ProtocolMode::from_def(&json!({ "protocol": "2026-07-28" })).unwrap(),
            ProtocolMode::Stateless
        );
        for invalid in [
            json!({ "protocol": "2025-11-25" }),
            json!({ "protocol": "2024-11-05" }),
            json!({ "protocol": true }),
        ] {
            assert!(ProtocolMode::from_def(&invalid).is_err());
        }
    }

    #[test]
    fn initialize_uses_pi_18_latest_legacy_revision() {
        let request: Value = serde_json::from_str(&initialize_request()).unwrap();
        assert_eq!(
            request["params"]["protocolVersion"],
            LATEST_PROTOCOL_VERSION
        );
        assert!(request["params"].get("_meta").is_none());
    }

    #[test]
    fn stateless_requests_carry_protocol_metadata() {
        let discover: Value = serde_json::from_str(&discover_request(1)).unwrap();
        assert_eq!(discover["method"], "server/discover");
        assert_eq!(
            discover["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"],
            STATELESS_PROTOCOL_VERSION
        );
        assert_eq!(
            discover["params"]["_meta"]["io.modelcontextprotocol/clientInfo"]["name"],
            "pix"
        );
        let merged = stateless_params(Some(
            [("cursor".to_string(), json!("next"))]
                .into_iter()
                .collect(),
        ));
        assert_eq!(merged["cursor"], "next");
        assert_eq!(
            merged["_meta"]["io.modelcontextprotocol/clientCapabilities"],
            json!({})
        );
    }

    #[test]
    fn initialize_and_discover_results_are_validated() {
        let initialize: Value = serde_json::from_str(
            r#"{"protocolVersion":"2025-11-25","capabilities":{},"serverInfo":{"name":"s","version":"1"}}"#,
        )
        .unwrap();
        assert_eq!(
            initialize_version(&initialize).unwrap(),
            LATEST_PROTOCOL_VERSION
        );
        let discover: Value =
            serde_json::from_str(r#"{"supportedVersions":["2026-07-28"],"capabilities":{}}"#)
                .unwrap();
        assert!(validate_discover_result(&discover).is_ok());
        let stateless_init: Value = serde_json::json!({ "protocolVersion": "2026-07-28" });
        assert!(matches!(
            initialize_version(&stateless_init),
            Err(InitializeFailure::Rejected(_))
        ));
        let future_init: Value = serde_json::json!({
            "protocolVersion": "2027-01-01", "capabilities": {},
            "serverInfo": { "name": "s", "version": "1" }
        });
        assert!(matches!(
            initialize_version(&future_init),
            Err(InitializeFailure::Unsupported(_))
        ));
        let missing: Value =
            serde_json::json!({ "supportedVersions": ["2025-11-25"], "capabilities": {} });
        assert!(validate_discover_result(&missing).is_err());
    }

    #[test]
    fn response_result_matches_requested_id_and_string_ids() {
        let ok: Value =
            serde_json::from_str(r#"{"jsonrpc":"2.0","id":3,"result":{"tools":[]}}"#).unwrap();
        assert_eq!(
            response_result(&ok, 3).unwrap().unwrap()["tools"],
            serde_json::json!([])
        );
        let string_id: Value = serde_json::from_str(
            r#"{"jsonrpc":"2.0","id":"3","result":{"protocolVersion":"2025-11-25"}}"#,
        )
        .unwrap();
        assert!(response_result(&string_id, 3).is_some());
        let error: Value =
            serde_json::from_str(r#"{"jsonrpc":"2.0","id":3,"error":{"message":"nope"}}"#).unwrap();
        assert_eq!(response_result(&ok, 2), None);
        assert_eq!(response_result(&error, 3), Some(Err("nope".into())));
        let notification: Value =
            serde_json::from_str(r#"{"jsonrpc":"2.0","method":"notifications/x"}"#).unwrap();
        assert!(response_result(&notification, 1).is_none());
    }

    #[test]
    fn extract_rpc_body_reads_json_and_sse() {
        let json_body = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"a"}]}}"#;
        let extracted = extract_rpc_body(json_body, "application/json", 2)
            .unwrap()
            .unwrap();
        assert_eq!(extracted["tools"][0]["name"], "a");
        let sse_body =
            "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[]}}\n\n";
        let extracted = extract_rpc_body(sse_body, "text/event-stream", 2)
            .unwrap()
            .unwrap();
        assert!(extracted["tools"].is_array());
        // Non-matching ids and JSON-RPC errors surface distinctly.
        assert!(extract_rpc_body(json_body, "application/json", 9).is_none());
        let error_body = r#"{"jsonrpc":"2.0","id":2,"error":{"message":"boom"}}"#;
        assert_eq!(
            extract_rpc_body(error_body, "application/json", 2).unwrap(),
            Err("boom".into())
        );
        // Notifications (202, empty body) yield no result.
        assert!(extract_rpc_body("", "application/json", 2).is_none());
    }
}
