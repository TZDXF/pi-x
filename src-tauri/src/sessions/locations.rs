//! Pi's default store groups sessions by cwd; an explicit sessionDir is flat.
use std::collections::{BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};

use dunce::canonicalize;
use serde_json::Value;

use super::read_session_header;

pub(crate) struct SessionLocations {
    pub default: PathBuf,
    custom: BTreeSet<PathBuf>,
    config: Option<SessionDirConfig>,
}

impl SessionLocations {
    pub(crate) fn default_only(default: PathBuf) -> Self {
        Self {
            default,
            custom: BTreeSet::new(),
            config: None,
        }
    }

    pub(crate) fn for_project(project: &Path) -> Self {
        let config = SessionDirConfig::load();
        let mut locations = Self::default_only(config.agent.join("sessions"));
        locations.custom.extend(config.resolve(Some(project)));
        locations.config = Some(config);
        locations
    }

    pub(crate) fn all() -> Self {
        let config = SessionDirConfig::load();
        let mut locations = Self::default_only(config.agent.join("sessions"));
        locations.custom.extend(config.resolve(None));
        for project in crate::commands::workspace_state::known_local_projects() {
            locations.custom.extend(config.resolve(Some(&project)));
        }
        locations.config = Some(config);
        locations
    }

    /// Keep RPC sessionFile absolute even if Pi's setting is relative to its cwd.
    pub(crate) fn custom_for_spawn(project: &Path) -> Option<PathBuf> {
        let project = canonicalize(project).ok()?;
        let path = SessionDirConfig::load().configured_path(Some(&project))?;
        Some(canonicalize(&path).unwrap_or(path))
    }

    pub(crate) fn custom(&self) -> impl Iterator<Item = &Path> {
        self.custom.iter().map(PathBuf::as_path)
    }

    pub(crate) fn files(&self) -> Vec<PathBuf> {
        // Keep the default grouping, without descending into arbitrary trees
        // when a custom target is a repository or another shared directory.
        let default = canonicalize(&self.default).ok();
        let mut files = BTreeSet::new();
        if let Some(root) = &default {
            collect(root, &mut files, true);
        }
        if let Some(config) = &self.config {
            let mut resolved = HashMap::<String, Option<PathBuf>>::new();
            for root in self
                .custom()
                .filter(|root| default.as_deref() != Some(*root))
            {
                let mut candidates = BTreeSet::new();
                collect(root, &mut candidates, false);
                files.extend(candidates.into_iter().filter(|path| {
                    let Some(cwd) = session_cwd(path) else {
                        return false;
                    };
                    resolved
                        .entry(cwd.clone())
                        .or_insert_with(|| config.resolve(Some(Path::new(&cwd))))
                        .as_deref()
                        == Some(root)
                }));
            }
        }
        files.into_iter().collect()
    }
}

fn collect(root: &Path, files: &mut BTreeSet<PathBuf>, descend: bool) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") {
            files.insert(path);
        } else if descend && kind.is_dir() {
            collect(&path, files, false);
        }
    }
}

#[derive(Clone)]
struct SessionDirConfig {
    agent: PathBuf,
    home: PathBuf,
    env: Option<String>,
    global: Option<String>,
}

impl SessionDirConfig {
    fn load() -> Self {
        let agent = crate::trust::agent_dir();
        let global = read_setting(&agent.join("settings.json"));
        Self {
            agent,
            home: dirs::home_dir().expect("Cannot locate user home directory"),
            env: std::env::var("PI_CODING_AGENT_SESSION_DIR")
                .ok()
                .filter(|value| !value.is_empty()),
            global,
        }
    }

    fn configured_path(&self, project: Option<&Path>) -> Option<PathBuf> {
        let project_setting = project.and_then(|cwd| read_setting(&cwd.join(".pi/settings.json")));
        let value = self
            .env
            .as_ref()
            .or(project_setting.as_ref())
            .or(self.global.as_ref())?;
        if value.is_empty() {
            return None;
        }
        let path = if value.starts_with("file://") {
            url::Url::parse(value).ok()?.to_file_path().ok()?
        } else {
            #[cfg(windows)]
            let drive_path = windows_shell_path(value);
            #[cfg(windows)]
            let value = drive_path.as_deref().unwrap_or(value);
            crate::data_dir::expand_home(value, &self.home)
        };
        let absolute = if path.is_absolute() {
            path
        } else {
            let cwd = project?;
            canonicalize(cwd)
                .unwrap_or_else(|_| cwd.to_path_buf())
                .join(path)
        };
        // Node normalizes '..' lexically before opening the file, so it does
        // not follow a symlink component that is immediately removed by '..'.
        let mut normalized = PathBuf::new();
        for component in absolute.components() {
            match component {
                Component::ParentDir => {
                    normalized.pop();
                }
                Component::CurDir => {}
                _ => normalized.push(component),
            }
        }
        Some(normalized)
    }

    fn resolve(&self, project: Option<&Path>) -> Option<PathBuf> {
        canonicalize(self.configured_path(project)?)
            .ok()
            .filter(|path| path.is_dir())
    }

    fn permits(&self, path: &Path) -> bool {
        if canonicalize(self.agent.join("sessions")).is_ok_and(|root| path.starts_with(root)) {
            return true;
        }
        // An external JSONL is a session only when its owning cwd resolves to
        // that exact storage directory. Never authorize sibling directories.
        session_cwd(path)
            .and_then(|cwd| self.resolve(Some(Path::new(&cwd))))
            .is_some_and(|root| path.parent() == Some(root.as_path()))
    }
}

#[cfg(windows)]
fn windows_shell_path(value: &str) -> Option<String> {
    if value.contains('\\') {
        return None;
    }
    let path = value
        .strip_prefix("/mnt/")
        .or_else(|| value.strip_prefix("/cygdrive/"))
        .or_else(|| value.strip_prefix('/'))?;
    let (drive, suffix) = path.split_once('/').unwrap_or((path, ""));
    (drive.len() == 1 && drive.as_bytes()[0].is_ascii_alphabetic()).then(|| {
        format!(
            "{}:\\{}",
            drive.to_ascii_uppercase(),
            suffix.replace('/', "\\")
        )
    })
}

fn session_cwd(path: &Path) -> Option<String> {
    let header = read_session_header(path)?;
    let cwd = header["cwd"].as_str()?;
    Path::new(cwd).is_absolute().then(|| cwd.to_owned())
}

fn read_setting(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    let contents = std::fs::read_to_string(path).ok()?;
    let config: Value = serde_json::from_str(contents.trim_start_matches('\u{feff}')).ok()?;
    config["sessionDir"].as_str().map(str::to_owned)
}

pub(crate) fn validate(file: &str) -> Result<PathBuf, String> {
    let path = canonicalize(file).map_err(|e| e.to_string())?;
    if path.extension().is_some_and(|ext| ext == "jsonl")
        && path.is_file()
        && SessionDirConfig::load().permits(&path)
    {
        return Ok(path);
    }
    Err(crate::errors::pix_error(
        "sessionPathInvalid",
        "无效的会话路径",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_sessions_are_flat_and_require_the_configured_parent() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let agent = home.join("agent");
        let project = home.join("project");
        let custom = project.join("custom");
        std::fs::create_dir_all(custom.join("nested")).unwrap();
        std::fs::create_dir_all(project.join(".pi")).unwrap();
        std::fs::write(
            project.join(".pi/settings.json"),
            r#"{"sessionDir":"custom"}"#,
        )
        .unwrap();
        let header = serde_json::json!({"type": "session", "cwd": project});
        let direct = custom.join("direct.jsonl");
        let nested = custom.join("nested/nested.jsonl");
        for file in [&direct, &nested] {
            std::fs::write(file, format!("{header}\n")).unwrap();
        }
        let mut config = SessionDirConfig {
            agent: agent.clone(),
            home: home.into(),
            env: None,
            global: Some("~/shared".into()),
        };
        let direct = canonicalize(direct).unwrap();
        assert!(config.permits(&direct));
        assert!(!config.permits(&canonicalize(nested).unwrap()));
        let mut locations = SessionLocations::default_only(agent.join("sessions"));
        locations.custom.extend(config.resolve(Some(&project)));
        locations.config = Some(config.clone());
        let unrelated = home.join("unrelated");
        std::fs::create_dir(&unrelated).unwrap();
        std::fs::write(
            custom.join("unrelated.jsonl"),
            format!(
                "{}\n",
                serde_json::json!({"type": "session", "cwd": unrelated})
            ),
        )
        .unwrap();
        assert_eq!(locations.files(), [direct.clone()]);
        super::super::adopt(&direct).unwrap();
        let project = canonicalize(project).unwrap();
        let history =
            super::super::list_project_history(&locations, project.to_str().unwrap()).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(Path::new(&history[0].file), direct);

        std::fs::write(
            project.join(".pi/settings.json"),
            r#"{"sessionDir":"new/../next"}"#,
        )
        .unwrap();
        assert_eq!(
            config.configured_path(Some(&project)),
            Some(project.join("next"))
        );
        assert_eq!(config.resolve(Some(&project)), None);
        std::fs::write(project.join(".pi/settings.json"), r#"{"sessionDir":""}"#).unwrap();
        assert_eq!(config.configured_path(Some(&project)), None);

        let override_dir = home.join("shared");
        std::fs::create_dir(&override_dir).unwrap();
        config.env = Some("~/shared".into());
        assert_eq!(
            config.resolve(Some(&project)),
            canonicalize(override_dir).ok()
        );
        assert!(!config.permits(&direct));
    }
}
