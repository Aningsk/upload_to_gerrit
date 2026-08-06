//! 任务队列、并发控制与重试模块
//!
//! 核心流程：
//! - 使用 tokio Semaphore 控制最大并发数
//! - 每个任务处理一个项目的所有目标分支
//! - 首个分支：完整推送（LFS + Git + tags + notes）
//! - 后续分支：仅推送分支引用（对象已存在远端）
//! - 失败自动重试（指数退避 + 随机抖动）
//! - 支持状态文件持久化，以便 Ctrl-C 后恢复

use crate::config::{Config, Mode};
use crate::gerrit;
use crate::git_ops::{self, PushOptions};
use crate::stats::{TaskResult, TaskStatus};
use crate::ui::{TaskUi, TerminalUi};
use anyhow::Result;
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

/// 单个项目的处理任务
#[derive(Debug, Clone)]
pub struct ProjectTask {
    /// 解析后的本地仓库路径
    pub local_path: PathBuf,
    /// 目标 Gerrit URL（不含项目路径）
    pub gerrit_base_url: String,
    /// Gerrit 上的完整项目路径（parent/name）
    pub full_project_path: String,
    /// Gerrit 父项目路径
    pub parent_project: String,
}

/// 状态文件（用于暂停恢复）
#[derive(Debug, Serialize, Deserialize)]
pub struct StateFile {
    /// 已完成的项目完整路径集合（如 "parent/project_name"）
    pub completed: HashSet<String>,
    /// 失败的项目列表
    pub failed: Vec<FailedEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct FailedEntry {
    pub project: String,
    pub error: String,
}

impl StateFile {
    /// 从文件加载状态，文件不存在则返回空状态
    pub fn load(path: &std::path::Path) -> Result<Self> {
        if path.exists() {
            let content = std::fs::read_to_string(path)?;
            Ok(serde_json::from_str(&content)?)
        } else {
            Ok(Self {
                completed: HashSet::new(),
                failed: Vec::new(),
            })
        }
    }

    /// 保存状态到文件
    pub fn save(&self, path: &std::path::Path) -> Result<()> {
        let content = serde_json::to_string_pretty(self)?;
        std::fs::write(path, content)?;
        Ok(())
    }

    /// 检查项目是否已完成
    pub fn is_completed(&self, full_path: &str) -> bool {
        self.completed.contains(full_path)
    }

    /// 标记项目为已完成
    pub fn mark_completed(&mut self, full_path: &str) {
        self.completed.insert(full_path.to_string());
    }

    /// 记录失败项目及其错误信息
    pub fn mark_failed(&mut self, full_path: &str, error: &str) {
        // 避免重复记录同一个项目
        if !self.failed.iter().any(|f| f.project == full_path) {
            self.failed.push(FailedEntry {
                project: full_path.to_string(),
                error: error.to_string(),
            });
        }
    }

    /// 从失败列表中移除指定项目（恢复后成功时调用）
    pub fn clear_failed(&mut self, full_path: &str) {
        self.failed.retain(|f| f.project != full_path);
    }
}

/// 状态文件默认路径
pub fn state_file_path() -> PathBuf {
    PathBuf::from(".upload_to_gerrit_state.json")
}

/// 并发执行所有项目的迁移任务
///
/// # Arguments
/// * `tasks` - 待处理的任务列表
/// * `target_branches` - 目标分支列表
/// * `source_ref` - 源引用
/// * `config` - 全局配置
/// * `push_options` - Git 推送选项
/// * `state` - 状态文件（用于跳过已完成任务和标记新完成的任务）
/// * `ui` - 终端 UI 管理器（进度条 + 任务 spinner）
pub async fn run_concurrent(
    tasks: Vec<ProjectTask>,
    target_branches: Vec<String>,
    source_ref: String,
    config: &Config,
    push_options: PushOptions,
    state: Arc<Mutex<StateFile>>,
    ui: std::sync::Arc<TerminalUi>,
) -> Vec<TaskResult> {
    let semaphore = Arc::new(Semaphore::new(config.concurrency));
    let total_tasks = tasks.len();
    let mut handles = Vec::with_capacity(total_tasks);

    log::info!(
        "Starting concurrent processing of {} projects with {} workers",
        total_tasks,
        config.concurrency
    );
    ui.println_info(&format!(
        "Starting migration of {} projects with {} concurrent workers",
        total_tasks,
        config.concurrency
    ));

    for task in tasks {
        // 跳过已完成的项目
        if state.lock().unwrap().is_completed(&task.full_project_path) {
            log::info!(
                "Skipping already completed project: {}",
                task.full_project_path
            );
            continue;
        }

        let permit = semaphore.clone().acquire_owned().await.expect("Semaphore closed");
        let branches = target_branches.clone();
        let src_ref = source_ref.clone();
        let cfg = config.clone();
        let opts = push_options.clone();
        let ui = ui.clone();

        // 在 move 之前克隆项目名，以便 panic 时也能生成 TaskResult
        let project_name = task.full_project_path.clone();
        let project_name_for_handle = project_name.clone();

        let handle = tokio::spawn(async move {
            let task_ui = ui.acquire(&project_name);
            let result = process_project_with_retry(
                &task,
                &branches,
                &src_ref,
                &cfg,
                &opts,
                &task_ui,
            )
            .await;
            // 先归还 UI 槽位，再释放 semaphore permit
            // 这个顺序至关重要：如果先 drop(permit)，外部循环可能立即
            // 获取 permit 并 spawn 新任务，但槽位尚未归还，导致
            // free_slots 为空 → panic → Mutex 毒化 → 大量 PoisonError
            drop(task_ui);
            drop(permit);
            result
        });

        handles.push((project_name_for_handle, handle));
    }

    // 等待所有任务完成，收集结果
    let mut results = Vec::new();
    for (project_name, handle) in handles {
        match handle.await {
            Ok(result) => results.push(result),
            Err(e) => {
                let panic_msg = if let Ok(reason) = e.try_into_panic() {
                    if let Some(s) = reason.downcast_ref::<&str>() {
                        s.to_string()
                    } else if let Some(s) = reason.downcast_ref::<String>() {
                        s.clone()
                    } else {
                        "unknown panic".to_string()
                    }
                } else {
                    "task was cancelled".to_string()
                };
                log::error!(
                    "Task for project '{}' panicked: {}",
                    project_name,
                    panic_msg
                );
                // 同时在终端显示（进度条上方）
                ui.println_error(&format!(
                    "Task for '{}' panicked: {}",
                    project_name,
                    panic_msg
                ));
                // 为 panic 的任务生成一个失败的 TaskResult，确保不被遗漏
                results.push(TaskResult {
                    project_name: project_name.clone(),
                    branches: target_branches.clone(),
                    status: TaskStatus::Failed(format!("Task panicked: {}", panic_msg)),
                    duration: Duration::ZERO,
                    lfs_fetch_bytes: None,
                    lfs_push_bytes: None,
                    retries: 0,
                    error: Some(format!("Task panicked: {}", panic_msg)),
                });
            }
        }
    }

    // 按项目名排序以保证输出顺序一致
    results.sort_by(|a, b| a.project_name.cmp(&b.project_name));
    results
}

/// 带重试机制处理单个项目
async fn process_project_with_retry(
    task: &ProjectTask,
    branches: &[String],
    source_ref: &str,
    config: &Config,
    push_options: &PushOptions,
    task_ui: &TaskUi,
) -> TaskResult {
    let max_retries = config.retry_count;
    let base_delay = config.retry_delay;

    let mut attempt = 0u32;

    loop {
        match process_project(task, branches, source_ref, config, push_options, task_ui).await {
            Ok(result) => return result,
            Err(e) if attempt < max_retries => {
                attempt += 1;
                // 指数退避 + 随机抖动
                let backoff_ms = base_delay.as_millis() as u64 * 2u64.pow(attempt - 1);
                let jitter = rand::thread_rng().gen_range(0..=backoff_ms / 2);
                let wait = Duration::from_millis(backoff_ms + jitter);

                task_ui.warn(&format!(
                    "{} failed (attempt {}/{}) - retrying in {:.1}s...",
                    task.full_project_path,
                    attempt,
                    max_retries,
                    wait.as_secs_f64()
                ));
                log::debug!("Retry after error: {}", e);

                tokio::time::sleep(wait).await;
            }
            Err(e) => {
                task_ui.error(&format!(
                    "{} failed after {} retries: {}",
                    task.full_project_path,
                    max_retries,
                    e
                ));
                return TaskResult {
                    project_name: task.full_project_path.clone(),
                    branches: branches.to_vec(),
                    status: TaskStatus::Failed(format!("{}", e)),
                    duration: Duration::ZERO,
                    lfs_fetch_bytes: None,
                    lfs_push_bytes: None,
                    retries: attempt,
                    error: Some(format!("{}", e)),
                };
            }
        }
    }
}

/// 处理单个项目的完整迁移流程
///
/// 流程：
/// 1. 在 Gerrit 上创建子项目
/// 2. LFS fetch（从源 origin）
/// 3. LFS push（到 Gerrit）
/// 4. 首个分支：完整 git push（commit + tags + notes）
/// 5. 后续分支：仅 git push 分支引用
async fn process_project(
    task: &ProjectTask,
    branches: &[String],
    source_ref: &str,
    config: &Config,
    push_options: &PushOptions,
    task_ui: &TaskUi,
) -> Result<TaskResult> {
    let start = Instant::now();
    let is_dry_run = config.mode == Mode::DryRun;
    let project_name = &task.full_project_path;

    log::info!("Processing project: {}", project_name);
    log::info!("  Local path: {}", task.local_path.display());
    log::info!("  Target URL: {}", task.gerrit_base_url);
    log::info!("  Branches: {:?}", branches);
    log::info!("  Source ref: {}", source_ref);

    // ── 1. 创建 Gerrit 子项目 ──
    let target = gerrit::parse_ssh_url(&config.gerrit_url)?;
    log::info!("  Creating Gerrit project '{}' ...", project_name);
    task_ui.status("Creating Gerrit project");
    let _ = gerrit::create_project(&target, project_name, &task.parent_project, is_dry_run).await?;

    // ── 2. 解析源提交 ──
    // 检查本地是否有对应分支，有则用分支名，无则用 source_ref 解析为 commit
    let push_src = if git_ops::has_local_branch(&task.local_path, &branches[0]).await? {
        format!("refs/heads/{}", branches[0])
    } else if is_dry_run {
        source_ref.to_string()
    } else {
        git_ops::resolve_commit(&task.local_path, source_ref).await?
    };
    log::info!("  Push source resolved to: {}", push_src);

    // ── 3. LFS 处理 ──
    let mut lfs_fetch_bytes: Option<u64> = None;
    let mut lfs_push_bytes: Option<u64> = None;

    // 构建完整目标 URL（Gerrit 项目路径），LFS 和 git push 共用
    let full_target_url = format!("{}/{}", task.gerrit_base_url, task.full_project_path);

    if !is_dry_run {
        let has_lfs = git_ops::check_has_lfs(&task.local_path).await?;
        if has_lfs {
            log::info!("  Repository has LFS files, fetching from origin...");
            task_ui.status("LFS fetch from origin");

            let fetch_result = git_ops::lfs_fetch_all(&task.local_path, "origin").await?;
            lfs_fetch_bytes = fetch_result.bytes;
            log::info!(
                "  LFS fetch completed in {:.1}s",
                fetch_result.duration.as_secs_f64()
            );

            task_ui.status("LFS push to Gerrit");
            let push_result =
                git_ops::lfs_push_all(&task.local_path, &full_target_url).await?;
            lfs_push_bytes = push_result.bytes;
            log::info!(
                "  LFS push completed in {:.1}s",
                push_result.duration.as_secs_f64()
            );
        } else {
            log::info!("  No LFS files detected, skipping LFS operations");
            task_ui.status("Pushing to Gerrit (no LFS)");
        }
    } else {
        log::info!("  [DRY RUN] Would execute LFS fetch + push");
        task_ui.status("[DRY RUN] LFS fetch + push");
    }

    // ── 4. Git 推送（每个分支） ──

    for (i, branch) in branches.iter().enumerate() {
        if is_dry_run {
            // Dry-run 模式：仅打印将要执行的命令
            log::info!(
                "  [DRY RUN] git push --force -o skip-validation {} {}:refs/heads/{} refs/tags/* refs/notes/*",
                full_target_url, push_src, branch
            );
            continue;
        }

        if i == 0 {
            // 首个分支：完整推送（含 tags 和 notes）
            log::info!("  Pushing first branch '{}' (full push with tags/notes)...", branch);
            task_ui.status(&format!("Pushing branch '{}' (full + tags + notes)", branch));
            let push_result =
                git_ops::git_push(&task.local_path, &full_target_url, &push_src, branch, push_options)
                    .await?;
            log::info!(
                "  Branch '{}' pushed in {:.1}s",
                branch,
                push_result.duration.as_secs_f64()
            );
        } else {
            // 后续分支：仅推送分支引用（对象已在远端）
            log::info!("  Pushing additional branch '{}' (ref only)...", branch);
            task_ui.status(&format!("Pushing branch '{}' (ref only)", branch));
            let push_result = git_ops::git_push_ref_only(
                &task.local_path,
                &full_target_url,
                &push_src,
                branch,
                push_options,
            )
            .await?;
            log::info!(
                "  Branch '{}' pushed in {:.1}s",
                branch,
                push_result.duration.as_secs_f64()
            );
        }
    }

    let total_duration = start.elapsed();
    task_ui.status(&format!(
        "✓ Completed in {:.1}s",
        total_duration.as_secs_f64()
    ));
    log::info!(
        "✓ Project '{}' completed in {:.1}s",
        project_name,
        total_duration.as_secs_f64()
    );

    Ok(TaskResult {
        project_name: project_name.clone(),
        branches: branches.to_vec(),
        status: TaskStatus::Success,
        duration: total_duration,
        lfs_fetch_bytes,
        lfs_push_bytes,
        retries: 0,
        error: None,
    })
}
