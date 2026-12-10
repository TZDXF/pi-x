//! Locate a usable `pi` executable and resolve HOW to launch it.
//!
//! On Windows, npm global installs create `.cmd` shims. Spawning those via
//! `cmd /C` is unreliable for piped subprocesses (npm's `goto #_undefined_#`
//! shim trick can exit silently), so we parse the shim and launch
//! `<node> <cli.js>` directly instead.
//!
//! A PiX installed from a `.app`/installer is started by the desktop, not by a
//! shell, so it inherits a minimal `PATH` (`/usr/bin:/bin:/usr/sbin:/sbin` on
//! macOS) while `tauri dev` inherits the developer's shell `PATH`. Searching
//! only the inherited `PATH` therefore finds an npm-installed `pi` in dev but
//! not in the installed build — see `path_dirs`.

use serde::Serialize;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::errors::pix_error;

/// Upper bound for asking the login shell for its `PATH`. A broken profile must
/// not stall pi detection or app start.
const LOGIN_SHELL_TIMEOUT: Duration = Duration::from_millis(2000);

/// How to start the pi process.
#[derive(Serialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Launcher {
    /// Run `<node> <script> [args...]`
    Node { node: String, script: String },
    /// Run `<path> [args...]` directly (native binary / sh script with shebang)
    Binary { path: String },
}

#[derive(Serialize, Clone, Default)]
pub struct PiInfo {
    pub found: bool,
    /// What the user selected / what was found on PATH (display + config)
    pub path: Option<String>,
    pub version: Option<String>,
    /// where it came from: "config" | "path"
    pub source: Option<String>,
    pub hint: String,
    pub launcher: Option<Launcher>,
}

/// Build a tokio command from the resolved launcher. The fallback is shared by
/// all callers so an unresolved launcher never silently changes spawn semantics.
pub fn command_for(info: &PiInfo) -> Result<tokio::process::Command, String> {
    let mut command = match &info.launcher {
        Some(Launcher::Node { node, script }) => {
            let mut command = tokio::process::Command::new(node);
            command.arg(script);
            command
        }
        Some(Launcher::Binary { path }) => tokio::process::Command::new(path),
        None => {
            let path = info.path.as_deref().filter(|path| !path.is_empty()).ok_or_else(|| {
                pix_error("piLaunchUnknown", "无法确定 pi 启动方式")
            })?;
            if cfg!(windows) && is_windows_script(path) {
                let mut command = tokio::process::Command::new("cmd");
                command.arg("/C").arg(path);
                command
            } else {
                tokio::process::Command::new(path)
            }
        }
    };
    // Same search path pi was found on: an npm `pi` starts through its
    // `#!/usr/bin/env node` shebang, so `node` must resolve even when the app
    // itself was launched with a minimal PATH.
    command.env("PATH", child_path_env());
    #[cfg(windows)]
    command.creation_flags(crate::process::CREATE_NO_WINDOW);
    Ok(command)
}

fn candidate_names() -> &'static [&'static str] {
    if cfg!(windows) {
        &["pi.exe", "pi.cmd", "pi.bat", "pi"]
    } else {
        &["pi"]
    }
}

fn push_dir(dirs: &mut Vec<PathBuf>, dir: PathBuf) {
    if dir.is_absolute() && !dirs.contains(&dir) {
        dirs.push(dir);
    }
}

fn push_path_var(dirs: &mut Vec<PathBuf>, value: Option<OsString>) {
    if let Some(value) = value {
        for dir in std::env::split_paths(&value) {
            push_dir(dirs, dir);
        }
    }
}

/// The user's login shell, used to recover the `PATH` a desktop launch loses.
fn login_shell() -> Option<String> {
    let from_env = std::env::var("SHELL")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| value.starts_with('/') && Path::new(value).is_file());
    if from_env.is_some() {
        return from_env;
    }
    let fallback = if cfg!(target_os = "macos") {
        "/bin/zsh"
    } else {
        "/bin/sh"
    };
    Path::new(fallback).is_file().then(|| fallback.to_string())
}

/// Marker printed in front of the `PATH`, so banners a profile prints before or
/// after our `printf` cannot be mistaken for it.
const PATH_MARKER: &str = "__pix_login_path__";

/// `PATH` of the user's shell, which is what a desktop launch loses.
///
/// An interactive login shell is tried first: on macOS the entries people add
/// (nvm, `npm config set prefix`, asdf, …) usually live in `.zshrc`, which a
/// login-only shell never reads. Plain login is the fallback when an
/// interactive shell is unusable (no tty, refuses to start, hangs).
fn read_login_shell_path(shell: &str) -> Option<String> {
    run_shell_probe(shell, &["-l", "-i"]).or_else(|| run_shell_probe(shell, &["-l"]))
}

/// Print the shell's `PATH` behind `PATH_MARKER`, with a hard time budget: a
/// broken or slow profile must not keep the caller waiting.
fn run_shell_probe(shell: &str, flags: &[&str]) -> Option<String> {
    let script = format!("printf '{PATH_MARKER}%s\\n' \"$PATH\"");
    let mut child = std::process::Command::new(shell)
        .args(flags)
        .args(["-c", script.as_str()])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Drain stdout while the shell runs: a profile that prints more than the
    // pipe buffer would otherwise block until the timeout below.
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut raw = String::new();
        let _ = stdout.read_to_string(&mut raw);
        raw
    });
    let deadline = Instant::now() + LOGIN_SHELL_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => {}
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    normalize_shell_path(&reader.join().ok()?)
}

/// Only the marked line is the `PATH`; other output is ignored. A probe that
/// ends without one (non-POSIX shell, unusable profile) yields `None` so the
/// caller keeps the fallback behaviour.
fn normalize_shell_path(raw: &str) -> Option<String> {
    let path = raw
        .lines()
        .rev()
        .find_map(|line| line.trim().strip_prefix(PATH_MARKER))?
        .trim();
    path.split(':').any(|entry| entry.starts_with('/')).then(|| path.to_string())
}

/// Cached: only the shell probe is expensive, and it cannot change while the
/// app runs in a way that would add a new `pi`.
fn login_shell_path() -> Option<String> {
    static CACHE: OnceLock<Option<String>> = OnceLock::new();
    if cfg!(windows) {
        return None; // Windows apps launched from Explorer inherit the user PATH
    }
    CACHE
        .get_or_init(|| login_shell().and_then(|shell| read_login_shell_path(&shell)))
        .clone()
}

/// Warm the login-shell probe off the caller's thread: the first resolution can
/// be requested from an async spawn path, and the probe may take up to
/// `LOGIN_SHELL_TIMEOUT`.
pub fn prime_login_shell_path() {
    let _ = login_shell_path();
}

fn version_rank(name: Option<&std::ffi::OsStr>) -> Vec<u64> {
    name.map(|name| {
        name.to_string_lossy()
            .split(|c: char| !c.is_ascii_digit())
            .filter_map(|part| part.parse().ok())
            .collect()
    })
    .unwrap_or_default()
}

/// Newest version first by numeric components, so `v26.x` beats `v9.x`.
fn newest_first(mut versions: Vec<PathBuf>) -> Vec<PathBuf> {
    versions.sort_by(|a, b| version_rank(b.file_name()).cmp(&version_rank(a.file_name())));
    versions
}

/// Versioned Node bin dirs of nvm/fnm, newest first: npm's global bin sits next
/// to the `node` binary of whichever version the user selected.
fn versioned_node_bins(home: &Path) -> Vec<PathBuf> {
    let roots = [
        home.join(".nvm").join("versions").join("node"),
        home.join(".local").join("share").join("fnm").join("node-versions"),
        home.join("Library").join("Application Support").join("fnm").join("node-versions"),
    ];
    let mut bins = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for version in newest_first(entries.flatten().map(|entry| entry.path()).collect()) {
            bins.push(version.join("bin")); // nvm
            bins.push(version.join("installation").join("bin")); // fnm
        }
    }
    bins
}

/// Install locations a shell `PATH` usually covers but the inherited one may not.
fn fallback_dirs() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        if let Some(appdata) = dirs::data_dir() {
            push_dir(&mut v, appdata.join("npm")); // npm global bin on Windows
        }
    } else {
        // `dirs::executable_dir()` is None on macOS, so the classic npm
        // prefixes were never searched there.
        for dir in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
            push_dir(&mut v, PathBuf::from(dir));
        }
    }
    if let Some(bin) = dirs::executable_dir() {
        push_dir(&mut v, bin.to_path_buf());
    }
    if let Some(home) = dirs::home_dir() {
        for sub in [
            ".local/bin",
            "bin",
            ".npm-global/bin",
            ".local/share/pnpm",
            ".bun/bin",
            ".volta/bin",
            ".asdf/shims",
        ] {
            push_dir(&mut v, home.join(sub));
        }
        for dir in versioned_node_bins(&home) {
            push_dir(&mut v, dir);
        }
    }
    v
}

/// Directories searched for `pi`/`node`, in priority order: the inherited
/// `PATH`, then the login shell's `PATH`, then common install locations.
///
/// Re-scanned per call so a Pi installed or upgraded while the app runs is
/// found without a restart; only the shell probe behind it is cached.
fn path_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    push_path_var(&mut dirs, std::env::var_os("PATH"));
    push_path_var(&mut dirs, login_shell_path().map(OsString::from));
    for dir in fallback_dirs() {
        push_dir(&mut dirs, dir);
    }
    dirs
}

/// `PATH` for spawned children, matching the order used for discovery so that
/// a resolved `pi` finds `node` and the tools it runs behave like in a shell.
pub fn child_path_env() -> OsString {
    std::env::join_paths(path_dirs())
        .unwrap_or_else(|_| std::env::var_os("PATH").unwrap_or_default())
}

pub(crate) fn is_windows_script(path: &str) -> bool {
    let lower = path.to_lowercase();
    lower.ends_with(".cmd") || lower.ends_with(".bat")
}

/// Parse an npm `.cmd` shim and resolve (node, cli.js) paths.
///
/// npm shims look like:
/// ```text
/// ... & "%_prog%"  "%dp0%\node_modules\@scope\pkg\dist\bundle\cli.js" %*
/// ```
/// `%_prog%` is `%dp0%\node.exe` when a node.exe sits next to the shim,
/// otherwise plain `node` (resolved from PATH at spawn time).
fn resolve_windows_shim(shim: &Path) -> Option<Launcher> {
    let content = std::fs::read_to_string(shim).ok()?;
    let dp0 = shim.parent()?;

    // find the LAST quoted token that points at the packaged JS entry
    let mut script_rel: Option<String> = None;
    for segment in content.split('"').skip(1).step_by(2) {
        let seg = segment.trim();
        if seg.contains("node_modules") && seg.to_lowercase().ends_with(".js") {
            script_rel = Some(seg.to_string());
        }
    }
    let script_rel = script_rel?;

    // strip %dp0% / %~dp0 prefix and leading separators
    let mut rel = script_rel
        .replace("%dp0%", "")
        .replace("%~dp0", "")
        .replace('/', "\\");
    while rel.starts_with('\\') {
        rel.remove(0);
    }
    if rel.is_empty() {
        return None;
    }
    let script = dp0.join(&rel);
    if !script.exists() {
        return None;
    }

    // prefer the node.exe sitting next to the shim; fall back to PATH lookup
    let node = dp0
        .join("node.exe")
        .exists()
        .then(|| dp0.join("node.exe").to_string_lossy().to_string())
        .unwrap_or_else(|| "node".to_string());

    Some(Launcher::Node {
        node,
        script: script.to_string_lossy().to_string(),
    })
}

fn build_launcher(path: &str) -> Option<Launcher> {
    let p = Path::new(path);
    if cfg!(windows) && is_windows_script(path) {
        resolve_windows_shim(p)
    } else {
        Some(Launcher::Binary {
            path: path.to_string(),
        })
    }
}

pub async fn detect(custom_path: Option<String>) -> PiInfo {
    let info = detect_uncached(custom_path).await;
    log_detection_once(&info);
    info
}

async fn detect_uncached(custom_path: Option<String>) -> PiInfo {
    // 1) user-configured path wins
    if let Some(p) = custom_path.filter(|s| !s.trim().is_empty()) {
        let p = p.trim().to_string();
        if Path::new(&p).exists() {
            let launcher = build_launcher(&p);
            let version = probe_version(&p, launcher.as_ref()).await;
            return PiInfo {
                found: true,
                path: Some(p),
                version,
                source: Some("config".into()),
                hint: String::new(),
                launcher,
            };
        }
    }

    // 2) scan the inherited PATH, the login shell's PATH and common install dirs
    for dir in path_dirs() {
        for name in candidate_names() {
            let candidate = dir.join(name);
            if candidate.is_file() {
                let path = candidate.to_string_lossy().to_string();
                let launcher = build_launcher(&path);
                let version = probe_version(&path, launcher.as_ref()).await;
                return PiInfo {
                    found: true,
                    path: Some(path),
                    version,
                    source: Some("path".into()),
                    hint: String::new(),
                    launcher,
                };
            }
        }
    }

    PiInfo {
        found: false,
        path: None,
        version: None,
        source: None,
        hint: "Install pi with: npm install -g --ignore-scripts @earendil-works/pi-coding-agent"
            .into(),
        launcher: None,
    }
}

/// Diagnostic line for the first resolution of the process: an installed build
/// missing `pi` because of a desktop-launch `PATH` looks exactly like a broken
/// SDK install from the outside (TZD-239).
fn log_detection_once(info: &PiInfo) {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    if LOGGED.swap(true, Ordering::Relaxed) {
        return;
    }
    let searched = path_dirs().len();
    let message = match info.path.as_deref() {
        Some(path) => format!(
            "detected path={path} source={} version={} searched={searched}",
            info.source.as_deref().unwrap_or("-"),
            info.version.as_deref().unwrap_or("-")
        ),
        None => format!(
            "not found after {searched} dirs; PATH={}",
            std::env::var("PATH").unwrap_or_default()
        ),
    };
    crate::logs::write("pi", &message);
}

fn log_sdk_once(message: &str) {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    if !LOGGED.swap(true, Ordering::Relaxed) {
        crate::logs::write("pi", message);
    }
}

/// Run `pi --version` to confirm the resolved launcher actually works.
async fn probe_version(path: &str, launcher: Option<&Launcher>) -> Option<String> {
    let mut cmd = command_for(&PiInfo {
        path: Some(path.to_string()),
        launcher: launcher.cloned(),
        ..PiInfo::default()
    })
    .ok()?;
    cmd.arg("--version");
    cmd.stdin(Stdio::null());
    let output = cmd.output().await.ok()?;

    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text.lines().next().unwrap_or("").to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_for_uses_node_launcher_and_consistent_missing_path_error() {
        let command = command_for(&PiInfo {
            launcher: Some(Launcher::Node { node: "node".into(), script: "cli.js".into() }),
            ..PiInfo::default()
        })
        .unwrap();
        assert_eq!(command.as_std().get_program(), "node");
        assert_eq!(command.as_std().get_args().collect::<Vec<_>>(), ["cli.js"]);

        let error = command_for(&PiInfo::default()).unwrap_err();
        assert!(error.starts_with(crate::errors::CODED_ERROR_PREFIX));
        assert!(error.contains("piLaunchUnknown"));
    }

    /// Spawned children get the same search path discovery used: a desktop
    /// launch's minimal PATH must not leak into `pi`/`node` startup (TZD-239).
    #[test]
    fn command_for_exports_the_merged_search_path() {
        let command = command_for(&PiInfo {
            path: Some("pi".into()),
            launcher: Some(Launcher::Node { node: "node".into(), script: "cli.js".into() }),
            ..PiInfo::default()
        })
        .unwrap();
        let path = command
            .as_std()
            .get_envs()
            .find(|(key, _)| *key == "PATH")
            .and_then(|(_, value)| value)
            .expect("PATH should be set for the child");
        assert_eq!(path, child_path_env());
    }

    // Parses an npm `.cmd` shim with Windows separators; unreachable on other
    // platforms (build_launcher only resolves shims under cfg(windows)).
    #[cfg(windows)]
    #[test]
    fn resolves_npm_cmd_shim() {
        let dir = std::env::temp_dir().join("pix-shim-test");
        std::fs::create_dir_all(&dir).unwrap();
        let shim = dir.join("pi.cmd");
        std::fs::write(
            &shim,
            "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@earendil-works\\pi-coding-agent\\dist\\bundle\\cli.js\" %*\r\n",
        )
        .unwrap();
        // script file must exist for the resolver to accept it
        let script = dir
            .join("node_modules")
            .join("@earendil-works")
            .join("pi-coding-agent")
            .join("dist")
            .join("bundle");
        std::fs::create_dir_all(&script).unwrap();
        let script = script.join("cli.js");
        std::fs::write(&script, "").unwrap();
        // fake node.exe next to the shim so the resolver picks it
        std::fs::write(dir.join("node.exe"), b"").unwrap();

        let launcher = resolve_windows_shim(&shim).expect("should resolve");
        match launcher {
            Launcher::Node { node, script: s } => {
                assert_eq!(s, script.to_string_lossy().to_string());
                assert!(node.ends_with("node.exe"));
            }
            _ => panic!("expected Node launcher"),
        }
    }

    /// A desktop launch inherits a minimal PATH; discovery must still merge the
    /// login shell's entries after it, keeping the inherited order first and
    /// dropping duplicates.
    #[test]
    fn path_merge_keeps_inherited_order_and_dedupes() {
        let inherited = std::env::join_paths(["/minimal/bin", "/shared/bin"]).unwrap();
        let shell = std::env::join_paths(["/shared/bin", "/nvm/node/bin"]).unwrap();
        let mut dirs = Vec::new();
        push_path_var(&mut dirs, Some(inherited));
        push_path_var(&mut dirs, Some(shell));
        push_dir(&mut dirs, PathBuf::from("/nvm/node/bin"));
        push_dir(&mut dirs, PathBuf::from("relative/bin"));
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/minimal/bin"),
                PathBuf::from("/shared/bin"),
                PathBuf::from("/nvm/node/bin"),
            ]
        );
    }

    /// The search path must start with the inherited PATH: a user-selected or
    /// sandbox-injected `pi` keeps winning over anything found later.
    #[test]
    fn search_dirs_start_with_the_inherited_path() {
        let mut unique: Vec<PathBuf> = Vec::new();
        for dir in std::env::var_os("PATH")
            .map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
            .unwrap_or_default()
        {
            push_dir(&mut unique, dir);
        }
        let searched = path_dirs();
        assert!(searched.len() >= unique.len());
        assert_eq!(&searched[..unique.len()], unique.as_slice());
    }

    #[cfg(unix)]
    #[test]
    fn login_shell_probe_reads_path_from_profile_output() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("pix-shell-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shell = dir.join("fake-shell");
        // Stands in for a profile that extends PATH (nvm/Homebrew/asdf/...).
        std::fs::write(
            &shell,
            format!("#!/bin/sh\nprintf '{PATH_MARKER}%s\\n' '/opt/npm/bin:/usr/bin'\n"),
        )
        .unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            read_login_shell_path(&shell.to_string_lossy()).as_deref(),
            Some("/opt/npm/bin:/usr/bin")
        );

        // A shell that fails or prints nothing usable yields no extra dirs.
        let broken = dir.join("broken-shell");
        std::fs::write(&broken, "#!/bin/sh\nexit 3\n").unwrap();
        std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(read_login_shell_path(&broken.to_string_lossy()), None);
        assert_eq!(read_login_shell_path(&dir.join("missing-shell").to_string_lossy()), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `-l -i` is the first attempt (rc files hold nvm/npm prefixes); a shell
    /// that refuses an interactive start still yields its login `PATH`.
    #[cfg(unix)]
    #[test]
    fn interactive_probe_falls_back_to_the_login_shell() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("pix-shell-fallback-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shell = dir.join("login-only-shell");
        std::fs::write(
            &shell,
            format!(
                "#!/bin/sh\n[ \"$2\" = \"-i\" ] && exit 1\nprintf '{PATH_MARKER}%s\\n' '/login/bin:/usr/bin'\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            read_login_shell_path(&shell.to_string_lossy()).as_deref(),
            Some("/login/bin:/usr/bin")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_the_marked_shell_output_line_is_the_path() {
        assert_eq!(
            normalize_shell_path(&format!("restored session\n{PATH_MARKER}/opt/npm/bin:/usr/bin\n"))
                .as_deref(),
            Some("/opt/npm/bin:/usr/bin")
        );
        // Output printed after the marker must not shadow it.
        assert_eq!(
            normalize_shell_path(&format!("{PATH_MARKER}/a/bin:/b/bin\ntrailing noise\n")).as_deref(),
            Some("/a/bin:/b/bin")
        );
        assert_eq!(normalize_shell_path("\n\n"), None);
        assert_eq!(normalize_shell_path("command not found"), None);
        assert_eq!(normalize_shell_path(&format!("{PATH_MARKER}command not found\n")), None);
    }

    #[test]
    fn node_versions_sort_numerically_not_lexicographically() {
        let versions: Vec<PathBuf> = ["v9.11.2", "v8.17.0", "v26.13.1"]
            .iter()
            .map(PathBuf::from)
            .collect();
        assert_eq!(
            newest_first(versions),
            ["v26.13.1", "v9.11.2", "v8.17.0"]
                .iter()
                .map(PathBuf::from)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn nvm_bins_prefer_the_newest_installed_version() {
        let home = std::env::temp_dir().join(format!("pix-nvm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        for version in ["v9.11.2", "v26.13.1"] {
            std::fs::create_dir_all(
                home.join(".nvm")
                    .join("versions")
                    .join("node")
                    .join(version)
                    .join("bin"),
            )
            .unwrap();
        }
        let bins = versioned_node_bins(&home);
        // Two entries per version (nvm `bin`, fnm `installation/bin`).
        assert_eq!(bins[0], home.join(".nvm/versions/node/v26.13.1/bin"));
        assert_eq!(bins[2], home.join(".nvm/versions/node/v9.11.2/bin"));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn npm_layout_with_dist_core_resolves_and_bare_pi_is_reported() {
        use std::os::unix::fs::symlink;

        let root = std::env::temp_dir().join(format!("pix-sdk-layout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bin = root.join("bin");
        let package = root.join("lib/node_modules/@earendil-works/pi-coding-agent");
        std::fs::create_dir_all(package.join("dist/bundle")).unwrap();
        std::fs::create_dir_all(package.join("dist/core")).unwrap();
        std::fs::write(package.join("dist/config.js"), "").unwrap();
        std::fs::write(package.join("dist/core/settings-manager.js"), "").unwrap();
        std::fs::write(package.join("dist/bundle/cli.js"), "").unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        // npm global layout: bin/pi is a symlink to the package entry point
        std::fs::write(bin.join("node"), "").unwrap();
        symlink(package.join("dist/bundle/cli.js"), bin.join("pi")).unwrap();

        let (node, dist) = sdk_from_candidates(&[bin.join("pi")]).expect("npm layout has dist/core");
        // The symlink is resolved before `dist/core` is looked up, so the
        // expectation must be canonical too (`/tmp` vs `/private/tmp`).
        assert_eq!(dist, dunce::canonicalize(package.join("dist")).unwrap());
        assert_eq!(node, bin.join("node").to_string_lossy());

        // An installed SDK without dist/core must not silently degrade.
        std::fs::remove_file(package.join("dist/core/settings-manager.js")).unwrap();
        let error = sdk_from_candidates(&[bin.join("pi")]).unwrap_err();
        assert!(error.contains("piSdkUnavailable"), "{error}");

        // Nothing installed at all is a locate failure, not an SDK failure.
        let error = sdk_from_candidates(&[bin.join("missing")]).unwrap_err();
        assert!(error.contains("piNotFound"), "{error}");
        std::fs::remove_dir_all(&root).unwrap();
    }
}

/// Resolve the installed SDK next to the selected CLI; never install a second Pi.
pub fn sdk_launcher(custom: Option<&str>) -> Result<(String, PathBuf), String> {
    let candidates: Vec<PathBuf> = match custom.map(str::trim).filter(|s| !s.is_empty()) {
        Some(path) if Path::new(path).is_file() => vec![PathBuf::from(path)],
        _ => path_dirs()
            .iter()
            .flat_map(|dir| candidate_names().iter().map(move |name| dir.join(name)))
            .collect(),
    };
    let result = sdk_from_candidates(&candidates);
    match &result {
        Ok((node, dist)) => log_sdk_once(&format!(
            "sdk ready node={node} dist={}",
            dist.display()
        )),
        Err(error) => log_sdk_once(&format!(
            "sdk unavailable code={} searched={}",
            crate::errors::error_code(error),
            candidates.len()
        )),
    }
    result
}

fn sdk_from_candidates(candidates: &[PathBuf]) -> Result<(String, PathBuf), String> {
    let Some(pi) = candidates.iter().find(|path| path.is_file()) else {
        return Err(pix_error(
            "piNotFound",
            "未找到 pi，请先安装 npm 版 Pi 或在设置中配置 pi 路径",
        ));
    };
    let launcher = build_launcher(&pi.to_string_lossy());
    let (node, script) = match launcher {
        Some(Launcher::Node { node, script }) => {
            let node = if Path::new(&node).is_absolute() { node } else { resolve_node(pi) };
            (node, PathBuf::from(script))
        }
        _ => {
            let real = dunce::canonicalize(pi).map_err(|e| e.to_string())?;
            if real.extension().and_then(|v| v.to_str()) != Some("js") {
                return Err(pix_error(
                    "piSdkMissing",
                    "所选 Pi 未提供 Node.js SDK，请选择 npm 版 Pi。",
                ));
            }
            (resolve_node(pi), real)
        }
    };
    for parent in script.ancestors().skip(1).take(4) {
        if parent.join("core/settings-manager.js").is_file() && parent.join("config.js").is_file()
        {
            return Ok((node, parent.to_path_buf()));
        }
    }
    // Never use a different Pi installation than the selected launcher.
    Err(pix_error("piSdkUnavailable", "当前 Pi 安装未提供可用 SDK。请使用带 dist/core 的 npm 版 Pi；PiX 不会另建数据或绕过信任检查。"))
}

/// `node` next to the selected `pi` (nvm/volta keep both in one bin dir), else
/// the first `node` on the same search path `pi` was found on. Never a bare
/// name when a real binary is available: a desktop-launched app has no `node`
/// on its inherited PATH.
fn resolve_node(pi: &Path) -> String {
    let mut dirs: Vec<PathBuf> = pi.parent().into_iter().map(Path::to_path_buf).collect();
    dirs.extend(path_dirs().iter().cloned());
    for dir in dirs {
        for name in ["node", "node.exe"] {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return candidate.to_string_lossy().to_string();
            }
        }
    }
    "node".into()
}
