//! Provider credentials for MCP servers configured with `auth: { provider }`
//! (pi 1.8+).
//!
//! pi resolves such a server's `Authorization` header from the named
//! provider's current credential (`getApiKeyForProvider`): the API key for an
//! API-key provider, the access token for an OAuth provider. `pi auth
//! print-api-key` deliberately skips OAuth providers, so the bearer-token
//! command is the fallback. Credentials stay in this process's memory: they are
//! never logged, persisted or returned to the frontend.

use crate::errors::{pix_error, pix_error_with};
use crate::pi_locate::{command_for, PiInfo};
use serde_json::{json, Value};
use std::process::Stdio;
use std::time::Duration;

/// pi's one-shot `auth` commands resolve credentials without a session.
const AUTH_TIMEOUT: Duration = Duration::from_secs(30);

/// `def.auth.provider`: the pi provider whose credential authenticates this
/// MCP server. Only HTTP definitions carry it (pi ignores `auth` for stdio).
pub(super) fn auth_provider(def: &Value) -> Option<String> {
    def.get("auth")
        .and_then(|auth| auth.get("provider"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|provider| !provider.is_empty())
        .map(str::to_owned)
}

/// Resolve the provider's credential as a bearer token, trying the API-key
/// command first and the OAuth bearer-token command second.
pub(super) async fn provider_bearer(info: &PiInfo, provider: &str) -> Result<String, String> {
    let mut detail = String::new();
    for command in ["print-api-key", "print-bearer-token"] {
        match run_auth_command(info, command, provider).await {
            Ok(token) => return Ok(token),
            Err(error) => detail = error,
        }
    }
    Err(pix_error_with(
        "mcpAuthMissing",
        "无法解析 provider「{provider}」的凭据，请先运行 /login {provider}：{detail}",
        json!({ "provider": provider, "detail": detail }),
    ))
}

async fn run_auth_command(info: &PiInfo, command: &str, provider: &str) -> Result<String, String> {
    let mut cmd = command_for(info)?;
    cmd.args(["auth", command, "--provider", provider])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = tokio::time::timeout(AUTH_TIMEOUT, cmd.output())
        .await
        .map_err(|_| pix_error("mcpAuthTimeout", "解析 MCP 服务器凭据超时（30 秒）"))?
        .map_err(|e| {
            pix_error_with(
                "mcpAuthFailed",
                "执行 pi auth 失败：{detail}",
                json!({ "detail": e.to_string() }),
            )
        })?;
    if output.status.success() {
        let token = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !token.is_empty() {
            return Ok(token);
        }
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr.trim();
    Err(if detail.is_empty() {
        format!("pi auth {command} 退出码: {}", output.status)
    } else {
        detail.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_auth_provider_only_from_non_empty_strings() {
        assert_eq!(
            auth_provider(&json!({ "url": "https://x", "auth": { "provider": " mycompany " } }))
                .as_deref(),
            Some("mycompany")
        );
        assert_eq!(
            auth_provider(&json!({ "url": "https://x", "auth": {} })),
            None
        );
        assert_eq!(
            auth_provider(&json!({ "url": "https://x", "auth": { "provider": "  " } })),
            None
        );
        assert_eq!(
            auth_provider(&json!({ "url": "https://x", "auth": "demo" })),
            None
        );
        assert_eq!(auth_provider(&json!({ "command": "npx" })), None);
    }
}
