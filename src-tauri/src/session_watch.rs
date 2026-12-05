//! Watches Pi session stores for external session changes and notifies the frontend.

use crate::sessions::SessionLocations;
use notify::{Event, RecommendedWatcher, RecursiveMode, Result as NotifyResult, Watcher};
use serde_json::json;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::Duration;
use tauri::AppHandle;

pub const SESSIONS_CHANGED_EVENT: &str = "pi://sessions-changed";

/// Coalesce bursts of fs events, then report the distinct session files.
const QUIET_WINDOW: Duration = Duration::from_millis(600);

struct SessionWatcher {
    watcher: RecommendedWatcher,
    roots: HashMap<PathBuf, RecursiveMode>,
}

static WATCHER: OnceLock<Mutex<SessionWatcher>> = OnceLock::new();

pub fn start(app: AppHandle) {
    let (tx, rx) = mpsc::channel::<NotifyResult<Event>>();
    let watcher = match notify::recommended_watcher(move |res| {
        let _ = tx.send(res);
    }) {
        Ok(watcher) => watcher,
        Err(e) => {
            eprintln!("session watcher unavailable: {e}");
            return;
        }
    };
    if WATCHER
        .set(Mutex::new(SessionWatcher {
            watcher,
            roots: HashMap::new(),
        }))
        .is_err()
    {
        return;
    }
    watch_locations(&SessionLocations::all());
    std::thread::Builder::new()
        .name("session-watch".into())
        .spawn(move || coalesce_loop(app, rx))
        .ok();
}

pub(crate) fn watch_locations(locations: &SessionLocations) {
    let Some(mut state) = WATCHER.get().and_then(|watcher| watcher.lock().ok()) else {
        return;
    };
    let roots = std::iter::once((locations.default.as_path(), RecursiveMode::Recursive)).chain(
        locations
            .custom()
            .map(|root| (root, RecursiveMode::NonRecursive)),
    );
    for (root, mode) in roots {
        let Ok(root) = dunce::canonicalize(root) else {
            // Pi creates the session directory lazily. A later list retries registration.
            continue;
        };
        if state.roots.contains_key(&root) {
            continue;
        }
        match state.watcher.watch(&root, mode) {
            Ok(()) => {
                state.roots.insert(root, mode);
            }
            Err(e) => eprintln!("session watcher unavailable: {e}"),
        }
    }
}

fn is_watched(path: &Path) -> bool {
    WATCHER
        .get()
        .and_then(|watcher| watcher.lock().ok())
        .is_some_and(|state| {
            state.roots.iter().any(|(root, mode)| match mode {
                RecursiveMode::Recursive => path.starts_with(root),
                RecursiveMode::NonRecursive => path.parent() == Some(root.as_path()),
            })
        })
}

fn coalesce_loop(app: AppHandle, rx: mpsc::Receiver<NotifyResult<Event>>) {
    let mut pending: HashSet<PathBuf> = HashSet::new();
    loop {
        match rx.recv() {
            Ok(ev) => collect(&mut pending, is_watched, ev),
            Err(_) => return, // channel closed: watcher gone
        }
        // Keep draining until the stream is quiet for QUIET_WINDOW.
        loop {
            match rx.recv_timeout(QUIET_WINDOW) {
                Ok(ev) => collect(&mut pending, is_watched, ev),
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
        if pending.is_empty() {
            continue;
        }
        let files: Vec<String> = pending
            .drain()
            .map(|p| p.to_string_lossy().to_string())
            .collect();
        crate::remote::emit(&app, SESSIONS_CHANGED_EVENT, json!({ "files": files }));
    }
}

fn collect(
    pending: &mut HashSet<PathBuf>,
    is_watched: impl Fn(&Path) -> bool,
    ev: NotifyResult<Event>,
) {
    let Ok(ev) = ev else { return };
    for path in ev.paths {
        if !is_watched(&path) {
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            pending.insert(path);
        } else if let Some(stem) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".pix.json"))
        {
            // Archive/restore writes only the sidecar. Refresh the owning
            // session without pretending its JSONL content has changed.
            pending.insert(path.with_file_name(format!("{stem}.jsonl")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_visibility_sidecar_changes_refresh_the_same_session_once() {
        let root = std::env::temp_dir().join("pix-session-watch");
        let session = root.join("project/session.jsonl");
        let mut pending = HashSet::new();
        let mut event = Event::new(notify::EventKind::Any);
        event.paths = vec![
            session.with_extension("pix.json"),
            root.join("project/session.pix.json.tmp"),
            std::env::temp_dir().join("outside.pix.json"),
        ];
        collect(&mut pending, |path| path.starts_with(&root), Ok(event));
        assert_eq!(pending, HashSet::from([session.clone()]));
        let mut duplicate = Event::new(notify::EventKind::Any);
        duplicate.paths = vec![session.clone(), session.with_extension("pix.json")];
        collect(&mut pending, |path| path.starts_with(&root), Ok(duplicate));
        assert_eq!(pending, HashSet::from([session]));
    }
}
