//! Git 与 LFS 操作模块
//!
//! 封装所有与 Git 仓库交互的命令：
//! - 本地仓库定位（查找镜像目录中的裸仓库或工作区）
//! - Git LFS 对象的拉取与推送
//! - Git 分支推送（含标签和 note）
//! - 提交哈希解析

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::process::Output;
use tokio::process::Command;

/// Git 推送选项
#[derive(Debug, Clone)]
pub struct PushOptions {
    /// 是否使用 --force
    pub force: bool,
    /// 是否使用 -o skip-validation
    pub skip_validation: bool,
}

impl Default for PushOptions {
    fn default() -> Self {
        Self {
            force: true,
            skip_validation: true,
        }
    }
}

/// 查找结果：仓库在本地文件系统中的位置及其类型
#[derive(Debug, Clone)]
pub struct LocatedRepo {
    pub path: PathBuf,
    pub is_bare: bool,
}

/// 在镜像根目录下定位一个仓库的本地路径
///
/// 查找顺序（与原始 Bash 脚本保持一致）：
/// 1. `mirror_root/{name}.git`   — 裸仓库
/// 2. `mirror_root/{path}.git`   — 裸仓库（使用 path 属性）
/// 3. `mirror_root/{name}/.git`  — 工作区仓库
/// 4. `mirror_root/{path}/.git`  — 工作区仓库
pub fn locate_repo(mirror_root: &Path, name: &str, path_raw: &str) -> Option<LocatedRepo> {
    let bare_name = mirror_root.join(format!("{}.git", name));
    let bare_path = mirror_root.join(format!("{}.git", path_raw));
    let workspace_name = mirror_root.join(name);
    let workspace_path = mirror_root.join(path_raw);

    if bare_name.is_dir() {
        return Some(LocatedRepo {
            path: bare_name,
            is_bare: true,
        });
    }
    if bare_path.is_dir() {
        return Some(LocatedRepo {
            path: bare_path,
            is_bare: true,
        });
    }
    if workspace_name.join(".git").is_dir() {
        return Some(LocatedRepo {
            path: workspace_name,
            is_bare: false,
        });
    }
    if workspace_path.join(".git").is_dir() {
        return Some(LocatedRepo {
            path: workspace_path,
            is_bare: false,
        });
    }
    None
}

/// 获取仓库的 origin 远程 URL
pub async fn get_origin_url(repo_path: &Path) -> Result<String> {
    let output: Output = Command::new("git")
        .arg("-C")
        .arg(repo_path)
        .arg("remote")
        .arg("get-url")
        .arg("origin")
        .output()
        .await
        .context("Failed to get origin URL")?;

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// 检查仓库是否包含 Git LFS 文件
pub async fn check_has_lfs(repo_path: &Path) -> Result<bool> {
    let output: Output = Command::new("git")
        .arg("-C")
        .arg(repo_path)
        .arg("lfs")
        .arg("ls-files")
        .output()
        .await
        .context("Failed to check LFS files")?;

    // 如果有输出（至少一行），说明有 LFS 文件
    let stdout = String::from_utf8_lossy(&output.stdout);
    let count = stdout.lines().count();
    Ok(count > 0)
}

/// 从源远程拉取所有 LFS 对象
///
/// 实际执行：`git -C <path> lfs fetch --all <remote>`
pub async fn lfs_fetch_all(repo_path: &Path, remote: &str) -> Result<LfsResult> {
    let start = std::time::Instant::now();

    let output: Output = Command::new("git")
        .arg("-C")
        .arg(repo_path)
        .arg("lfs")
        .arg("fetch")
        .arg("--all")
        .arg(remote)
        .output()
        .await
        .context("Failed to fetch LFS objects")?;

    let duration = start.elapsed();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();

    if !output.status.success() {
        anyhow::bail!("LFS fetch failed: {}", stderr);
    }

    // 尝试从 stderr 解析传输的字节数（git lfs 输出格式：... 123 MB ...）
    let bytes = parse_lfs_transfer_size(&stderr);

    Ok(LfsResult {
        duration,
        bytes,
        output: stderr,
    })
}

/// 将所有 LFS 对象推送到目标远程
///
/// 实际执行：`git -C <path> lfs push --all <remote>`
pub async fn lfs_push_all(repo_path: &Path, remote: &str) -> Result<LfsResult> {
    let start = std::time::Instant::now();

    let output: Output = Command::new("git")
        .arg("-C")
        .arg(repo_path)
        .arg("lfs")
        .arg("push")
        .arg("--all")
        .arg(remote)
        .output()
        .await
        .context("Failed to push LFS objects")?;

    let duration = start.elapsed();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();

    if !output.status.success() {
        anyhow::bail!("LFS push failed: {}", stderr);
    }

    let bytes = parse_lfs_transfer_size(&stderr);

    Ok(LfsResult {
        duration,
        bytes,
        output: stderr,
    })
}

/// LFS 操作的结果
#[derive(Debug, Clone)]
pub struct LfsResult {
    /// 操作耗时
    pub duration: std::time::Duration,
    /// 传输的字节数（从输出中解析，可能为 None）
    pub bytes: Option<u64>,
    /// 命令的 stderr 输出
    pub output: String,
}

/// 从 git lfs 输出中解析传输大小
///
/// git lfs 输出示例：
/// "Uploading LFS objects: 100% (10/10), 50 MB | 0 B/s, done."
static LFS_TRANSFER_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"(\d+\.?\d*)\s*(MB|GB|KB|B)").unwrap());

fn parse_lfs_transfer_size(output: &str) -> Option<u64> {
    // 匹配类似 "50 MB"、"1.2 GB" 的模式
    let caps = LFS_TRANSFER_RE.captures(output)?;
    let value: f64 = caps.get(1)?.as_str().parse().ok()?;
    let unit = caps.get(2)?.as_str();

    Some(match unit {
        "B" => value as u64,
        "KB" => (value * 1024.0) as u64,
        "MB" => (value * 1024.0 * 1024.0) as u64,
        "GB" => (value * 1024.0 * 1024.0 * 1024.0) as u64,
        _ => value as u64,
    })
}

/// 解析一个引用为提交哈希
///
/// 执行：`git -C <path> rev-parse --verify <ref>^{commit}`
pub async fn resolve_commit(repo_path: &Path, reference: &str) -> Result<String> {
    let ref_spec = format!("{}^{{commit}}", reference);
    let output: Output = Command::new("git")
        .arg("-C")
        .arg(repo_path)
        .arg("rev-parse")
        .arg("--verify")
        .arg(&ref_spec)
        .output()
        .await
        .with_context(|| format!("Failed to resolve reference '{}'", reference))?;

    if !output.status.success() {
        anyhow::bail!(
            "Cannot resolve reference '{}' to a commit: {}",
            reference,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// 检查仓库本地是否存在指定分支
pub async fn has_local_branch(repo_path: &Path, branch: &str) -> Result<bool> {
    let ref_name = format!("refs/heads/{}", branch);
    let output: Output = Command::new("git")
        .arg("-C")
        .arg(repo_path)
        .arg("show-ref")
        .arg("--verify")
        .arg("--quiet")
        .arg(&ref_name)
        .output()
        .await
        .context("Failed to check local branch")?;

    Ok(output.status.success())
}

/// 执行 Git 推送
///
/// 将源引用推送到目标远程的指定分支，同时推送标签和 notes。
///
/// 实际执行：
/// `git -C <path> push [--force] [-o skip-validation] <url> <src>:refs/heads/<branch> refs/tags/*:refs/tags/* refs/notes/*:refs/notes/*`
pub async fn git_push(
    repo_path: &Path,
    target_url: &str,
    src_ref: &str,
    target_branch: &str,
    options: &PushOptions,
) -> Result<PushResult> {
    let start = std::time::Instant::now();

    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(repo_path).arg("push");

    if options.force {
        cmd.arg("--force");
    }
    if options.skip_validation {
        cmd.arg("-o").arg("skip-validation");
    }

    cmd.arg(target_url);
    cmd.arg(format!("{}:refs/heads/{}", src_ref, target_branch));
    // 推送 tags 和 notes
    cmd.arg("refs/tags/*:refs/tags/*");
    cmd.arg("refs/notes/*:refs/notes/*");

    let output: Output = cmd
        .output()
        .await
        .with_context(|| format!("Failed to push to {}", target_url))?;

    let duration = start.elapsed();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();

    if !output.status.success() {
        anyhow::bail!("Git push failed: {}", stderr);
    }

    Ok(PushResult {
        duration,
        output: stderr,
    })
}

/// 仅推送分支引用（不包含 tags/notes）
///
/// 用于创建第二个及之后的分支（对象已在首个分支推送时上传完毕）
pub async fn git_push_ref_only(
    repo_path: &Path,
    target_url: &str,
    src_ref: &str,
    target_branch: &str,
    options: &PushOptions,
) -> Result<PushResult> {
    let start = std::time::Instant::now();

    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(repo_path).arg("push");

    if options.force {
        cmd.arg("--force");
    }
    if options.skip_validation {
        cmd.arg("-o").arg("skip-validation");
    }

    cmd.arg(target_url);
    cmd.arg(format!("{}:refs/heads/{}", src_ref, target_branch));

    let output: Output = cmd
        .output()
        .await
        .with_context(|| format!("Failed to push branch ref to {}", target_url))?;

    let duration = start.elapsed();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();

    if !output.status.success() {
        anyhow::bail!("Git push (ref only) failed: {}", stderr);
    }

    Ok(PushResult {
        duration,
        output: stderr,
    })
}

/// Git 推送结果
#[derive(Debug, Clone)]
pub struct PushResult {
    /// 操作耗时
    pub duration: std::time::Duration,
    /// 命令输出
    pub output: String,
}
