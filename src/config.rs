//! 配置解析模块
//!
//! 负责从 TOML 配置文件读取参数，并与命令行参数合并。
//! 命令行参数优先级高于配置文件。
//!
//! 配置结构体使用 `serde` 进行反序列化，`clap` 提供命令行解析。

use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// 运行模式：试运行（仅打印命令）或正式执行
#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    DryRun,
    Commit,
}

/// Manifest 修改相关配置
#[derive(Debug, Clone)]
pub struct ManifestModConfig {
    /// manifests 仓库的本地路径
    pub repo_path: PathBuf,
    /// 新的 fetch URL
    pub fetch_url: String,
    /// 新的 review URL
    pub review_url: String,
    /// 是否自动提交并推送
    pub auto_commit: bool,
    /// manifests 在 Gerrit 上的项目路径（如 test/projects/manifests）
    pub push_project: String,
    /// 推送后在最新 commit 上创建/更新的 tag 名称（可选）
    /// 该 tag 通常已存在于原始 manifest 仓库中，修改 XML 后将其移到新 commit
    /// 仅作用于第一个目标分支，避免被后续分支的 commit 覆盖
    pub push_tag: Option<String>,
}

/// 解析后的完整配置（所有必填字段已确保存在）
#[derive(Debug, Clone)]
pub struct Config {
    pub mode: Mode,
    pub gerrit_url: String,
    pub parent_project: String,
    pub manifest_path: PathBuf,
    pub mirror_root: PathBuf,
    /// 目标分支列表（支持多分支）
    pub target_branches: Vec<String>,
    /// 用于创建分支的源引用（默认 "HEAD"）
    pub source_ref: String,
    /// 最大并发任务数
    pub concurrency: usize,
    /// 失败重试次数
    pub retry_count: u32,
    /// 重试基础间隔
    pub retry_delay: std::time::Duration,
    /// 是否强制推送（默认 true）
    pub force_push: bool,
    /// 是否跳过 Gerrit 验证（默认 true）
    pub skip_validation: bool,
    /// Manifest 修改配置（可选）
    pub manifest_mod: Option<ManifestModConfig>,
    /// 是否输出详细日志
    pub verbose: bool,
    /// 是否从上次状态恢复
    pub resume: bool,
    /// 日志文件路径
    pub log_file: PathBuf,
    /// 配置文件路径（用于显示）
    pub config_path: Option<PathBuf>,
}

/// TOML 配置文件中的可选字段（全部为 Option，未填写则使用默认值或命令行值）
#[derive(Debug, Deserialize)]
pub struct TomlConfig {
    pub mode: Option<String>,
    pub gerrit_url: Option<String>,
    pub parent_project: Option<String>,
    pub manifest_path: Option<String>,
    pub mirror_root: Option<String>,
    /// TOML 中使用复数形式 target_branches
    pub target_branches: Option<Vec<String>>,
    /// 兼容单数形式
    pub target_branch: Option<String>,
    pub source_ref: Option<String>,
    pub concurrency: Option<usize>,
    pub retry_count: Option<u32>,
    pub retry_delay_secs: Option<u64>,
    pub manifest_repo_path: Option<String>,
    pub manifest_fetch_url: Option<String>,
    pub manifest_review_url: Option<String>,
    pub auto_commit_manifests: Option<bool>,
    pub manifest_push_project: Option<String>,
    pub manifest_push_tag: Option<String>,
    pub force_push: Option<bool>,
    pub skip_validation: Option<bool>,
    pub log_file: Option<String>,
}

/// 命令行覆盖参数（从 clap 解析结果转换而来）
#[derive(Debug, Clone, Default)]
pub struct CliOverrides {
    pub config: Option<PathBuf>,
    pub mode: Option<String>,
    pub gerrit_url: Option<String>,
    pub parent: Option<String>,
    pub manifest: Option<PathBuf>,
    pub mirror_root: Option<PathBuf>,
    pub branch: Option<Vec<String>>,
    pub source_ref: Option<String>,
    pub concurrency: Option<usize>,
    pub retry: Option<u32>,
    pub retry_delay: Option<u64>,
    pub manifest_repo: Option<PathBuf>,
    pub manifest_fetch: Option<String>,
    pub manifest_review: Option<String>,
    pub manifest_push_project: Option<String>,
    pub manifest_push_tag: Option<String>,
    pub auto_commit: bool,
    pub force_push: Option<bool>,
    pub skip_validation: Option<bool>,
    pub verbose: bool,
    pub resume: bool,
    pub log_file: Option<PathBuf>,
}

/// 规范化 Gerrit 项目路径：如果传入了完整 URL（如 ssh://host:port/path），
/// 自动提取路径部分（如 path）。否则原样返回。
fn normalize_project_path(raw: &str) -> String {
    if let Some(pos) = raw.find("://") {
        // 是 URL 格式，提取 host:port 之后的部分
        let after_scheme = &raw[pos + 3..];
        if let Some(slash_pos) = after_scheme.find('/') {
            let path = after_scheme[slash_pos + 1..].trim_end_matches('/');
            if !path.is_empty() {
                return path.to_string();
            }
        }
        // URL 没有路径部分，回退到原始值
    }
    raw.trim_end_matches('/').to_string()
}

/// 加载 TOML 配置文件
pub fn load_toml(path: &Path) -> Result<TomlConfig> {
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read config file: {}", path.display()))?;
    toml::from_str(&content)
        .with_context(|| format!("Failed to parse TOML config: {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_project_path() {
        // 普通路径保持不变
        assert_eq!(normalize_project_path("another/projects/manifests"), "another/projects/manifests");
        // 完整 URL → 提取路径
        assert_eq!(
            normalize_project_path("ssh://admin@localhost:8080/another/projects/manifests"),
            "another/projects/manifests"
        );
        // 尾部斜杠被移除
        assert_eq!(normalize_project_path("foo/bar/"), "foo/bar");
        // URL 无端口
        assert_eq!(
            normalize_project_path("ssh://localhost/foo/bar"),
            "foo/bar"
        );
        // 单层路径
        assert_eq!(normalize_project_path("manifests"), "manifests");
    }
}

/// 从 TOML 配置和命令行参数合并生成最终 Config
///
/// 优先级：命令行参数 > TOML 配置 > 默认值
pub fn build_config(toml: Option<TomlConfig>, cli: &CliOverrides) -> Result<Config> {
    // ── 解析 mode ──
    let mode_str = cli
        .mode
        .clone()
        .or_else(|| toml.as_ref().and_then(|t| t.mode.clone()))
        .unwrap_or_else(|| "commit".to_string());
    let mode = match mode_str.as_str() {
        "dry-run" | "dry_run" => Mode::DryRun,
        "commit" => Mode::Commit,
        other => anyhow::bail!(
            "Invalid mode '{}': must be 'dry-run' or 'commit'",
            other
        ),
    };

    // ── Gerrit URL（必填） ──
    let gerrit_url = cli
        .gerrit_url
        .clone()
        .or_else(|| toml.as_ref().and_then(|t| t.gerrit_url.clone()))
        .context("gerrit_url is required (via --gerrit-url or config file)")?;

    // ── 父项目（必填） ──
    let parent_project = cli
        .parent
        .clone()
        .or_else(|| toml.as_ref().and_then(|t| t.parent_project.clone()))
        .context("parent_project is required (via --parent or config file)")?;

    // ── Manifest 路径（必填） ──
    let manifest_path = cli
        .manifest
        .clone()
        .or_else(|| {
            toml.as_ref()
                .and_then(|t| t.manifest_path.clone().map(PathBuf::from))
        })
        .context("manifest_path is required (via --manifest or config file)")?;

    // ── Mirror 根目录（必填） ──
    let mirror_root = cli
        .mirror_root
        .clone()
        .or_else(|| {
            toml.as_ref()
                .and_then(|t| t.mirror_root.clone().map(PathBuf::from))
        })
        .context("mirror_root is required (via --mirror-root or config file)")?;

    // ── 目标分支列表（必填） ──
    // 命令行 -b 可多次指定，TOML 中使用 target_branches 数组或 target_branch 单值
    let mut target_branches: Vec<String> = cli.branch.clone().unwrap_or_default();
    if target_branches.is_empty() {
        if let Some(ref t) = toml {
            if let Some(ref branches) = t.target_branches {
                target_branches = branches.clone();
            } else if let Some(ref branch) = t.target_branch {
                target_branches = vec![branch.clone()];
            }
        }
    }
    if target_branches.is_empty() {
        anyhow::bail!("target_branches is required (via -b/--branch or config file)");
    }

    // ── 源引用（可选，默认 HEAD） ──
    let source_ref = cli
        .source_ref
        .clone()
        .or_else(|| toml.as_ref().and_then(|t| t.source_ref.clone()))
        .unwrap_or_else(|| "HEAD".to_string());

    // ── 并发数（可选，默认 10） ──
    let concurrency = cli
        .concurrency
        .or_else(|| toml.as_ref().and_then(|t| t.concurrency))
        .unwrap_or(10)
        .max(1);

    // ── 重试次数（可选，默认 3） ──
    let retry_count = cli
        .retry
        .or_else(|| toml.as_ref().and_then(|t| t.retry_count))
        .unwrap_or(3);

    // ── 重试间隔（可选，默认 5 秒） ──
    let retry_delay_secs = cli
        .retry_delay
        .or_else(|| toml.as_ref().and_then(|t| t.retry_delay_secs))
        .unwrap_or(5);
    let retry_delay = std::time::Duration::from_secs(retry_delay_secs);

    // ── 推送选项（默认均为 true） ──
    let force_push = cli.force_push.unwrap_or(
        toml.as_ref()
            .and_then(|t| t.force_push)
            .unwrap_or(true),
    );
    let skip_validation = cli.skip_validation.unwrap_or(
        toml.as_ref()
            .and_then(|t| t.skip_validation)
            .unwrap_or(true),
    );

    // ── Manifest 修改配置（可选） ──
    let manifest_mod = if let Some(repo_path) = cli.manifest_repo.clone().or_else(|| {
        toml.as_ref()
            .and_then(|t| t.manifest_repo_path.clone().map(PathBuf::from))
    }) {
        let fetch_url = cli
            .manifest_fetch
            .clone()
            .or_else(|| toml.as_ref().and_then(|t| t.manifest_fetch_url.clone()))
            .unwrap_or_default();
        let review_url = cli
            .manifest_review
            .clone()
            .or_else(|| toml.as_ref().and_then(|t| t.manifest_review_url.clone()))
            .unwrap_or_default();
        let auto_commit = cli.auto_commit
            || toml
                .as_ref()
                .and_then(|t| t.auto_commit_manifests)
                .unwrap_or(false);

        // manifests 在 Gerrit 上的项目路径，默认 {parent}/manifests
        // 如果用户传入了完整 URL（如 ssh://host:port/path），自动提取路径部分
        let push_project = normalize_project_path(
            &cli.manifest_push_project
                .clone()
                .or_else(|| toml.as_ref().and_then(|t| t.manifest_push_project.clone()))
                .unwrap_or_else(|| format!("{}/manifests", parent_project)),
        );

        // 推送后需要设置并推送的 tag（可选）
        let push_tag = cli
            .manifest_push_tag
            .clone()
            .or_else(|| toml.as_ref().and_then(|t| t.manifest_push_tag.clone()));

        if fetch_url.is_empty() && review_url.is_empty() {
            None
        } else {
            Some(ManifestModConfig {
                repo_path,
                fetch_url,
                review_url,
                auto_commit,
                push_project,
                push_tag,
            })
        }
    } else {
        None
    };

    // ── 详细模式 ──
    let verbose = cli.verbose;

    // ── 恢复模式 ──
    let resume = cli.resume;

    // ── 日志文件路径 ──
    let log_file = cli
        .log_file
        .clone()
        .or_else(|| {
            toml.as_ref()
                .and_then(|t| t.log_file.clone().map(PathBuf::from))
        })
        .unwrap_or_else(|| PathBuf::from("upload.log"));

    // ── 验证路径存在 ──
    if !manifest_path.exists() {
        anyhow::bail!("Manifest file not found: {}", manifest_path.display());
    }
    if !mirror_root.exists() {
        anyhow::bail!("Mirror root not found: {}", mirror_root.display());
    }

    Ok(Config {
        mode,
        gerrit_url,
        parent_project: parent_project.trim_end_matches('/').to_string(),
        manifest_path,
        mirror_root,
        target_branches,
        source_ref,
        concurrency,
        retry_count,
        retry_delay,
        force_push,
        skip_validation,
        manifest_mod,
        verbose,
        resume,
        log_file,
        config_path: cli.config.clone(),
    })
}
