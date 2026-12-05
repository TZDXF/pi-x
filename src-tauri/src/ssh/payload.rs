//! SSH 载荷构造：POSIX 单引号转义与 base64 载荷通道（契约 §3.4–§3.5）。
//!
//! 所有远端脚本经 `/bin/sh -c 'eval "$(echo <B64> | base64 -d)"'` 投递：
//! 外层强制 POSIX shell 规避 fish/csh 等非 POSIX 登录 shell 的二次解析；
//! B64 字符集仅 `[A-Za-z0-9+/=]`，不含单引号，内层安全。
//! 采用 `eval`（而非管道喂 sh 的 stdin）是刻意设计：脚本若经 stdin 投递，
//! 脚本内所有命令（pi 的 RPC stdin、信任请求 JSON、交互 shell）继承到的
//! stdin 将是 base64 管道而非 ssh 会话 stdin——实测（WSL 实机，2026-10-06）
//! 会把 ssh stdin 数据静默丢失；`eval` 让脚本在外层 shell 内展开执行，
//! 脚本内命令的 stdin 即 ssh 会话 stdin，且命令替换输出不会被二次展开。

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;

/// 远程 spawn payload 的约定退出码：cd 失败（目录不存在）。
pub const EXIT_CODE_CHDIR_FAILED: i32 = 90;
/// 远程 spawn payload 的约定退出码：远程未安装 pi。
pub const EXIT_CODE_PI_MISSING: i32 = 92;
/// 远程 spawn payload 的约定退出码：SDK dist 未找到（远程信任流程）。
pub const EXIT_CODE_SDK_DIST_MISSING: i32 = 93;
/// 远程信任上传 payload 的约定退出码：写临时文件失败（契约 P2 §4.1）。
pub const EXIT_CODE_UPLOAD_WRITE_FAILED: i32 = 95;
/// 远程信任上传 payload 的约定退出码：目录创建/改名失败（契约 P2 §4.1）。
pub const EXIT_CODE_UPLOAD_STAGE_FAILED: i32 = 96;

/// probe 脚本（契约 §2.3）：单次 exec 收集 uname / node / pi 版本，
/// 以 `PIX_PROBE_DONE` 标记完成。
pub const PROBE_SCRIPT: &str = r#"
echo "UNAME_S=$(uname -s 2>/dev/null)"
echo "UNAME_M=$(uname -m 2>/dev/null)"
if command -v node >/dev/null 2>&1; then echo "NODE_V=$(node -v 2>/dev/null)"; fi
PI_BIN=$(command -v pi 2>/dev/null)
if [ -z "$PI_BIN" ] && [ -x "$HOME/.pix/pi/bin/pi" ]; then
  PI_BIN="$HOME/.pix/pi/bin/pi"
fi
echo "PI_BIN=$PI_BIN"
if [ -n "$PI_BIN" ]; then echo "PI_V=$("$PI_BIN" --version 2>/dev/null | head -n 1)"; fi
echo "PIX_PROBE_DONE"
"#;

/// 单次 Node 扫描：所有文件只读最多 8192 字节头部，cwd 过滤、排序、取 50 条后
/// 才流式读取标题和当前分支预览；详细扫描每文件最多 16 MiB，超限则不返回预览。
/// Node 缺失或扫描失败输出 PIX_SESSIONS_ERROR 且不输出 DONE，不能伪装成空列表；
/// 退出码恒 0（对齐契约 P2 §2.1：remote_exec 对非零退出码只回传 stderr，
/// 业务错误必须走 stdout 标签行才能携带具体原因）。
pub const SESSIONS_SCRIPT: &str = r#"
command -v node >/dev/null 2>&1 || {
  echo "PIX_SESSIONS_ERROR=远端未安装 Node.js，无法扫描会话"
  exit 0
}
node -e '<NODE_SCRIPT>' -- '<PROJECT>'
"#;

pub(crate) const SESSIONS_NODE_SCRIPT: &str = r#"
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const readline = require('node:readline');
const { fileURLToPath } = require('node:url');
const project = process.argv[1] || '';
const emit = (key, value) => console.log(key + '=' + value);

function expandPath(value) {
  if (value.startsWith('file://')) {
    try { return fileURLToPath(value); } catch { return null; }
  }
  if (value === '~') return os.homedir();
  if (value.startsWith('~/') || value.startsWith('~\\')) {
    return path.join(os.homedir(), value.slice(2));
  }
  return value;
}

function resolveDir(value, cwd) {
  const expanded = expandPath(value);
  if (expanded === null) return null;
  if (path.isAbsolute(expanded)) return path.resolve(expanded);
  return cwd ? path.resolve(cwd, expanded) : null;
}

function realDirectory(value) {
  try {
    const resolved = fs.realpathSync(value);
    return fs.statSync(resolved).isDirectory() ? resolved : null;
  } catch { return null; }
}

function readSessionDir(file) {
  try {
    const config = JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
    return typeof config?.sessionDir === 'string' ? config.sessionDir : null;
  } catch { return null; }
}

function agentDirectory(cwd) {
  const env = process.env.PI_CODING_AGENT_DIR;
  const value = env && env.length > 0 ? env : path.join(os.homedir(), '.pi', 'agent');
  const expanded = expandPath(value);
  if (expanded === null) return path.join(os.homedir(), '.pi', 'agent');
  return path.isAbsolute(expanded) ? path.resolve(expanded) : path.resolve(cwd || process.cwd(), expanded);
}

// Pi precedence: PI_CODING_AGENT_SESSION_DIR, project .pi/settings.json, then global settings.
function customSessionDir(cwd, agentDir) {
  const env = process.env.PI_CODING_AGENT_SESSION_DIR;
  let value = env && env.length > 0 ? env : null;
  if (value === null && cwd) value = readSessionDir(path.join(cwd, '.pi', 'settings.json'));
  if (value === null) value = readSessionDir(path.join(agentDir, 'settings.json'));
  if (value === null || value === '') return null;
  return resolveDir(value, cwd);
}

async function scan() {
  let physical;
  try {
    physical = fs.realpathSync(project);
    if (!fs.statSync(physical).isDirectory()) throw new Error('not a directory');
  } catch {
    console.log('PIX_SESSIONS_DONE');
    return;
  }
  emit('PIX_SESSION_CWD', physical);
  const agentDir = agentDirectory(physical);
  const defaultRoot = realDirectory(path.join(agentDir, 'sessions'));
  const customRoot = realDirectory(customSessionDir(physical, agentDir));
  const files = new Set();
  // Default store keeps Pi's per-project grouping and existing recursive scan.
  function walk(dir) {
    let entries;
    try { entries = fs.readdirSync(dir, { withFileTypes: true }); }
    catch { return; }
    for (const entry of entries) {
      const file = path.join(dir, entry.name);
      if (entry.isDirectory()) { walk(file); continue; }
      if (entry.isFile() && entry.name.endsWith('.jsonl')) files.add(file);
    }
  }
  // An explicit sessionDir is flat: only files directly inside it.
  function walkFlat(dir) {
    let entries;
    try { entries = fs.readdirSync(dir, { withFileTypes: true }); }
    catch { return; }
    for (const entry of entries) {
      if (entry.isFile() && entry.name.endsWith('.jsonl')) files.add(path.join(dir, entry.name));
    }
  }
  if (defaultRoot) walk(defaultRoot);
  if (customRoot && customRoot !== defaultRoot) walkFlat(customRoot);
  const records = [];
  const buffer = Buffer.alloc(8192);
  for (const file of files) {
    let fd;
    try {
      fd = fs.openSync(file, 'r');
      const size = fs.readSync(fd, buffer, 0, buffer.length, 0);
      const header = JSON.parse(buffer.toString('utf8', 0, size).split('\n', 1)[0]);
      if (header?.type !== 'session' ||
          (header.cwd !== project && header.cwd !== physical)) continue;
      const mtime = Math.max(0, Math.floor(fs.fstatSync(fd).mtimeMs / 1000));
      records.push({ file, mtime, header });
    } catch { /* 损坏、删除或不可读的单个文件不影响其余会话。 */ }
    finally { if (fd !== undefined) fs.closeSync(fd); }
  }
  records.sort((a, b) => b.mtime - a.mtime ||
    Buffer.compare(Buffer.from(a.file), Buffer.from(b.file)));
  for (const record of records.slice(0, 50)) {
    let title = '';
    let preview = '';
    let leaf = null;
    let scanned = 0;
    let truncated = false;
    const parents = new Map();
    const users = [];
    const input = fs.createReadStream(record.file);
    const lines = readline.createInterface({ input, crlfDelay: Infinity });
    try {
      for await (const line of lines) {
        scanned += Buffer.byteLength(line) + 1;
        if (scanned > 16 * 1024 * 1024) { truncated = true; break; }
        try {
          const value = JSON.parse(line);
          if (value?.type === 'session_info') title = JSON.stringify(value);
          if (typeof value?.id === 'string') {
            parents.set(value.id, typeof value.parentId === 'string' ? value.parentId : null);
            leaf = value.id;
            if (value?.type === 'message' && value.message?.role === 'user') {
              users.push({ id: value.id, content: value.message.content });
            }
          }
        } catch { /* 忽略损坏的 JSONL 行。 */ }
      }
    } catch { /* 文件消失或读取失败时仍保留头部元数据。 */ }
    finally { lines.close(); input.destroy(); }
    if (!truncated && leaf) {
      const branch = new Set();
      for (let id = leaf; id && !branch.has(id); id = parents.get(id)) branch.add(id);
      const message = users.reverse().find((entry) => branch.has(entry.id));
      const content = message?.content;
      const text = typeof content === 'string' ? content : Array.isArray(content)
        ? content.filter((block) => block?.type === 'text' && typeof block.text === 'string')
            .map((block) => block.text).join('\n')
        : '';
      preview = Array.from(text.trim()).slice(0, 120).join('');
    }
    emit('PIX_SESSION_FILE', record.file);
    emit('PIX_SESSION_MTIME', record.mtime);
    emit('PIX_SESSION_HEADER', JSON.stringify(record.header));
    emit('PIX_SESSION_TITLE', title);
    emit('PIX_SESSION_PREVIEW', JSON.stringify(preview));
  }
  console.log('PIX_SESSIONS_DONE');
}
scan().catch(() => {
  console.log('PIX_SESSIONS_ERROR=远端会话扫描失败');
});
"#;

/// 远程 spawn 前的 custom sessionDir 解析（只读 settings，不落盘）。
/// 输出空的绝对路径表示未配置 custom sessionDir；此时不追加 `--session-dir`，
/// 保持 Pi 默认的按项目分组目录。相对设置按 Pi 的实际 launch cwd 解析；
/// `PI_CODING_AGENT_SESSION_DIR` 展开 `~`/`file://`，项目设置优先于全局。
pub(crate) const SESSION_DIR_RESOLVER_SCRIPT: &str = r#"
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const { fileURLToPath } = require('node:url');
const cwd = process.cwd();
function expandPath(value) {
  if (value.startsWith('file://')) {
    try { return fileURLToPath(value); } catch { return null; }
  }
  if (value === '~') return os.homedir();
  if (value.startsWith('~/') || value.startsWith('~\\')) return path.join(os.homedir(), value.slice(2));
  return value;
}
function resolveDir(value) {
  const expanded = expandPath(value);
  if (expanded === null) return null;
  return path.isAbsolute(expanded) ? path.resolve(expanded) : path.resolve(cwd, expanded);
}
function readSessionDir(file) {
  try {
    const config = JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
    return typeof config?.sessionDir === 'string' ? config.sessionDir : null;
  } catch { return null; }
}
const envAgent = process.env.PI_CODING_AGENT_DIR;
const agentDir = (envAgent && envAgent.length > 0 ? resolveDir(envAgent) : null) ||
  path.join(os.homedir(), '.pi', 'agent');
let value = process.env.PI_CODING_AGENT_SESSION_DIR;
if (!(value && value.length > 0)) value = null;
if (value === null) value = readSessionDir(path.join(cwd, '.pi', 'settings.json'));
if (value === null) value = readSessionDir(path.join(agentDir, 'settings.json'));
if (value !== null && value !== '') {
  const dir = resolveDir(value);
  if (dir !== null) {
    try {
      const physical = fs.realpathSync(dir);
      if (fs.statSync(physical).isDirectory()) console.log(physical);
    } catch { console.log(dir); /* 目录尚未创建：传绝对路径，由 Pi 创建。 */ }
  }
}
"#;

/// 远程信任上传脚本（契约 P2 §4.1）：pi_data.mjs 内容走 ssh stdin、同目录临时
/// 文件 + `mv` 原子落盘（不走 base64——stdin 是二进制安全管道）。临时名带远端
/// shell 的 `$$`：多个客户端进程并发首传时各写各的临时文件，`mv` 为原子 rename，
/// 避免固定临时名下的交错写入把损坏的 mjs 留在目标位。
pub const TRUST_UPLOAD_SCRIPT: &str = r#"
mkdir -p "$HOME/.pix" || exit 96
TMP="$HOME/.pix/pi_data.mjs.$$"
cat > "$TMP" || exit 95
mv "$TMP" "$HOME/.pix/pi_data.mjs" || exit 96
echo "PIX_TRUST_UPLOAD_DONE"
"#;

/// 远程信任执行脚本（契约 P2 §4.1）：合并 SDK dist 发现（对齐本地
/// `pi_locate.rs` 的 4 级祖先查找）与调用，请求 JSON 走 ssh stdin，
/// 响应 JSON 走 stdout；`--eval "$(cat …)"` + `argv[1]=dist` 与本地
/// `pi_data.rs` 的调用形态一致。
pub const TRUST_RUN_SCRIPT: &str = r#"
PI_BIN=$(command -v pi 2>/dev/null)
if [ -z "$PI_BIN" ]; then
  PI_BIN="$HOME/.pix/pi/bin/pi"
  [ -x "$PI_BIN" ] || exit 92
fi
if [ "$PI_BIN" = "$HOME/.pix/pi/bin/pi" ]; then
  [ -f "$HOME/.pix/pi/bundle/index.js" ] || exit 93
  node --input-type=module --eval "$(cat "$HOME/.pix/pi_data.mjs")" "$HOME/.pix/pi/bundle" bundle
  exit $?
fi
REAL=$(readlink -f "$PI_BIN"); DIR=$(dirname "$REAL")
for i in 1 2 3 4 5; do
  DIR=$(dirname "$DIR")
  if [ -f "$DIR/core/settings-manager.js" ] && [ -f "$DIR/config.js" ]; then
    node --input-type=module --eval "$(cat "$HOME/.pix/pi_data.mjs")" "$DIR"
    exit $?
  fi
done
exit 93
"#;

/// POSIX 单引号安全包裹：内部 `'` 转义为 `'\''`；空串产出 `''`。
pub fn posix_quote(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('\'');
    for c in value.chars() {
        if c == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(c);
        }
    }
    quoted.push('\'');
    quoted
}

/// 标准字母表 base64 编码（契约 §3.4，与 TS 侧 btoa/Buffer 同字母表）。
pub fn encode_payload(script: &str) -> String {
    BASE64_STANDARD.encode(script.as_bytes())
}

/// 远端命令包装（唯一入口）：argv 单元素传递，内部含引号是刻意设计。
/// 脚本经 `eval` 在外层 shell 内执行（见模块注释：保证脚本内命令的
/// stdin 是 ssh 会话 stdin，而非 base64 管道）。
pub fn wrap_payload(script: &str) -> String {
    format!(
        "/bin/sh -c 'eval \"$(echo {} | base64 -d)\"'",
        encode_payload(script)
    )
}

/// 远程会话扫描脚本：Node 内联脚本与项目路径均按契约 §3.4 单引号包裹注入
/// [`SESSIONS_SCRIPT`]（路径仅作 `node -e` 的 argv，不进入 JavaScript 源码）。
pub fn build_sessions_script(project_path: &str) -> String {
    SESSIONS_SCRIPT
        .replace("'<NODE_SCRIPT>'", &posix_quote(SESSIONS_NODE_SCRIPT))
        .replace("'<PROJECT>'", &posix_quote(project_path))
}

/// Full-text search is global for the remote endpoint; the frontend maps each
/// result's cwd back to a remote project URI. Query travels only as an argv.
/// The project path supplies Pi's launch cwd for resolving custom sessionDirs.
pub fn build_session_search_script(project_path: &str, query: &str) -> String {
    format!(
        "command -v node >/dev/null 2>&1 || {{ echo 'PIX_SESSION_SEARCH_ERROR=远端未安装 Node.js，无法搜索会话'; exit 0; }}\nnode -e {} -- {} {}",
        posix_quote(include_str!("../../resources/session_search.cjs")),
        posix_quote(project_path),
        posix_quote(query)
    )
}

/// Session data travels over stdin, never through shell interpolation.
pub(crate) fn build_session_snapshot_script() -> String {
    format!(
        "node -e {}",
        posix_quote(include_str!("../../resources/session_snapshot.cjs"))
    )
}

/// 远程 spawn payload（契约 §3.5 精确文本）：
/// `$$` 在 `exec` 前取 shell pid，`exec` 后即 pi 的 pid，写 stderr；
/// `--session` 与 extra args 逐项单引号包裹（P1 远程 extra args 恒为空）。
/// custom sessionDir 先用只读 Node resolver 从实际 launch cwd 解析为绝对路径，
/// 仅在存在时作为独立 `--session-dir` 参数追加，避免 RPC 返回相对 sessionFile。
pub fn build_spawn_payload(
    project_path: &str,
    session_file: Option<&str>,
    extra_args: &[String],
) -> String {
    // PATH pi 优先；缺失时回退到 PiX 部署版（~/.pix/pi/bin/pi）。
    // 两者都无 → exit 92（sshRemotePiMissing）。
    let mut script = format!(
        "cd {} || exit {EXIT_CODE_CHDIR_FAILED}\n\
         echo \"PIX_PI_PID=$$\" >&2\n\
         PI_BIN=$(command -v pi 2>/dev/null)\n\
         if [ -z \"$PI_BIN\" ]; then\n\
         \tPI_BIN=\"$HOME/.pix/pi/bin/pi\"\n\
         \t[ -x \"$PI_BIN\" ] || exit {EXIT_CODE_PI_MISSING}\n\
         fi\n\
         PIX_SESSION_DIR=\n\
         if command -v node >/dev/null 2>&1; then\n\
         \tPIX_SESSION_DIR=$(node -e {} 2>/dev/null)\n\
         fi\n\
         exec \"$PI_BIN\" --mode rpc ${{PIX_SESSION_DIR:+--session-dir \"$PIX_SESSION_DIR\"}}",
        posix_quote(project_path),
        posix_quote(SESSION_DIR_RESOLVER_SCRIPT)
    );
    if let Some(session) = session_file {
        script.push_str(" --session ");
        script.push_str(&posix_quote(session));
    }
    for arg in extra_args {
        script.push(' ');
        script.push_str(&posix_quote(arg));
    }
    script.push('\n');
    script
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_script_carries_offset_and_limit_only_when_given() {
        // 其它 op 的 argv 必须与改动前逐字一致；CSV 分支只多出 offset/limit。
        let argv = |script: &str| -> String {
            let marker = "' -- '";
            script
                .rsplit(marker)
                .next()
                .unwrap()
                .trim_end_matches('\'')
                .to_string()
        };
        let plain = build_files_script("/home/dev/work", "a.csv", "preview", None);
        assert_eq!(
            argv(&plain),
            serde_json::json!({"project": "/home/dev/work", "path": "a.csv", "op": "preview"})
                .to_string()
        );
        let csv = build_files_script(
            "/home/dev/work",
            "a.csv",
            "csv",
            Some(serde_json::json!({ "offset": 500, "limit": 500 })),
        );
        let payload: serde_json::Value = serde_json::from_str(&argv(&csv)).unwrap();
        assert_eq!(payload["op"], "csv");
        assert_eq!(payload["offset"], 500);
        assert_eq!(payload["limit"], 500);
        assert_eq!(payload["project"], "/home/dev/work");
        // 路径仍是单引号包裹的 argv，不进入 JavaScript 源码。
        assert!(
            csv.contains("-- '"),
            "arguments stay an argv, not source text"
        );
    }

    #[test]
    fn posix_quote_wraps_and_escapes_single_quotes() {
        assert_eq!(posix_quote("abc"), "'abc'");
        assert_eq!(posix_quote(""), "''");
        assert_eq!(posix_quote("it's"), "'it'\\''s'");
        // 双引号与 $ 无需转义：单引号内不展开。
        assert_eq!(posix_quote("a\"$b c"), "'a\"$b c'");
        // 含换行的会话路径也原样保留（经 base64 通道投递，不直接进入远端 shell）。
        assert_eq!(posix_quote("a\nb"), "'a\nb'");
    }

    #[test]
    fn wrap_payload_carries_script_verbatim_through_base64() {
        let script = "cd '/home/d v'\necho hi \"$?\"\n";
        let wrapped = wrap_payload(script);
        assert!(wrapped.starts_with("/bin/sh -c 'eval \"$(echo "));
        assert!(wrapped.ends_with(" | base64 -d)\"'"));
        // 载荷段不含单引号，外层单引号包裹保持完整。
        let b64 = wrapped
            .strip_prefix("/bin/sh -c 'eval \"$(echo ")
            .and_then(|rest| rest.strip_suffix(" | base64 -d)\"'"))
            .unwrap();
        assert!(!b64.contains('\''));
        let decoded = String::from_utf8(BASE64_STANDARD.decode(b64).unwrap()).unwrap();
        assert_eq!(decoded, script);
    }

    #[test]
    fn spawn_payload_matches_contract_text() {
        let payload = build_spawn_payload(
            "/home/dev/proj",
            Some("/home/dev/.pi/sessions/s.jsonl"),
            &[],
        );
        assert!(payload.starts_with("cd '/home/dev/proj' || exit 90\n"));
        // $$ 必须在 exec 前写入 stderr，pid 协议保持不变。
        assert!(payload.contains("echo \"PIX_PI_PID=$$\" >&2\n"));
        assert!(payload.contains("PI_BIN=$(command -v pi 2>/dev/null)\n"));
        assert!(payload.contains("\t[ -x \"$PI_BIN\" ] || exit 92\n"));
        // custom sessionDir 只在解析出绝对路径时作为独立参数传入。
        assert!(payload.contains(&format!(
            "PIX_SESSION_DIR=$(node -e {} 2>/dev/null)\n",
            posix_quote(SESSION_DIR_RESOLVER_SCRIPT)
        )));
        assert!(payload.contains(
            "exec \"$PI_BIN\" --mode rpc ${PIX_SESSION_DIR:+--session-dir \"$PIX_SESSION_DIR\"}"
        ));
        assert!(payload.ends_with(" --session '/home/dev/.pi/sessions/s.jsonl'\n"));
        // 无 --session 时不追加该参数。
        let bare = build_spawn_payload("/a", None, &[]);
        assert!(bare.starts_with("cd '/a' || exit 90\n"));
        assert!(bare.ends_with(
            "exec \"$PI_BIN\" --mode rpc ${PIX_SESSION_DIR:+--session-dir \"$PIX_SESSION_DIR\"}\n"
        ));
    }

    #[test]
    fn spawn_payload_quotes_paths_with_single_quotes_and_extra_args() {
        let payload = build_spawn_payload(
            "/home/d'v",
            Some("/a/b'.jsonl"),
            &["--model".to_string(), "gpt'5".to_string()],
        );
        assert!(payload.starts_with("cd '/home/d'\\''v' || exit 90\n"));
        assert!(payload.contains("--session '/a/b'\\''.jsonl'"));
        // 契约 §3.5：extra args 每项独立单引号包裹（含开关本身）。
        assert!(payload.ends_with(" '--model' 'gpt'\\''5'\n"));
    }

    #[test]
    fn probe_script_contains_contract_markers() {
        for marker in [
            "UNAME_S=",
            "UNAME_M=",
            "NODE_V=",
            "PI_BIN=",
            "PI_V=",
            "PIX_PROBE_DONE",
        ] {
            assert!(PROBE_SCRIPT.contains(marker), "probe 脚本缺 {marker:?}");
        }
        // 可整体经 base64 通道无损往返。
        let decoded = String::from_utf8(
            BASE64_STANDARD
                .decode(encode_payload(PROBE_SCRIPT))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(decoded, PROBE_SCRIPT);
    }

    #[test]
    fn sessions_script_injects_project_path_and_contract_markers() {
        let script = build_sessions_script("/home/d'v/proj");
        assert!(script.ends_with(" -- '/home/d'\\''v/proj'\n"));
        assert!(script.contains("command -v node"));
        assert!(script.contains("PIX_SESSIONS_ERROR="));
        assert!(SESSIONS_NODE_SCRIPT.contains("Buffer.alloc(8192)"));
        assert!(SESSIONS_NODE_SCRIPT.contains("records.slice(0, 50)"));
        assert!(SESSIONS_NODE_SCRIPT.contains("scanned > 16 * 1024 * 1024"));
        assert!(SESSIONS_NODE_SCRIPT.contains("parents.get(id)"));
        assert!(SESSIONS_NODE_SCRIPT.contains("JSON.stringify(preview)"));
        // Pi 1.8 custom sessionDir：env/project/global 优先级与扁平扫描。
        assert!(SESSIONS_NODE_SCRIPT.contains("PI_CODING_AGENT_SESSION_DIR"));
        assert!(SESSIONS_NODE_SCRIPT.contains("PI_CODING_AGENT_DIR"));
        assert!(SESSIONS_NODE_SCRIPT.contains("walkFlat(customRoot)"));
        assert!(!script.contains("grep"));
        // 脚本中不得再残留占位符。
        assert!(!script.contains("<PROJECT>"));
        // 可整体经 base64 通道无损往返。
        let decoded =
            String::from_utf8(BASE64_STANDARD.decode(encode_payload(&script)).unwrap()).unwrap();
        assert_eq!(decoded, script);
    }

    #[test]
    fn session_search_script_passes_project_and_query_as_argv() {
        let script = build_session_search_script("/home/d'v", "it's");
        assert!(script.ends_with(" -- '/home/d'\\''v' 'it'\\''s'"));
        // 项目路径与查询都不进入 JavaScript 源码。
        assert!(script.contains("PIX_SESSION_SEARCH_DONE"));
        assert!(script.contains("PI_CODING_AGENT_SESSION_DIR"));
    }

    #[test]
    fn trust_scripts_carry_contract_markers_and_exit_codes() {
        for marker in [
            "mkdir -p \"$HOME/.pix\"",
            "pi_data.mjs.$$",
            "PIX_TRUST_UPLOAD_DONE",
        ] {
            assert!(
                TRUST_UPLOAD_SCRIPT.contains(marker),
                "上传脚本缺 {marker:?}"
            );
        }
        // 临时名必须带 $$：固定名在多进程并发首传时会产生 mv 竞态（实机复现）。
        assert!(!TRUST_UPLOAD_SCRIPT.contains(".pixtmp"));
        for marker in [
            "command -v pi",
            "core/settings-manager.js",
            "config.js",
            "--input-type=module",
        ] {
            assert!(TRUST_RUN_SCRIPT.contains(marker), "信任脚本缺 {marker:?}");
        }
        // 契约 P2 §4.1：dist 发现失败 exit 93、上传写失败 95、目录/改名失败 96。
        assert!(TRUST_RUN_SCRIPT.trim_end().ends_with("exit 93"));
        assert!(TRUST_UPLOAD_SCRIPT.contains("|| exit 95"));
        assert!(TRUST_UPLOAD_SCRIPT.matches("|| exit 96").count() == 2);
        // 两个脚本均可整体经 base64 通道无损往返。
        for script in [TRUST_UPLOAD_SCRIPT, TRUST_RUN_SCRIPT] {
            let decoded =
                String::from_utf8(BASE64_STANDARD.decode(encode_payload(script)).unwrap()).unwrap();
            assert_eq!(decoded, *script);
        }
    }

    // spawn resolver 必须从实际 launch cwd 解析相对 sessionDir，并输出绝对路径。
    #[cfg(unix)]
    #[test]
    fn session_dir_resolver_returns_absolute_path_from_launch_cwd() {
        use std::fs;
        use std::process::Command;

        let home =
            std::env::temp_dir().join(format!("pix-spawn-session-dir-{}", uuid::Uuid::new_v4()));
        let project = home.join("project");
        fs::create_dir_all(project.join(".pi")).unwrap();
        fs::create_dir(project.join("custom")).unwrap();
        fs::write(
            project.join(".pi/settings.json"),
            r#"{"sessionDir":"custom"}"#,
        )
        .unwrap();
        let physical = fs::canonicalize(&project).unwrap();
        let output = Command::new("node")
            .arg("-e")
            .arg(SESSION_DIR_RESOLVER_SCRIPT)
            .current_dir(&physical)
            .env("HOME", &home)
            .env_remove("PI_CODING_AGENT_DIR")
            .env_remove("PI_CODING_AGENT_SESSION_DIR")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let resolved = String::from_utf8(output.stdout).unwrap();
        let custom = physical.join("custom");
        assert_eq!(resolved.trim(), custom.to_str().unwrap());
        // 首次启动时 custom 目录尚不存在，也必须传绝对路径让 Pi 创建。
        fs::remove_dir(&custom).unwrap();
        let output = Command::new("node")
            .arg("-e")
            .arg(SESSION_DIR_RESOLVER_SCRIPT)
            .current_dir(&physical)
            .env("HOME", &home)
            .env_remove("PI_CODING_AGENT_DIR")
            .env_remove("PI_CODING_AGENT_SESSION_DIR")
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap().trim(),
            custom.to_str().unwrap()
        );
        fs::remove_dir_all(&home).unwrap();
    }
}

/// File arguments are JSON encoded and shell quoted, never interpolated into JavaScript.
pub fn build_files_script(
    project: &str,
    path: &str,
    op: &str,
    extra: Option<serde_json::Value>,
) -> String {
    let mut payload = serde_json::json!({ "project": project, "path": path, "op": op });
    // Only the CSV reader passes extra fields (offset/limit); every other op
    // keeps the original payload shape byte for byte.
    if let (Some(extras), Some(object)) = (
        extra.and_then(|value| value.as_object().cloned()),
        payload.as_object_mut(),
    ) {
        object.extend(extras);
    }
    format!(
        "node --input-type=module --eval {} -- {}",
        posix_quote(include_str!("../../resources/remote_files.mjs")),
        posix_quote(&payload.to_string())
    )
}
