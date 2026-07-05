//! 入口模块：CLI 解析、流程编排
//!
//! 负责解析命令行参数，加载配置，协调各模块执行完整的迁移流程：
//! 配置 → 日志 → 父项目 → Manifest 解析 → 仓库定位 → 并发推送 → 汇总 → Manifest 修改

mod config;
mod gerrit;
mod git_ops;
mod logger;
mod manifest;
mod stats;
mod task;

use crate::config::{build_config, load_toml, CliOverrides, Mode};
use crate::git_ops::PushOptions;
use crate::manifest::{modify_manifest_xml, parse_manifest};
use crate::stats::build_summary;
use crate::task::{run_concurrent, state_file_path, ProjectTask, StateFile};
use clap::Parser;
use colored::Colorize;
use std::path::{Path, PathBuf};
use std::process;
use std::time::Instant;

/// 批量将 repo 镜像仓库上传到 Gerrit 服务器的命令行工具
#[derive(Parser)]
#[command(
    name = "upload_to_gerrit",
    version = env!("CARGO_PKG_VERSION"),
    about = "Batch upload repo mirror repositories to a Gerrit server",
    long_about = "Upload multiple Git repositories (from a repo mirror) to a Gerrit server \
                  with concurrency, automatic retry, LFS support, and manifest XML modification."
)]
pub struct CliArgs {
    /// TOML 配置文件路径
    #[arg(short = 'c', long = "config", help = "Path to TOML configuration file")]
    pub config: Option<PathBuf>,

    /// 运行模式: dry-run 或 commit
    #[arg(short = 'm', long = "mode", help = "Execution mode: 'dry-run' or 'commit'")]
    pub mode: Option<String>,

    /// Gerrit SSH URL (如 ssh://user@host:port)
    #[arg(short = 'g', long = "gerrit-url", help = "Gerrit SSH URL (e.g. ssh://user@host:29418)")]
    pub gerrit_url: Option<String>,

    /// Gerrit 父项目名称（路径前缀）
    #[arg(short = 'p', long = "parent", help = "Gerrit parent project name / path prefix")]
    pub parent: Option<String>,

    /// Manifest XML 文件路径
    #[arg(short = 'f', long = "manifest", help = "Path to repo manifest XML file")]
    pub manifest: Option<PathBuf>,

    /// 本地镜像根目录
    #[arg(short = 'r', long = "mirror-root", help = "Path to local mirror root directory")]
    pub mirror_root: Option<PathBuf>,

    /// 目标分支名（可多次指定以创建多个分支）
    #[arg(short = 'b', long = "branch", help = "Target branch name (can be specified multiple times)")]
    pub branch: Option<Vec<String>>,

    /// 用于创建分支的源引用（默认 HEAD）
    #[arg(short = 's', long = "source-ref", help = "Source reference for branch creation (default: HEAD)")]
    pub source_ref: Option<String>,

    /// 最大并发任务数（默认 10）
    #[arg(long = "concurrency", help = "Maximum number of concurrent tasks (default: 10)")]
    pub concurrency: Option<usize>,

    /// 失败重试次数（默认 3）
    #[arg(long = "retry", help = "Number of retries on failure (default: 3)")]
    pub retry: Option<u32>,

    /// 重试间隔秒数（默认 5）
    #[arg(long = "retry-delay", help = "Retry delay in seconds (default: 5)")]
    pub retry_delay: Option<u64>,

    /// manifests 仓库本地路径
    #[arg(long = "manifest-repo", help = "Path to local manifests repository for modification")]
    pub manifest_repo: Option<PathBuf>,

    /// 新的 manifest fetch URL
    #[arg(long = "manifest-fetch", help = "New fetch URL for manifest modification")]
    pub manifest_fetch: Option<String>,

    /// 新的 manifest review URL
    #[arg(long = "manifest-review", help = "New review URL for manifest modification")]
    pub manifest_review: Option<String>,

    /// 新的 manifest revision
    #[arg(long = "manifest-revision", help = "New revision for manifest modification")]
    pub manifest_revision: Option<String>,

    /// 自动提交 manifest 修改
    #[arg(long = "auto-commit", default_value_t = false, help = "Automatically commit and push manifest changes")]
    pub auto_commit: bool,

    /// 是否强制推送（默认 true）
    #[arg(long = "force-push", help = "Use --force in git push (default: true)")]
    pub force_push: Option<bool>,

    /// 是否跳过 Gerrit 验证（默认 true）
    #[arg(long = "skip-validation", help = "Use -o skip-validation in git push (default: true)")]
    pub skip_validation: Option<bool>,

    /// 输出调试信息
    #[arg(short = 'v', long = "verbose", default_value_t = false, help = "Enable verbose (debug) output")]
    pub verbose: bool,

    /// 从上次中断处恢复
    #[arg(long = "resume", default_value_t = false, help = "Resume from a previous interrupted run")]
    pub resume: bool,

    /// 自定义日志文件路径
    #[arg(long = "log-file", help = "Custom log file path (default: upload.log)")]
    pub log_file: Option<PathBuf>,
}

#[tokio::main]
async fn main() {
    if let Err(e) = run().await {
        eprintln!("{} {}", "FATAL ERROR:".red().bold(), e);
        process::exit(1);
    }
}

async fn run() -> anyhow::Result<()> {
    let cli = CliArgs::parse();

    // ── 1. 加载配置 ──
    // 将 clap 解析结果转换为 CliOverrides
    let overrides = CliOverrides {
        config: cli.config.clone(),
        mode: cli.mode.clone(),
        gerrit_url: cli.gerrit_url.clone(),
        parent: cli.parent.clone(),
        manifest: cli.manifest.clone(),
        mirror_root: cli.mirror_root.clone(),
        branch: cli.branch.clone(),
        source_ref: cli.source_ref.clone(),
        concurrency: cli.concurrency,
        retry: cli.retry,
        retry_delay: cli.retry_delay,
        manifest_repo: cli.manifest_repo.clone(),
        manifest_fetch: cli.manifest_fetch.clone(),
        manifest_review: cli.manifest_review.clone(),
        manifest_revision: cli.manifest_revision.clone(),
        auto_commit: cli.auto_commit,
        force_push: cli.force_push,
        skip_validation: cli.skip_validation,
        verbose: cli.verbose,
        resume: cli.resume,
        log_file: cli.log_file.clone(),
    };

    let toml_config = if let Some(ref config_path) = cli.config {
        Some(load_toml(config_path)?)
    } else {
        None
    };

    let config = build_config(toml_config, &overrides)?;

    // ── 2. 初始化日志 ──
    logger::init_logger(&config.log_file, config.verbose)?;

    // ── 3. 打印启动信息 ──
    log::info!("╔══════════════════════════════════════════╗");
    log::info!("║   upload_to_gerrit v{}                   ║", env!("CARGO_PKG_VERSION"));
    log::info!("╚══════════════════════════════════════════╝");

    if let Some(ref cfg_path) = config.config_path {
        log::info!("Config file: {}", cfg_path.display());
    }
    log::info!("Mode: {:?}", config.mode);
    log::info!("Gerrit URL: {}", config.gerrit_url);
    log::info!("Parent project: {}", config.parent_project);
    log::info!("Manifest: {}", config.manifest_path.display());
    log::info!("Mirror root: {}", config.mirror_root.display());
    log::info!("Target branches: {:?}", config.target_branches);
    log::info!("Source ref: {}", config.source_ref);
    log::info!("Concurrency: {}", config.concurrency);
    log::info!("Retry count: {}, delay: {:?}", config.retry_count, config.retry_delay);
    log::info!("Log file: {}", config.log_file.display());

    if config.mode == Mode::DryRun {
        log::warn!("Running in DRY RUN mode - no changes will be made");
    }

    // ── 4. 加载/初始化状态文件 ──
    let state_path = state_file_path();
    let mut state = if config.resume {
        log::info!("Resume mode enabled, loading state from {}", state_path.display());
        StateFile::load(&state_path)?
    } else {
        StateFile::load(&state_path).unwrap_or_else(|_| StateFile {
            completed: std::collections::HashSet::new(),
            failed: Vec::new(),
        })
    };

    // ── 5. 设置 Ctrl-C 信号处理 ──
    let state_path_clone = state_path.clone();
    tokio::spawn(async move {
        tokio::signal::ctrl_c().await.ok();
        log::warn!("Interrupted by user (Ctrl-C). Saving progress...");
        log::info!("Progress saved to {}. Use --resume to continue.", state_path_clone.display());
        process::exit(130);
    });

    let total_start = Instant::now();

    // ── 6. 创建父项目 ──
    log::info!("--- Creating parent project ---");
    let ssh_target = gerrit::parse_ssh_url(&config.gerrit_url)?;
    if !config.parent_project.is_empty() {
        // 逐级创建父项目路径（例如 test/projects 需要先创建 test，再创建 test/projects）
        let parts: Vec<&str> = config.parent_project.split('/').collect();
        let mut accumulated = String::new();
        for (i, part) in parts.iter().enumerate() {
            if i > 0 {
                accumulated.push('/');
            }
            accumulated.push_str(part);
            let _ = gerrit::create_root_project(&ssh_target, &accumulated, config.mode == Mode::DryRun).await?;
        }
    }

    // ── 7. 解析 manifest ──
    log::info!("--- Parsing manifest ---");
    let manifest_projects = parse_manifest(&config.manifest_path)?;
    log::info!("Found {} projects in manifest", manifest_projects.len());

    // ── 8. 定位本地仓库并构建任务列表 ──
    log::info!("--- Locating local repositories ---");
    let push_options = PushOptions {
        force: config.force_push,
        skip_validation: config.skip_validation,
    };

    let mut tasks: Vec<ProjectTask> = Vec::new();
    let mut skipped = 0usize;

    for proj in &manifest_projects {
        let located = git_ops::locate_repo(&config.mirror_root, &proj.name, &proj.path);

        match located {
            Some(repo) => {
                let source_url = if config.mode == Mode::Commit {
                    git_ops::get_origin_url(&repo.path).await.unwrap_or_else(|_| String::new())
                } else {
                    String::from("(origin)")
                };

                tasks.push(ProjectTask {
                    name: proj.name.clone(),
                    path_raw: proj.path.clone(),
                    local_path: repo.path.clone(),
                    is_bare: repo.is_bare,
                    gerrit_base_url: config.gerrit_url.clone(),
                    full_project_path: format!("{}/{}", config.parent_project, proj.name),
                    parent_project: config.parent_project.clone(),
                    source_url,
                });
            }
            None => {
                log::warn!(
                    "Project '{}' not found locally (name: {}, path: {}), skipping",
                    proj.name,
                    proj.name,
                    proj.path
                );
                skipped += 1;
            }
        }
    }

    log::info!(
        "Located {} projects locally, {} skipped",
        tasks.len(),
        skipped
    );

    // ── 9. 并发执行迁移 ──
    log::info!("--- Starting migration ---");
    let results = run_concurrent(
        tasks,
        config.target_branches.clone(),
        config.source_ref.clone(),
        &config,
        push_options,
        &mut state,
    )
    .await;

    // ── 10. 更新状态文件（标记完成的项目） ──
    for result in &results {
        if result.status.is_success() {
            state.mark_completed(&result.project_name);
        }
    }
    state.save(&state_path)?;

    let total_duration = total_start.elapsed();

    // ── 11. 输出汇总报告 ──
    let summary = build_summary(&results, total_duration);
    stats::print_summary(&summary);

    // ── 12. 自动修改 manifests 仓库（可选） ──
    if let Some(ref manifest_mod) = config.manifest_mod {
        log::info!("--- Modifying manifest repository ---");
        modify_manifest_repo(manifest_mod, &config.target_branches, &config.source_ref).await?;
    }

    // 清理状态文件（全部成功时）
    if summary.failed == 0 && state_path.exists() {
        std::fs::remove_file(&state_path).ok();
        log::info!("All projects successful, state file removed.");
    } else if summary.failed > 0 {
        log::warn!(
            "Some projects failed. State file saved to {} for resume.",
            state_path.display()
        );
    }

    log::info!("Log saved to: {}", config.log_file.display());
    Ok(())
}

/// 修改 manifests 仓库：为每个目标分支创建/更新 manifest XML
async fn modify_manifest_repo(
    mod_config: &config::ManifestModConfig,
    target_branches: &[String],
    source_ref: &str,
) -> anyhow::Result<()> {
    let repo_path = &mod_config.repo_path;

    if !repo_path.exists() {
        log::warn!(
            "Manifest repository path '{}' does not exist, skipping modification",
            repo_path.display()
        );
        return Ok(());
    }

    // 查找 manifest 目录下的 XML 文件（通常是 default.xml）
    let xml_files = find_manifest_xml_files(repo_path)?;
    if xml_files.is_empty() {
        log::warn!("No XML manifest files found in {}", repo_path.display());
        return Ok(());
    }

    for branch in target_branches {
        log::info!("Processing manifest branch: {}", branch);

        // 切换到目标分支（不存在则从 source_ref 创建）
        let branch_exists = git_ops::has_local_branch(repo_path, branch).await?;
        if branch_exists {
            log::info!("  Checking out existing branch '{}'", branch);
            let output = tokio::process::Command::new("git")
                .arg("-C")
                .arg(repo_path)
                .arg("checkout")
                .arg(branch)
                .output()
                .await?;
            if !output.status.success() {
                log::warn!(
                    "  Failed to checkout branch '{}': {}",
                    branch,
                    String::from_utf8_lossy(&output.stderr)
                );
                continue;
            }
        } else {
            log::info!("  Creating new branch '{}' from '{}'", branch, source_ref);
            let output = tokio::process::Command::new("git")
                .arg("-C")
                .arg(repo_path)
                .arg("checkout")
                .arg("-b")
                .arg(branch)
                .arg(source_ref)
                .output()
                .await?;
            if !output.status.success() {
                log::warn!(
                    "  Failed to create branch '{}': {}",
                    branch,
                    String::from_utf8_lossy(&output.stderr)
                );
                continue;
            }
        }

        // 修改所有 manifest XML 文件
        for xml_rel_path in &xml_files {
            let xml_path = repo_path.join(xml_rel_path);
            log::info!("  Modifying: {}", xml_rel_path.display());

            let content = std::fs::read_to_string(&xml_path)?;
            let modified = modify_manifest_xml(
                &content,
                &mod_config.fetch_url,
                &mod_config.review_url,
                branch, // revision 指向对应的分支名
            );
            std::fs::write(&xml_path, modified)?;
        }

        // Git add
        for xml_rel_path in &xml_files {
            let output = tokio::process::Command::new("git")
                .arg("-C")
                .arg(repo_path)
                .arg("add")
                .arg(xml_rel_path)
                .output()
                .await?;
            if !output.status.success() {
                log::warn!(
                    "  Failed to git add {}: {}",
                    xml_rel_path.display(),
                    String::from_utf8_lossy(&output.stderr)
                );
            }
        }

        // Git commit
        let commit_msg = format!("Update Gerrit Manifests URLs with {}", branch);
        let output = tokio::process::Command::new("git")
            .arg("-C")
            .arg(repo_path)
            .arg("commit")
            .arg("-m")
            .arg(&commit_msg)
            .arg("--allow-empty")
            .output()
            .await?;

        if output.status.success() {
            log::info!("  Committed: '{}'", commit_msg);

            // 自动推送（如果配置了）
            if mod_config.auto_commit {
                log::info!("  Pushing branch '{}'...", branch);
                let push_output = tokio::process::Command::new("git")
                    .arg("-C")
                    .arg(repo_path)
                    .arg("push")
                    .arg("--force")
                    .arg("origin")
                    .arg(format!("{}:{}", branch, branch))
                    .output()
                    .await?;
                if push_output.status.success() {
                    log::info!("  Branch '{}' pushed successfully", branch);
                } else {
                    log::warn!(
                        "  Failed to push branch '{}': {}",
                        branch,
                        String::from_utf8_lossy(&push_output.stderr)
                    );
                }
            }
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if stderr.contains("nothing to commit") {
                log::info!("  Nothing to commit for branch '{}'", branch);
            } else {
                log::warn!("  Failed to commit: {}", stderr);
            }
        }
    }

    Ok(())
}

/// 在仓库目录中查找 manifest XML 文件
fn find_manifest_xml_files(repo_path: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut results = Vec::new();

    for entry in std::fs::read_dir(repo_path)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() {
            if let Some(ext) = path.extension() {
                if ext == "xml" {
                    if let Some(name) = path.file_name() {
                        let name_str = name.to_string_lossy();
                        if !name_str.starts_with('.') {
                            results.push(path.strip_prefix(repo_path)?.to_path_buf());
                        }
                    }
                }
            }
        }
    }

    Ok(results)
}
