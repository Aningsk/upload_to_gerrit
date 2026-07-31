//! 入口模块：CLI 解析，委托给 library crate 执行。
//!
//! `main.rs` 只负责解析命令行参数和加载配置，
//! 实际的迁移流程由 [`upload_to_gerrit::run`] 完成。

use clap::Parser;
use colored::Colorize;
use std::path::PathBuf;
use std::process;
use upload_to_gerrit::config::{build_config, load_toml, CliOverrides};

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

    /// manifests 在 Gerrit 上的项目路径
    #[arg(long = "manifest-push-project", help = "Gerrit project path for manifests (default: <parent>/manifests)")]
    pub manifest_push_project: Option<String>,

    /// 推送后设置/移动的 tag 名称
    #[arg(long = "manifest-push-tag", help = "Tag name to create/update at the new commit and push to Gerrit")]
    pub manifest_push_tag: Option<String>,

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
    if let Err(e) = run_app().await {
        eprintln!("{} {}", "FATAL ERROR:".red().bold(), e);
        process::exit(1);
    }
}

/// 解析 CLI → 加载配置 → 委托给 library crate 的 [`upload_to_gerrit::run`]。
async fn run_app() -> anyhow::Result<()> {
    let cli = CliArgs::parse();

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
        manifest_push_project: cli.manifest_push_project.clone(),
        manifest_push_tag: cli.manifest_push_tag.clone(),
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
    upload_to_gerrit::run(config).await
}
