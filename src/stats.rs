//! 统计收集与汇总报告模块
//!
//! 收集所有任务的执行结果，生成汇总统计信息，
//! 包括成功/失败/跳过的项目数、LFS 传输量、总耗时等。

use chrono::Local;
use colored::Colorize;
use std::time::Duration;

/// 单个任务的状态
#[derive(Debug, Clone)]
pub enum TaskStatus {
    Success,
    Failed(String),
    Skipped(String),
}

impl TaskStatus {
    pub fn is_success(&self) -> bool {
        matches!(self, TaskStatus::Success)
    }
}

/// 单个项目任务的完整结果
#[derive(Debug, Clone)]
pub struct TaskResult {
    /// 项目完整路径（parent/name）
    pub project_name: String,
    /// 处理的分支列表
    pub branches: Vec<String>,
    /// 执行状态
    pub status: TaskStatus,
    /// 总耗时
    pub duration: Duration,
    /// LFS 拉取的字节数
    pub lfs_fetch_bytes: Option<u64>,
    /// LFS 推送的字节数
    pub lfs_push_bytes: Option<u64>,
    /// 重试次数
    pub retries: u32,
    /// 错误信息（仅在失败时有值）
    pub error: Option<String>,
}

/// 汇总报告
#[derive(Debug)]
pub struct SummaryReport {
    /// 总项目数
    pub total: usize,
    /// 成功数
    pub success: usize,
    /// 失败数
    pub failed: usize,
    /// 跳过数
    pub skipped: usize,
    /// 总耗时
    pub total_duration: Duration,
    /// LFS 拉取总字节数
    pub total_lfs_fetch_bytes: u64,
    /// LFS 推送总字节数
    pub total_lfs_push_bytes: u64,
    /// 失败项目详情
    pub failed_projects: Vec<(String, String)>,
}

/// 根据任务结果列表生成汇总报告
pub fn build_summary(results: &[TaskResult], total_duration: Duration) -> SummaryReport {
    let total = results.len();
    let success = results.iter().filter(|r| r.status.is_success()).count();
    let failed = results
        .iter()
        .filter(|r| matches!(r.status, TaskStatus::Failed(_)))
        .count();
    let skipped = results
        .iter()
        .filter(|r| matches!(r.status, TaskStatus::Skipped(_)))
        .count();

    let total_lfs_fetch_bytes: u64 = results.iter().filter_map(|r| r.lfs_fetch_bytes).sum();
    let total_lfs_push_bytes: u64 = results.iter().filter_map(|r| r.lfs_push_bytes).sum();

    let failed_projects: Vec<(String, String)> = results
        .iter()
        .filter_map(|r| {
            if let TaskStatus::Failed(ref err) = r.status {
                Some((r.project_name.clone(), err.clone()))
            } else {
                None
            }
        })
        .collect();

    SummaryReport {
        total,
        success,
        failed,
        skipped,
        total_duration,
        total_lfs_fetch_bytes,
        total_lfs_push_bytes,
        failed_projects,
    }
}

/// 格式化字节数为人类可读的字符串
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit_idx = 0;

    while size >= 1024.0 && unit_idx < UNITS.len() - 1 {
        size /= 1024.0;
        unit_idx += 1;
    }

    if unit_idx == 0 {
        format!("{} {}", bytes, UNITS[unit_idx])
    } else {
        format!("{:.2} {}", size, UNITS[unit_idx])
    }
}

/// 格式化时间段为人类可读的字符串
pub fn format_duration(d: Duration) -> String {
    let total_secs = d.as_secs();
    let hours = total_secs / 3600;
    let minutes = (total_secs % 3600) / 60;
    let seconds = total_secs % 60;
    let millis = d.subsec_millis();

    if hours > 0 {
        format!("{}h {}m {}s", hours, minutes, seconds)
    } else if minutes > 0 {
        format!("{}m {}s {}ms", minutes, seconds, millis)
    } else if seconds > 0 {
        format!("{}s {}ms", seconds, millis)
    } else {
        format!("{}ms", millis)
    }
}

/// 打印汇总报告到终端和日志
pub fn print_summary(report: &SummaryReport) {
    // 辅助宏：同时写入终端（println!）和文件（log::info!）
    macro_rules! out {
        ($($arg:tt)*) => {
            println!($($arg)*);
            log::info!($($arg)*);
        };
    }

    out!("╔══════════════════════════════════════════╗");
    out!("║        Migration Summary Report          ║");
    out!("╚══════════════════════════════════════════╝");
    out!("  Completed at: {}", Local::now().format("%Y-%m-%d %H:%M:%S"));
    out!("  Total duration: {}", format_duration(report.total_duration));
    out!("  ─────────────────────────────────────────");

    let total = report.total;
    let success_pct = if total > 0 {
        (report.success as f64 / total as f64) * 100.0
    } else {
        0.0
    };

    out!("  Total projects:  {}", total);
    out!(
        "  Successful:      {} ({:.1}%)",
        report.success,
        success_pct
    );
    out!("  Failed:          {}", report.failed);
    out!("  Skipped:         {}", report.skipped);

    if report.total_lfs_fetch_bytes > 0 {
        out!(
            "  LFS fetched:     {}",
            format_bytes(report.total_lfs_fetch_bytes)
        );
    }
    if report.total_lfs_push_bytes > 0 {
        out!(
            "  LFS pushed:      {}",
            format_bytes(report.total_lfs_push_bytes)
        );
    }

    if !report.failed_projects.is_empty() {
        out!("  ─────────────────────────────────────────");
        eprintln!("{}", "  Failed projects:".red().bold());
        log::warn!("  Failed projects:");
        for (name, err) in &report.failed_projects {
            let line = format!("    - {}: {}", name, err);
            eprintln!("{}", line.red());
            log::warn!("    - {}: {}", name, err);
        }
    }

    out!("╚══════════════════════════════════════════╝");
}
