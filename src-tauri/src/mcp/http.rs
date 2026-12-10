//! Streamable HTTP handshakes and paginated tools/list.
//!
//! Auto uses Pi 1.8's legacy `initialize` first and falls back to the stateless
//! `2026-07-28` revision through `server/discover` when the server rejects the
//! handshake. Forced `2026-07-28` skips `initialize`; stateless requests carry
//! the protocol metadata in `_meta` and the matching `Mcp-*` HTTP headers.
use super::config::{def_str, def_string_record};
use super::credential::{auth_provider, provider_bearer};
use super::protocol::{
    discover_request, extract_rpc_body, initialize_request, initialize_version,
    initialized_notification, validate_discover_result, ProtocolMode, CHECK_TIMEOUT,
    STATELESS_PROTOCOL_VERSION,
};
use super::tools::{parse_tool_defs, tools_list_request, TOOLS_MAX_PAGES};
use crate::errors::{pix_error, pix_error_detail};
use crate::pi_locate::PiInfo;
use serde_json::Value;

struct RawResponse {
    status: u16,
    content_type: String,
    session: Option<String>,
    body: String,
}

struct HttpConnection {
    client: reqwest::Client,
    url: String,
    headers: Vec<(String, String)>,
    session: Option<String>,
    protocol_version: Option<String>,
    stateless: bool,
}

impl HttpConnection {
    /// POST one JSON-RPC message with the connection's session and negotiated
    /// protocol headers, plus method-specific `Mcp-*` headers.
    async fn post(
        &self,
        body: &str,
        extra_headers: &[(&str, &str)],
    ) -> Result<RawResponse, String> {
        post_raw(
            &self.client,
            &self.url,
            &self.headers,
            self.session.as_deref(),
            self.protocol_version.as_deref(),
            extra_headers,
            body,
        )
        .await
    }
}

fn check_http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(CHECK_TIMEOUT)
        // 握手请求携带配置中的自定义头；跟随 30x 会把它们原样带往重定向
        // 目标（重定向型 SSRF），与预览代理保持同一立场：拒绝跟随。被
        // 重定向的服务器会以「服务器返回 HTTP 3xx」报错，改用最终 URL 即可。
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| pix_error_detail("mcpCheckClientFailed", "无法创建 HTTP 客户端: {detail}", e))
}

/// 配置里的 `url` 只允许 http/https。reqwest 在发送时也会拒绝其他 scheme，
/// 这里提前拦下并给出明确的 mcpServerInvalid 错误，而不是笼统的连接失败。
fn validate_http_url(url: &str) -> Result<(), String> {
    let parsed = url::Url::parse(url)
        .map_err(|_| pix_error("mcpServerInvalid", "该服务器的 url 不是合法地址"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(pix_error(
            "mcpServerInvalid",
            "该服务器的 url 只支持 http/https",
        ));
    }
    Ok(())
}

async fn post_raw(
    client: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    session: Option<&str>,
    protocol_version: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: &str,
) -> Result<RawResponse, String> {
    let mut request = client
        .post(url)
        .header("Accept", "application/json, text/event-stream")
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body.to_owned());
    for (name, value) in headers {
        request = request.header(name, value);
    }
    if let Some(session) = session {
        request = request.header("Mcp-Session-Id", session);
    }
    if let Some(protocol_version) = protocol_version {
        request = request.header("MCP-Protocol-Version", protocol_version);
    }
    for &(name, value) in extra_headers {
        request = request.header(name, value);
    }
    let response = request
        .send()
        .await
        .map_err(|e| pix_error_detail("mcpCheckConnectFailed", "无法连接到服务器: {detail}", e))?;
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let session = response
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let body = response
        .text()
        .await
        .map_err(|e| pix_error_detail("mcpCheckBodyFailed", "读取服务器响应失败: {detail}", e))?;
    Ok(RawResponse {
        status,
        content_type,
        session,
        body,
    })
}

fn http_status_error(response: &RawResponse) -> String {
    pix_error_detail("mcpCheckHttp", "服务器返回 HTTP {detail}", response.status)
}

/// One stateless discovery call. Returns a connected stateless session.
async fn discover_http(
    client: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
) -> Result<HttpConnection, String> {
    let response = post_raw(
        client,
        url,
        headers,
        None,
        Some(STATELESS_PROTOCOL_VERSION),
        &[("Mcp-Method", "server/discover")],
        &discover_request(1),
    )
    .await?;
    if !(200..300).contains(&response.status) {
        return Err(http_status_error(&response));
    }
    let result = extract_rpc_body(&response.body, &response.content_type, 1)
        .ok_or_else(|| {
            pix_error(
                "mcpCheckNoInitialize",
                "服务器响应流中没有 server/discover 结果",
            )
        })?
        .map_err(|message| pix_error_detail("mcpCheckRpc", "{detail}", message))?;
    validate_discover_result(&result)
        .map_err(|message| pix_error_detail("mcpCheckRpc", "{detail}", message))?;
    Ok(HttpConnection {
        client: client.clone(),
        url: url.to_string(),
        headers: headers.to_vec(),
        session: None,
        protocol_version: Some(STATELESS_PROTOCOL_VERSION.to_string()),
        stateless: true,
    })
}

/// Request headers for one HTTP server: the configured `headers` plus, for
/// `auth: { provider }` servers, the provider's credential as a bearer token
/// (pi 1.8). An explicit `Authorization` header wins so the request never
/// carries two of them; the credential is only fetched when it is needed.
async fn connection_headers(def: &Value, info: &PiInfo) -> Result<Vec<(String, String)>, String> {
    let mut headers = def_string_record(def, "headers");
    let Some(provider) = auth_provider(def) else {
        return Ok(headers);
    };
    if headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("authorization"))
    {
        return Ok(headers);
    }
    let token = provider_bearer(info, &provider).await?;
    headers.push(("Authorization".into(), format!("Bearer {token}")));
    Ok(headers)
}

async fn connect_http(
    def: &Value,
    mode: ProtocolMode,
    info: &PiInfo,
) -> Result<HttpConnection, String> {
    let url = def_str(def, "url")
        .filter(|u| !u.trim().is_empty())
        .ok_or_else(|| {
            pix_error(
                "mcpServerInvalid",
                "该服务器缺少 command（stdio）或 url（HTTP）",
            )
        })?;
    validate_http_url(url)?;
    let client = check_http_client()?;
    let headers = connection_headers(def, info).await?;

    if mode == ProtocolMode::Stateless {
        return discover_http(&client, url, &headers).await;
    }

    // Auto: initialize first, exactly as Pi 1.8. Any JSON-RPC rejection (also
    // an HTTP 400 carrying one) means the server may only speak the stateless
    // revision, so ask server/discover next.
    let initialize = post_raw(
        &client,
        url,
        &headers,
        None,
        None,
        &[],
        &initialize_request(),
    )
    .await?;
    let rejected = if (200..300).contains(&initialize.status) {
        match extract_rpc_body(&initialize.body, &initialize.content_type, 1) {
            Some(Ok(result)) => match initialize_version(&result) {
                Ok(protocol_version) => {
                    return Ok(HttpConnection {
                        client,
                        url: url.to_string(),
                        headers,
                        session: initialize.session,
                        protocol_version: Some(protocol_version),
                        stateless: false,
                    });
                }
                // Malformed or stateless initialize results are rejected like a
                // JSON-RPC error: try `server/discover` on the same endpoint.
                Err(super::protocol::InitializeFailure::Rejected(_)) => true,
                Err(super::protocol::InitializeFailure::Unsupported(message)) => {
                    return Err(pix_error_detail("mcpCheckRpc", "{detail}", message));
                }
            },
            Some(Err(_)) => true,
            None => {
                return Err(pix_error(
                    "mcpCheckNotInitialize",
                    "服务器响应不是 initialize 结果",
                ))
            }
        }
    } else if initialize.status == 400 {
        matches!(
            extract_rpc_body(&initialize.body, &initialize.content_type, 1),
            Some(Err(_))
        )
    } else {
        return Err(http_status_error(&initialize));
    };
    if !rejected {
        return Err(pix_error(
            "mcpCheckNotInitialize",
            "服务器响应不是 initialize 结果",
        ));
    }
    discover_http(&client, url, &headers).await
}

/// Connection check over streamable HTTP. Auto and forced modes go through
/// the same handshake as tool discovery.
pub(super) async fn check_http(def: &Value, info: &PiInfo) -> Result<u128, String> {
    let mode = ProtocolMode::from_def(def)?;
    let started = std::time::Instant::now();
    let _connection = connect_http(def, mode, info).await?;
    Ok(started.elapsed().as_millis())
}

/// Streamable HTTP tools/list: handshake with the configured protocol mode,
/// then page through `tools/list`. Stateless requests carry `_meta` plus
/// `Mcp-Method`; legacy requests keep the negotiated session and version.
pub(super) async fn fetch_http_tools(def: &Value, info: &PiInfo) -> Result<Vec<Value>, String> {
    let mode = ProtocolMode::from_def(def)?;
    let connection = connect_http(def, mode, info)
        .await
        .map_err(|error| pix_error_detail("mcpToolsFailed", "获取工具定义失败: {detail}", error))?;

    if !connection.stateless {
        // Notifications usually answer 202 with an empty body; the result is ignored.
        let _ = connection.post(&initialized_notification(), &[]).await;
    }

    let mut tools: Vec<Value> = Vec::new();
    let mut cursor: Option<String> = None;
    for id in 2..(2 + TOOLS_MAX_PAGES as i64) {
        let request = tools_list_request(id, cursor.as_deref(), connection.stateless);
        let extra_headers: &[(&str, &str)] = if connection.stateless {
            &[("Mcp-Method", "tools/list")]
        } else {
            &[]
        };
        let response = connection.post(&request, extra_headers).await?;
        if !(200..300).contains(&response.status) {
            return Err(http_status_error(&response));
        }
        let result = extract_rpc_body(&response.body, &response.content_type, id)
            .ok_or_else(|| pix_error("mcpToolsNoResponse", "服务器响应中没有 tools/list 结果"))?
            .map_err(|message| pix_error_detail("mcpCheckRpc", "{detail}", message))?;
        tools.extend(parse_tool_defs(&result));
        cursor = result
            .get("nextCursor")
            .and_then(|v| v.as_str())
            .map(String::from);
        if cursor.is_none() {
            break;
        }
    }
    Ok(tools)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn http_def(url: &str) -> Value {
        serde_json::json!({ "url": url })
    }

    /// Unrelated provider auth never touches pi; defs without `auth` need no
    /// launcher, so the default info is enough for these handshakes.
    fn no_pi() -> PiInfo {
        PiInfo::default()
    }

    #[tokio::test]
    async fn connection_headers_add_provider_bearer_only_without_explicit_auth() {
        let def = serde_json::json!({
            "url": "https://example.com/mcp",
            "headers": { "Authorization": "Bearer configured" },
            "auth": { "provider": "demo" }
        });
        let headers = connection_headers(&def, &no_pi()).await.unwrap();
        assert_eq!(
            headers,
            vec![("Authorization".to_string(), "Bearer configured".to_string())]
        );
        let plain =
            serde_json::json!({ "url": "https://example.com/mcp", "headers": { "X-Token": "t" } });
        assert_eq!(
            connection_headers(&plain, &no_pi()).await.unwrap(),
            vec![("X-Token".to_string(), "t".to_string())]
        );
    }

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

    /// End-to-end: the provider credential resolved through `pi auth` reaches
    /// the server as an `Authorization: Bearer` header.
    #[tokio::test]
    async fn check_http_sends_the_provider_credential_as_bearer() {
        let Some(node) = node() else {
            return;
        };
        // A fake pi whose api-key command prints the token; anything else fails
        // so the fallback ordering is covered too.
        let dir = std::env::temp_dir().join(format!(
            "pix-mcp-auth-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-pi.mjs");
        std::fs::write(
            &script,
            "if (process.argv[2] === 'auth' && process.argv[3] === 'print-api-key') process.stdout.write('test-token'); else process.exit(1);",
        )
        .unwrap();
        let info = PiInfo {
            found: true,
            path: Some(script.to_string_lossy().into_owned()),
            version: None,
            source: None,
            hint: String::new(),
            launcher: Some(crate::pi_locate::Launcher::Node {
                node: node.clone(),
                script: script.to_string_lossy().into_owned(),
            }),
        };

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut buf = vec![0u8; 8192];
            let read = socket.read(&mut buf).await.unwrap_or(0);
            let _ = tx.send(String::from_utf8_lossy(&buf[..read]).to_string());
            let body = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"mock","version":"1"}}}"#;
            let response = format!(
                "HTTP/1.1 200 OK
Content-Type: application/json
Content-Length: {}
Connection: close

{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });

        let def = serde_json::json!({
            "url": format!("http://127.0.0.1:{}/mcp", addr.port()),
            "auth": { "provider": "demo" }
        });
        check_http(&def, &info).await.expect("check should pass");
        let request = rx.await.expect("mock server should record the request");
        let lower = request.to_ascii_lowercase();
        assert!(
            lower.contains("authorization: bearer test-token"),
            "unexpected request: {request}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn connection_headers_report_missing_provider_credentials() {
        let def = serde_json::json!({
            "url": "https://example.com/mcp",
            "auth": { "provider": "demo" }
        });
        let err = connection_headers(&def, &no_pi()).await.unwrap_err();
        assert!(err.contains("mcpAuthMissing"), "unexpected error: {err}");
    }

    #[test]
    fn http_url_validation_accepts_http_and_https_only() {
        assert!(validate_http_url("http://127.0.0.1:3000/mcp").is_ok());
        assert!(validate_http_url("https://example.com/mcp").is_ok());
        // Other schemes fail with the explicit code before any request is made.
        let file_err = validate_http_url("file:///etc/passwd").unwrap_err();
        assert!(
            file_err.contains("mcpServerInvalid"),
            "unexpected: {file_err}"
        );
        assert!(validate_http_url("ftp://example.com/mcp").is_err());
        assert!(validate_http_url("not a url").is_err());
    }

    /// Serve a fixed sequence of complete HTTP responses on 127.0.0.1.
    async fn serve_sequence(responses: Vec<String>) -> String {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for response in responses {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = [0u8; 8192];
                let _ = socket.read(&mut buf).await;
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        format!("http://127.0.0.1:{}", addr.port())
    }

    fn response(status: &str, content_type: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[tokio::test]
    async fn check_http_does_not_follow_redirects() {
        // The redirect target is a closed port: a client that followed the
        // redirect would report a connect failure instead of the 302 itself.
        let url = serve_sequence(vec![
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/mcp\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_string(),
        ])
        .await;
        let err = check_http(&http_def(&url), &no_pi()).await.unwrap_err();
        assert!(err.contains("mcpCheckHttp"), "unexpected error: {err}");
        assert!(err.contains("302"), "unexpected error: {err}");
    }

    #[tokio::test]
    async fn check_http_auto_accepts_legacy_initialize_response() {
        // The no-redirect policy must not affect servers that answer directly.
        let body = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"mock","version":"1"}}}"#;
        let url = serve_sequence(vec![response("200 OK", "application/json", body)]).await;
        let latency = check_http(&http_def(&url), &no_pi())
            .await
            .expect("check should pass");
        assert!(latency < 15_000);
    }

    #[tokio::test]
    async fn check_http_auto_falls_back_on_http_400_rejection() {
        let rejection = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"initialize unsupported"}}"#;
        let discover = r#"{"jsonrpc":"2.0","id":1,"result":{"supportedVersions":["2026-07-28"],"capabilities":{}}}"#;
        let url = serve_sequence(vec![
            response("400 Bad Request", "application/json", rejection),
            response("200 OK", "application/json", discover),
        ])
        .await;
        check_http(&http_def(&url), &no_pi())
            .await
            .expect("auto should fall back to server/discover");
    }

    #[tokio::test]
    async fn check_http_forced_stateless_uses_server_discover() {
        let discover = r#"{"jsonrpc":"2.0","id":1,"result":{"supportedVersions":["2026-07-28"],"capabilities":{}}}"#;
        let url = serve_sequence(vec![response("200 OK", "application/json", discover)]).await;
        let def = serde_json::json!({ "url": url, "protocol": "2026-07-28" });
        check_http(&def, &no_pi())
            .await
            .expect("forced stateless check should pass");
    }

    #[tokio::test]
    async fn fetch_http_tools_forced_stateless_lists_tools() {
        let discover = r#"{"jsonrpc":"2.0","id":1,"result":{"supportedVersions":["2026-07-28"],"capabilities":{"tools":{}}}}"#;
        let tools = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"remote","description":"Remote tool","inputSchema":{"type":"object"}}]}}"#;
        let url = serve_sequence(vec![
            response("200 OK", "application/json", discover),
            response("200 OK", "application/json", tools),
        ])
        .await;
        let def = serde_json::json!({ "url": url, "protocol": "2026-07-28" });
        let tools = fetch_http_tools(&def, &no_pi())
            .await
            .expect("tool discovery should pass");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "remote");
        assert_eq!(tools[0]["description"], "Remote tool");
    }
}
