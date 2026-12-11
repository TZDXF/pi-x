use serde::Serialize;
use std::path::{Path, PathBuf};
use tauri::AppHandle;
use tokio::process::Command;

use crate::errors::{pix_error, pix_error_detail};

async fn git(project: &str, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new("git");
    command.arg("-C").arg(project).args(args);
    #[cfg(windows)]
    command.creation_flags(crate::process::CREATE_NO_WINDOW);
    let output = command
        .output()
        .await
        .map_err(|e| pix_error_detail("gitRunFailed", format!("无法运行 Git: {e}"), e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}
#[derive(Debug, Serialize)]
pub struct GitWorktree {
    path: String,
    branch: String,
    current: bool,
}
#[derive(Serialize)]
pub struct GitInfo {
    branch: String,
    branches: Vec<String>,
    unborn_branch: bool,
    worktree: bool,
    worktrees: Vec<GitWorktree>,
}

/// `git worktree list --porcelain` always lists the current working tree first,
/// which is how the entries get flagged instead of comparing platform-dependent paths.
fn parse_worktrees(list: &str) -> Vec<GitWorktree> {
    let mut out: Vec<GitWorktree> = Vec::new();
    let mut path = String::new();
    let mut branch = String::new();
    let flush = |out: &mut Vec<GitWorktree>, path: &mut String, branch: &mut String| {
        if !path.is_empty() {
            out.push(GitWorktree {
                path: std::mem::take(path),
                branch: std::mem::take(branch),
                current: out.is_empty(),
            });
        }
    };
    for line in list.lines() {
        if let Some(rest) = line.strip_prefix("worktree ") {
            flush(&mut out, &mut path, &mut branch);
            path = rest.to_string();
        } else if let Some(rest) = line.strip_prefix("branch ") {
            branch = rest.strip_prefix("refs/heads/").unwrap_or(rest).to_string();
        }
    }
    flush(&mut out, &mut path, &mut branch);
    out
}

#[tauri::command]
pub async fn workspace_git_info(project: String) -> Result<GitInfo, String> {
    let branch = git(&project, &["branch", "--show-current"]).await?;
    let refs = git(
        &project,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads/"],
    )
    .await?;
    let branches: Vec<String> = refs.lines().map(String::from).collect();
    // A fresh repository has a symbolic HEAD (for example `main`) but no branch
    // ref yet. Keep it visible without exposing it as a worktree base commit.
    let unborn_branch = !branch.is_empty() && !branches.iter().any(|name| name.as_str() == branch);
    let dir = git(&project, &["rev-parse", "--absolute-git-dir"]).await?;
    let common = git(
        &project,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?;
    let list = git(&project, &["worktree", "list", "--porcelain"]).await?;
    Ok(GitInfo {
        branch: if branch.is_empty() {
            "HEAD (detached)".into()
        } else {
            branch
        },
        branches,
        unborn_branch,
        worktree: dir != common,
        worktrees: parse_worktrees(&list),
    })
}
/// 读取设置中的 worktree 创建目录；未配置或为空白时视为未设置。
fn worktree_dir_setting(app: &AppHandle) -> Option<String> {
    crate::commands::app_config_get(app.clone())
        .ok()?
        .worktree_dir
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

#[tauri::command]
pub async fn workspace_git_create(
    app: AppHandle,
    project: String,
    branch: String,
    worktree: bool,
) -> Result<String, String> {
    let dir = worktree_dir_setting(&app);
    create_from(project, branch, worktree, "HEAD", dir.as_deref()).await
}

/// Prepare a draft only when its first message is submitted. The selected branch
/// is a base, never the branch to check out in the new worktree (it may be in use).
#[tauri::command]
pub async fn workspace_git_prepare(
    app: AppHandle,
    project: String,
    branch: String,
    worktree: bool,
) -> Result<String, String> {
    let dir = worktree_dir_setting(&app);
    prepare_from(project, &branch, worktree, dir.as_deref()).await
}

async fn prepare_from(
    project: String,
    branch: &str,
    worktree: bool,
    dir: Option<&str>,
) -> Result<String, String> {
    if branch.is_empty() || branch.starts_with('-') || branch.starts_with('@') {
        return Err(pix_error("branchNameInvalid", "请输入有效的分支名"));
    }
    git(&project, &["check-ref-format", "--branch", branch]).await?;
    let reference = format!("refs/heads/{branch}^{{commit}}");
    let commit = git(&project, &["rev-parse", "--verify", &reference]).await?;
    if worktree {
        let name = format!("pix/{}", uuid::Uuid::new_v4().simple());
        create_from(project, name, true, &commit, dir).await
    } else {
        // Local mode means the main checkout, even when the draft was opened
        // from a linked worktree. Git refuses unsafe switches; never force them.
        let list = git(&project, &["worktree", "list", "--porcelain"]).await?;
        let main = parse_worktrees(&list)
            .into_iter()
            .next()
            .ok_or_else(|| pix_error("worktreeParentUnknown", "无法确定工作树父目录"))?
            .path;
        git(&main, &["switch", branch]).await?;
        Ok(main)
    }
}

/// worktree 的父目录：配置了 `worktreeDir` 时以它为准（`~` 展开为主目录，
/// 相对路径按项目根解析），否则用项目根目录下的 `.pix-worktrees`。
fn worktree_parent_in(configured: Option<&str>, root: &Path, home: &Path) -> PathBuf {
    let Some(value) = configured.map(str::trim).filter(|value| !value.is_empty()) else {
        return root.join(".pix-worktrees");
    };
    let expanded = crate::data_dir::expand_home(value, home);
    if expanded.has_root() {
        expanded
    } else {
        root.join(expanded)
    }
}

fn worktree_parent(configured: Option<&str>, root: &Path) -> PathBuf {
    worktree_parent_in(
        configured,
        root,
        &dirs::home_dir().unwrap_or_else(|| PathBuf::from("/")),
    )
}

async fn create_from(
    project: String,
    branch: String,
    worktree: bool,
    base: &str,
    worktree_dir: Option<&str>,
) -> Result<String, String> {
    let branch = branch.trim();
    if branch.is_empty() || branch.starts_with('-') || branch.starts_with('@') {
        return Err(pix_error("branchNameInvalid", "请输入有效的分支名"));
    }
    git(&project, &["check-ref-format", "--branch", branch]).await?;
    let root = git(&project, &["rev-parse", "--show-toplevel"]).await?;
    if worktree {
        let parent = worktree_parent(worktree_dir, Path::new(&root));
        let repo_name = Path::new(&root)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let slug: String = branch
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' {
                    c
                } else {
                    '-'
                }
            })
            .take(48)
            .collect();
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let path = parent.join(format!("{repo_name}-{slug}-{}", &suffix[..8]));
        std::fs::create_dir_all(&parent).map_err(|e| e.to_string())?;
        let target = path.to_string_lossy().to_string();
        git(&project, &["worktree", "add", "-b", branch, &target, base]).await?;
        Ok(target)
    } else {
        git(&project, &["switch", "-c", branch]).await?;
        Ok(project)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 测试入口：不读取真实配置文件，worktree 落在默认位置。
    async fn create(project: String, branch: &str, worktree: bool) -> Result<String, String> {
        create_from(project, branch.to_string(), worktree, "HEAD", None).await
    }
    async fn prepare(project: String, branch: &str, worktree: bool) -> Result<String, String> {
        prepare_from(project, branch, worktree, None).await
    }
    struct Repo(std::path::PathBuf);
    impl Drop for Repo {
        fn drop(&mut self) {
            if let (Ok(path), Ok(temp)) = (
                dunce::canonicalize(&self.0),
                dunce::canonicalize(std::env::temp_dir()),
            ) {
                if path.parent() == Some(temp.as_path())
                    && path
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("pix-git-test-")
                {
                    let _ = std::fs::remove_dir_all(path);
                }
            }
        }
    }
    async fn repo() -> Repo {
        // 夹具根目录归一为真实路径：`git rev-parse --show-toplevel` 返回的是真实路径，
        // 默认 macOS `TMPDIR`（`/var/folders/...`）不是，未归一就会误报。
        let raw = std::env::temp_dir().join(format!("pix-git-test-{}", uuid::Uuid::new_v4()));
        let root = {
            std::fs::create_dir_all(&raw).unwrap();
            dunce::canonicalize(&raw).unwrap()
        };
        let path = root.join("repo");
        std::fs::create_dir_all(&path).unwrap();
        let p = path.to_str().unwrap();
        git(p, &["init", "-b", "main"]).await.unwrap();
        git(
            p,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "initial",
            ],
        )
        .await
        .unwrap();
        Repo(root)
    }
    #[tokio::test]
    async fn lists_unborn_branch_without_offering_a_base_ref() {
        let root = std::env::temp_dir().join(format!("pix-git-test-{}", uuid::Uuid::new_v4()));
        let project = root.join("repo");
        std::fs::create_dir_all(&project).unwrap();
        let path = project.to_str().unwrap();
        git(path, &["init", "-b", "main"]).await.unwrap();
        let _repo = Repo(root);
        let info = workspace_git_info(path.to_string()).await.unwrap();
        assert_eq!(info.branch, "main");
        assert!(info.branches.is_empty());
        assert!(info.unborn_branch);
        assert!(prepare(path.to_string(), "main", true).await.is_err());
    }
    #[tokio::test]
    async fn creates_branch_and_isolated_worktree() {
        let repo = repo().await;
        let project = repo.0.join("repo").to_string_lossy().to_string();
        std::fs::write(repo.0.join("repo/untracked.txt"), "keep").unwrap();
        create(project.clone(), "feature/local", false)
            .await
            .unwrap();
        assert_eq!(
            workspace_git_info(project.clone()).await.unwrap().branch,
            "feature/local"
        );
        let tree = create(project.clone(), "feature/isolated", true)
            .await
            .unwrap();
        let info = workspace_git_info(tree.clone()).await.unwrap();
        assert_eq!(info.branch, "feature/isolated");
        assert!(info.worktree);
        assert!(!Path::new(&tree).join("untracked.txt").exists());
        let listed = workspace_git_info(project.clone()).await.unwrap().worktrees;
        assert_eq!(listed.len(), 2, "{listed:?}");
        assert_eq!(listed[0].branch, "feature/local");
        assert!(listed[0].current);
        assert_eq!(listed[1].path, tree.replace('\\', "/"));
        assert_eq!(listed[1].branch, "feature/isolated");
        assert!(!listed[1].current);
        assert_eq!(
            workspace_git_info(project.clone()).await.unwrap().branch,
            "feature/local"
        );
        assert!(Path::new(&project).join("untracked.txt").exists());
        assert!(create(project, "feature/local", false)
            .await
            .is_err());
    }
    #[tokio::test]
    async fn prepares_worktree_from_selected_branch_not_head() {
        let repo = repo().await;
        let project = repo.0.join("repo").to_string_lossy().to_string();
        let initial = git(&project, &["rev-parse", "HEAD"]).await.unwrap();
        git(&project, &["switch", "-c", "feature/base"])
            .await
            .unwrap();
        git(
            &project,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "base only",
            ],
        )
        .await
        .unwrap();
        let base = git(&project, &["rev-parse", "HEAD"]).await.unwrap();
        git(&project, &["switch", "main"]).await.unwrap();
        std::fs::write(repo.0.join("repo/untracked.txt"), "keep").unwrap();
        let tree = prepare(project.clone(), "feature/base", true)
            .await
            .unwrap();
        assert_eq!(git(&tree, &["rev-parse", "HEAD"]).await.unwrap(), base);
        assert_eq!(
            git(&project, &["rev-parse", "HEAD"]).await.unwrap(),
            initial
        );
        assert!(workspace_git_info(tree.clone())
            .await
            .unwrap()
            .branch
            .starts_with("pix/"));
        assert!(!Path::new(&tree).join("untracked.txt").exists());
        assert!(Path::new(&project).join("untracked.txt").exists());
        // The current branch can also be a base even though it is checked out.
        let other = prepare(project.clone(), "main", true)
            .await
            .unwrap();
        assert_ne!(tree, other);
        assert_eq!(git(&other, &["rev-parse", "HEAD"]).await.unwrap(), initial);
    }
    #[tokio::test]
    async fn prepares_existing_local_branch_and_rejects_missing_base() {
        let repo = repo().await;
        let project = repo.0.join("repo").to_string_lossy().to_string();
        git(&project, &["branch", "feature/local"]).await.unwrap();
        prepare(project.clone(), "feature/local", false)
            .await
            .unwrap();
        assert_eq!(
            workspace_git_info(project.clone()).await.unwrap().branch,
            "feature/local"
        );
        for branch in ["missing", "--help", "@{-1}", "main~1"] {
            assert!(prepare(project.clone(), branch, true)
                .await
                .is_err());
        }
        assert!(!repo.0.join(".pix-worktrees").exists());
    }
    #[tokio::test]
    async fn rejects_invalid_branch_without_changes() {
        let repo = repo().await;
        let project = repo.0.join("repo").to_string_lossy().to_string();
        for name in ["", "--help", "../escape", "a b", "@{-1}"] {
            assert!(create(project.clone(), name, true)
                .await
                .is_err());
        }
        assert_eq!(workspace_git_info(project).await.unwrap().branch, "main");
        assert!(!repo.0.join(".pix-worktrees").exists());
    }
    #[test]
    fn worktree_parent_resolves_configured_relative_and_tilde_paths() {
        let home = Path::new("/home/test");
        let root = Path::new("/code/repo");
        // 未配置或空白时使用项目根目录下的 .pix-worktrees。
        assert_eq!(
            worktree_parent_in(None, root, home),
            PathBuf::from("/code/repo/.pix-worktrees")
        );
        assert_eq!(
            worktree_parent_in(Some("  "), root, home),
            PathBuf::from("/code/repo/.pix-worktrees")
        );
        // 绝对路径原样使用，~ 展开为主目录。
        assert_eq!(
            worktree_parent_in(Some("/data/trees"), root, home),
            PathBuf::from("/data/trees")
        );
        assert_eq!(
            worktree_parent_in(Some("~/trees"), root, home),
            PathBuf::from("/home/test/trees")
        );
        // 相对路径以项目根为准。
        assert_eq!(
            worktree_parent_in(Some("trees"), root, home),
            PathBuf::from("/code/repo/trees")
        );
        assert_eq!(
            worktree_parent_in(Some("../trees"), root, home),
            PathBuf::from("/code/repo/../trees")
        );
    }
    #[tokio::test]
    async fn creates_worktree_in_configured_directory() {
        let repo = repo().await;
        let project = repo.0.join("repo").to_string_lossy().to_string();
        // 相对路径以项目根解析。
        let relative = create_from(
            project.clone(),
            "feature/relative".into(),
            true,
            "HEAD",
            Some("trees"),
        )
        .await
        .unwrap();
        assert!(Path::new(&relative).starts_with(repo.0.join("repo/trees")));
        // 绝对路径原样使用。
        let absolute_dir = repo.0.join("elsewhere");
        let absolute = create_from(
            project.clone(),
            "feature/absolute".into(),
            true,
            "HEAD",
            Some(absolute_dir.to_str().unwrap()),
        )
        .await
        .unwrap();
        assert!(Path::new(&absolute).starts_with(&absolute_dir));
        let info = workspace_git_info(absolute.clone()).await.unwrap();
        assert_eq!(info.branch, "feature/absolute");
        assert!(info.worktree);
    }
}
