//! upload_to_gerrit — Batch upload repo mirror repositories to a Gerrit server.
//!
//! This library crate contains the core migration workflow. The binary entry point
//! in `main.rs` handles CLI parsing and delegates to [`run`].

pub mod config;
pub mod gerrit;
pub mod git_ops;
pub mod logger;
pub mod manifest;
pub mod stats;
pub mod task;
pub mod ui;

use crate::config::{Config, ManifestModConfig, Mode};
use crate::git_ops::PushOptions;
use crate::manifest::{modify_manifest_xml, parse_manifest};
use crate::stats::build_summary;
use crate::task::{run_concurrent, state_file_path, ProjectTask, StateFile};
use colored::Colorize;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Run the full migration workflow with the given configuration.
///
/// This is the main entry point for the library. It handles:
/// logging, parent project creation, manifest parsing, concurrent migration,
/// summary reporting, and optional manifest modification.
pub async fn run(config: Config) -> anyhow::Result<()> {
    // ── 1. 初始化文件日志（若文件已存在则追加时间戳） ──
    let log_path = logger::resolve_log_path(&config.log_file);
    logger::init_logger(&log_path)?;

    // ── 2. 打印启动信息（终端 + 文件日志） ──
    macro_rules! startup {
        ($($arg:tt)*) => {
            println!($($arg)*);
            log::info!($($arg)*);
        };
    }

    startup!("╔══════════════════════════════════════════╗");
    startup!(
        "║   upload_to_gerrit v{}                ║",
        env!("CARGO_PKG_VERSION")
    );
    startup!("╚══════════════════════════════════════════╝");

    if let Some(ref cfg_path) = config.config_path {
        startup!("Config file: {}", cfg_path.display());
    }
    startup!("Mode: {:?}", config.mode);
    startup!("Gerrit URL: {}", config.gerrit_url);
    startup!("Parent project: {}", config.parent_project);
    startup!("Manifest: {}", config.manifest_path.display());
    startup!("Mirror root: {}", config.mirror_root.display());
    startup!("Target branches: {:?}", config.target_branches);
    startup!("Source ref: {}", config.source_ref);
    startup!("Concurrency: {}", config.concurrency);
    startup!(
        "Retry count: {}, delay: {:?}",
        config.retry_count,
        config.retry_delay
    );
    startup!("Log file: {}", config.log_file.display());

    if config.mode == Mode::DryRun {
        eprintln!(
            "{}",
            "Running in DRY RUN mode - no changes will be made"
                .yellow()
                .bold()
        );
        log::warn!("Running in DRY RUN mode - no changes will be made");
    }

    // ── 3. 加载/初始化状态文件 ──
    let state_path = state_file_path();
    let state = Arc::new(Mutex::new(if config.resume {
        startup!(
            "Resume mode enabled, loading state from {}",
            state_path.display()
        );
        StateFile::load(&state_path)?
    } else {
        // 非 resume 模式：总是从空状态开始，避免上一次运行的过期数据
        // 如果存在旧的状态文件，先删除
        if state_path.exists() {
            std::fs::remove_file(&state_path).ok();
        }
        StateFile {
            completed: std::collections::HashSet::new(),
            failed: Vec::new(),
        }
    }));

    // ── 4. 设置 Ctrl-C 信号处理 ──
    let state_path_clone = state_path.clone();
    let state_for_signal = state.clone();
    tokio::spawn(async move {
        tokio::signal::ctrl_c().await.ok();
        eprintln!(
            "{}",
            "\nInterrupted by user (Ctrl-C). Saving progress..."
                .yellow()
                .bold()
        );
        log::warn!("Interrupted by user (Ctrl-C). Saving progress...");
        // 实际保存状态到文件
        if let Ok(state_guard) = state_for_signal.lock() {
            if let Err(e) = state_guard.save(&state_path_clone) {
                log::error!("Failed to save state file: {}", e);
            }
        }
        eprintln!(
            "Progress saved to {}. Use --resume to continue.",
            state_path_clone.display()
        );
        log::info!(
            "Progress saved to {}. Use --resume to continue.",
            state_path_clone.display()
        );
        process::exit(130);
    });

    let total_start = Instant::now();

    // ── 5. 创建父项目 ──
    startup!("--- Creating parent project ---");
    let ssh_target = gerrit::parse_ssh_url(&config.gerrit_url)?;
    if !config.parent_project.is_empty() {
        let _ = gerrit::create_root_project(
            &ssh_target,
            &config.parent_project,
            config.mode == Mode::DryRun,
        )
        .await?;
    }

    // ── 6. 解析 manifest ──
    startup!("--- Parsing manifest ---");
    let manifest_projects = parse_manifest(&config.manifest_path)?;
    startup!("Found {} projects in manifest", manifest_projects.len());

    // ── 7. 定位本地仓库并构建任务列表 ──
    startup!("--- Locating local repositories ---");
    let push_options = PushOptions {
        force: config.force_push,
        skip_validation: config.skip_validation,
    };

    let mut tasks: Vec<ProjectTask> = Vec::new();
    let mut skipped = 0usize;

    for proj in &manifest_projects {
        let located =
            git_ops::locate_repo(&config.mirror_root, &proj.name, &proj.path);

        match located {
            Some(repo) => {
                tasks.push(ProjectTask {
                    local_path: repo.path,
                    gerrit_base_url: config.gerrit_url.clone(),
                    full_project_path: format!("{}/{}", config.parent_project, proj.name),
                    parent_project: config.parent_project.clone(),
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

    startup!(
        "Located {} projects locally, {} skipped",
        tasks.len(),
        skipped
    );

    // ── 8. 并发执行迁移 ──
    startup!("--- Starting migration ---");

    // 创建终端进度条 UI
    let already_done = {
        let state_guard = state.lock().unwrap();
        tasks
            .iter()
            .filter(|t| state_guard.is_completed(&t.full_project_path))
            .count() as u64
    };

    let ui = std::sync::Arc::new(ui::TerminalUi::new(
        tasks.len() as u64,
        config.concurrency,
        already_done,
    ));

    let results = run_concurrent(
        tasks,
        config.target_branches.clone(),
        config.source_ref.clone(),
        &config,
        push_options,
        state.clone(),
        ui.clone(),
    )
    .await;

    // 清理进度条，恢复终端普通输出
    ui.finish();

    // ── 9. 更新状态文件（标记完成和失败的项目） ──
    {
        let mut state_guard = state.lock().unwrap();
        for result in &results {
            if result.status.is_success() {
                state_guard.mark_completed(&result.project_name);
                // 如果之前失败过，现在成功了，从失败列表中移除
                state_guard.clear_failed(&result.project_name);
            } else if let crate::stats::TaskStatus::Failed(ref err_msg) = result.status {
                state_guard.mark_failed(&result.project_name, err_msg);
            }
        }
        state_guard.save(&state_path)?;
    }

    let total_duration = total_start.elapsed();

    // ── 10. 输出汇总报告 ──
    let summary = build_summary(&results, total_duration);
    stats::print_summary(&summary);

    // ── 11. 自动修改 manifests 仓库（可选） ──
    if let Some(ref manifest_mod) = config.manifest_mod {
        startup!("--- Modifying manifest repository ---");
        modify_manifest_repo(
            manifest_mod,
            &config.target_branches,
            &config.source_ref,
            &config.gerrit_url,
            config.mode == Mode::DryRun,
        )
        .await?;
    }

    // 清理状态文件（全部成功时）
    if summary.failed == 0 && state_path.exists() {
        std::fs::remove_file(&state_path).ok();
        startup!("All projects successful, state file removed.");
    } else if summary.failed > 0 {
        let msg = format!(
            "Some projects failed. State file saved to {} for resume.",
            state_path.display()
        );
        eprintln!("{} {}", "WARNING:".yellow().bold(), msg);
        log::warn!("{}", msg);
    }

    startup!("Log saved to: {}", log_path.display());
    Ok(())
}

/// 修改 manifests 仓库：为每个目标分支创建/更新 manifest XML，
/// 并推送到 Gerrit 上的 manifests 项目（而非原始 origin）。
async fn modify_manifest_repo(
    mod_config: &ManifestModConfig,
    target_branches: &[String],
    source_ref: &str,
    gerrit_url: &str,
    is_dry_run: bool,
) -> anyhow::Result<()> {
    // 辅助宏：同时输出到终端和文件日志
    macro_rules! minfo {
        ($($arg:tt)*) => {
            println!($($arg)*);
            log::info!($($arg)*);
        };
    }
    macro_rules! mwarn {
        ($($arg:tt)*) => {
            eprintln!("{} {}", "WARNING:".yellow().bold(), format!($($arg)*));
            log::warn!($($arg)*);
        };
    }

    let repo_path = &mod_config.repo_path;

    if !repo_path.exists() {
        mwarn!(
            "Manifest repository path '{}' does not exist, skipping modification",
            repo_path.display()
        );
        return Ok(());
    }

    // ── 1. 在 Gerrit 上创建 manifests 项目 ──
    let ssh_target = gerrit::parse_ssh_url(gerrit_url)?;
    minfo!(
        "Creating manifests project '{}' on Gerrit...",
        mod_config.push_project
    );
    let parent = Path::new(&mod_config.push_project)
        .parent()
        .and_then(|p| p.to_str())
        .unwrap_or("");
    let _ = if parent.is_empty() {
        gerrit::create_root_project(&ssh_target, &mod_config.push_project, is_dry_run).await?
    } else {
        gerrit::create_project(&ssh_target, &mod_config.push_project, parent, is_dry_run).await?
    };

    let manifest_push_url = format!("{}/{}", gerrit_url, mod_config.push_project);

    let xml_files = find_manifest_xml_files(repo_path)?;
    if xml_files.is_empty() {
        mwarn!("No XML manifest files found in {}", repo_path.display());
        return Ok(());
    }

    for (branch_idx, branch) in target_branches.iter().enumerate() {
        minfo!("Processing manifest branch: {}", branch);

        let branch_exists = git_ops::has_local_branch(repo_path, branch).await?;
        if branch_exists {
            minfo!("  Checking out existing branch '{}'", branch);
            let output = tokio::process::Command::new("git")
                .arg("-C")
                .arg(repo_path)
                .arg("checkout")
                .arg(branch)
                .output()
                .await?;
            if !output.status.success() {
                mwarn!(
                    "  Failed to checkout branch '{}': {}",
                    branch,
                    String::from_utf8_lossy(&output.stderr)
                );
                continue;
            }
        } else {
            minfo!(
                "  Creating new branch '{}' from '{}'",
                branch,
                source_ref
            );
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
                mwarn!(
                    "  Failed to create branch '{}': {}",
                    branch,
                    String::from_utf8_lossy(&output.stderr)
                );
                continue;
            }
        }

        let mut any_modified = false;

        for xml_rel_path in &xml_files {
            let xml_path = repo_path.join(xml_rel_path);
            log::info!("  Checking: {}", xml_rel_path.display());

            let content = std::fs::read_to_string(&xml_path)?;
            let modified = modify_manifest_xml(
                &content,
                &mod_config.fetch_url,
                &mod_config.review_url,
                branch,
            );

            // 仅当内容确实发生变化时才写入并标记
            if content == modified {
                log::info!("    No changes needed, skipping");
                continue;
            }

            any_modified = true;
            minfo!("    Modifying: {}", xml_rel_path.display());

            if is_dry_run {
                minfo!(
                    "    [DRY RUN] Would write modified XML to {}",
                    xml_rel_path.display()
                );
                minfo!("    [DRY RUN] Would git add {}", xml_rel_path.display());
            } else {
                std::fs::write(&xml_path, modified)?;
                let output = tokio::process::Command::new("git")
                    .arg("-C")
                    .arg(repo_path)
                    .arg("add")
                    .arg(xml_rel_path)
                    .output()
                    .await?;
                if !output.status.success() {
                    mwarn!(
                        "    Failed to git add {}: {}",
                        xml_rel_path.display(),
                        String::from_utf8_lossy(&output.stderr)
                    );
                }
            }
        }

        if !any_modified {
            minfo!(
                "  No manifest files changed for branch '{}', skipping commit",
                branch
            );
            continue;
        }

        if is_dry_run {
            minfo!(
                "  [DRY RUN] Would commit and push manifest changes for branch '{}'",
                branch
            );
            continue;
        }

        // 再次确认暂存区确实有变更（双重保险）
        let diff_output = tokio::process::Command::new("git")
            .arg("-C")
            .arg(repo_path)
            .arg("diff")
            .arg("--cached")
            .arg("--quiet")
            .output()
            .await?;
        if diff_output.status.success() {
            minfo!(
                "  No staged changes for branch '{}', skipping commit",
                branch
            );
            continue;
        }

        let commit_msg = format!("Update Gerrit Manifests URLs with {}", branch);
        let output = tokio::process::Command::new("git")
            .arg("-C")
            .arg(repo_path)
            .arg("commit")
            .arg("-m")
            .arg(&commit_msg)
            .output()
            .await?;

        if output.status.success() {
            minfo!("  Committed: '{}'", commit_msg);

            if mod_config.auto_commit {
                minfo!(
                    "  Pushing branch '{}' to Gerrit ({})...",
                    branch,
                    manifest_push_url
                );
                let push_output = tokio::process::Command::new("git")
                    .arg("-C")
                    .arg(repo_path)
                    .arg("push")
                    .arg("--force")
                    .arg(&manifest_push_url)
                    .arg(format!("{}:refs/heads/{}", branch, branch))
                    .output()
                    .await?;
                if push_output.status.success() {
                    minfo!("  Branch '{}' pushed to Gerrit successfully", branch);
                } else {
                    mwarn!(
                        "  Failed to push branch '{}': {}",
                        branch,
                        String::from_utf8_lossy(&push_output.stderr)
                    );
                }

                // ── 推送 tag（可选） ──
                // 如果配置了 push_tag，仅在第一个分支上（force）创建/更新该 tag 并推送到 Gerrit，
                // 避免被后续分支的 commit 覆盖。
                if branch_idx == 0 {
                    if let Some(ref tag_name) = mod_config.push_tag {
                        if !tag_name.is_empty() {
                            minfo!(
                                "  Creating/updating tag '{}' at current commit on branch '{}'...",
                                tag_name,
                                branch
                            );
                            let tag_output = tokio::process::Command::new("git")
                                .arg("-C")
                                .arg(repo_path)
                                .arg("tag")
                                .arg("-f")
                                .arg(tag_name)
                                .output()
                                .await?;
                            if !tag_output.status.success() {
                                mwarn!(
                                    "  Failed to create tag '{}': {}",
                                    tag_name,
                                    String::from_utf8_lossy(&tag_output.stderr)
                                );
                            } else {
                                minfo!(
                                    "  Pushing tag '{}' to Gerrit ({})...",
                                    tag_name,
                                    manifest_push_url
                                );
                                let tag_push_output = tokio::process::Command::new("git")
                                    .arg("-C")
                                    .arg(repo_path)
                                    .arg("push")
                                    .arg("--force")
                                    .arg(&manifest_push_url)
                                    .arg(format!("refs/tags/{}:refs/tags/{}", tag_name, tag_name))
                                    .output()
                                    .await?;
                                if tag_push_output.status.success() {
                                    minfo!("  Tag '{}' pushed to Gerrit successfully", tag_name);
                                } else {
                                    mwarn!(
                                        "  Failed to push tag '{}': {}",
                                        tag_name,
                                        String::from_utf8_lossy(&tag_push_output.stderr)
                                    );
                                }
                            }
                        }
                    }
                }
            }
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            mwarn!("  Failed to commit: {}", stderr);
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
