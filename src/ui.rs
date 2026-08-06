//! 终端进度条 UI 模块
//!
//! 提供类似 Yocto/Poky build 的终端显示：
//! - 主进度条：显示整体完成进度（X/Y 项目数 + ETA）
//! - 任务 spinner：每个并发槽位一个旋转指示器，显示当前处理的项目和阶段
//! - 内联错误/警告：通过 `MultiProgress::println()` 在进度条上方显示
//!
//! 架构：
//! - `TerminalUi` — 全局 UI 管理器（持有 `Arc<TerminalUiInner>`）
//! - `TaskUi` — 每个任务的句柄（实现 Drop 自动释放槽位）

use colored::Colorize;
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use std::sync::Mutex;
use std::time::Duration;

// ── 内部共享状态 ──

struct TerminalUiInner {
    multi: MultiProgress,
    main_pb: ProgressBar,
    spinners: Vec<ProgressBar>,
    free_slots: Mutex<Vec<usize>>,
}

// ── 全局 UI 管理器 ──

/// 终端 UI 管理器。
///
/// 在并发执行开始前创建，结束后调用 `finish()` 清理。
/// 内部使用 `Arc` 共享，可安全地在多任务间传递。
pub struct TerminalUi {
    inner: std::sync::Arc<TerminalUiInner>,
}

impl TerminalUi {
    /// 创建 UI，包含主进度条和 N 个任务槽位 spinner。
    ///
    /// # Arguments
    /// * `total` - 总项目数
    /// * `concurrency` - 最大并发数（决定 spinner 槽位数）
    /// * `initial_done` - 已完成数（用于 resume 模式，主进度条从此位置开始）
    pub fn new(total: u64, concurrency: usize, initial_done: u64) -> Self {
        let multi = MultiProgress::new();

        // ── 主进度条 ──
        let main_pb = multi.add(ProgressBar::new(total));
        main_pb.set_style(
            ProgressStyle::default_bar()
                .template("{prefix} [{bar:40.cyan/blue}] {pos}/{len} ({eta})")
                .unwrap()
                .progress_chars("=> "),
        );
        main_pb.set_prefix("Process");
        if initial_done > 0 {
            main_pb.set_position(initial_done);
        }

        // ── 任务槽位 spinner ──
        let mut spinners = Vec::with_capacity(concurrency);
        let spinner_style = ProgressStyle::default_spinner()
            .template("{spinner:.green}  {msg}")
            .unwrap();

        for _ in 0..concurrency {
            let pb = multi.add(ProgressBar::new_spinner());
            pb.set_style(spinner_style.clone());
            pb.set_message(String::new());
            spinners.push(pb);
        }

        let free_slots = Mutex::new((0..concurrency).collect::<Vec<_>>());

        Self {
            inner: std::sync::Arc::new(TerminalUiInner {
                multi,
                main_pb,
                spinners,
                free_slots,
            }),
        }
    }

    /// 获取一个任务槽位，返回 `TaskUi` 句柄。
    ///
    /// 将槽位的 spinner 消息设置为项目名（截断过长名称）。
    /// 调用者持有返回的 `TaskUi`，在其 Drop 时自动释放槽位。
    pub fn acquire(&self, task_name: &str) -> TaskUi {
        // 恢复被毒化的 Mutex：如果前一个任务 panic 导致锁毒化，
        // 通过 into_inner() 取出内部数据继续使用
        let slot_idx = self
            .inner
            .free_slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop()
            .expect("BUG: no free UI slots available (semaphore should prevent this)");

        let pb = &self.inner.spinners[slot_idx];
        pb.set_message(truncate_project_name(task_name));
        pb.enable_steady_tick(Duration::from_millis(120));

        TaskUi {
            inner: std::sync::Arc::clone(&self.inner),
            slot_idx,
        }
    }

    /// 在进度条上方打印信息。
    pub fn println_info(&self, msg: &str) {
        self.inner.multi.println(msg).ok();
    }

    /// 在进度条上方打印错误（红色粗体 `ERROR:` 前缀）。
    pub fn println_error(&self, msg: &str) {
        let formatted = format!("{} {}", "ERROR:".red().bold(), msg);
        self.inner.multi.println(formatted).ok();
    }

    /// 在进度条上方打印警告（黄色粗体 `WARNING:` 前缀）。
    pub fn println_warn(&self, msg: &str) {
        let formatted = format!("{} {}", "WARNING:".yellow().bold(), msg);
        self.inner.multi.println(formatted).ok();
    }

    /// 更新主进度条的前缀文本。
    pub fn set_main_message(&self, msg: &str) {
        self.inner.main_pb.set_prefix(msg.to_string());
    }

    /// 清理所有进度条（调用后终端恢复普通输出模式）。
    pub fn finish(&self) {
        for spinner in &self.inner.spinners {
            spinner.finish_and_clear();
        }
        self.inner.main_pb.finish_and_clear();
    }
}

// ── 单任务 UI 句柄 ──

/// 单个任务的 UI 句柄。
///
/// 提供 `status()` 更新 spinner 文本，`warn()`/`error()` 打印内联消息。
/// 实现 `Drop`：自动清空 spinner、归还槽位、推进主进度条。
pub struct TaskUi {
    inner: std::sync::Arc<TerminalUiInner>,
    slot_idx: usize,
}

impl TaskUi {
    /// 更新任务状态文本（终端 spinner + 文件日志）。
    ///
    /// 文件日志使用 `log::info!` 写入（fern 只输出到文件）。
    pub fn status(&self, message: &str) {
        self.inner.spinners[self.slot_idx].set_message(message.to_string());
        log::info!("{}", message);
    }

    /// 打印警告到终端（进度条上方）+ 文件日志。
    pub fn warn(&self, message: &str) {
        let formatted = format!("{} {}", "WARNING:".yellow().bold(), message);
        self.inner.multi.println(formatted).ok();
        log::warn!("{}", message);
    }

    /// 打印错误到终端（进度条上方）+ 文件日志。
    pub fn error(&self, message: &str) {
        let formatted = format!("{} {}", "ERROR:".red().bold(), message);
        self.inner.multi.println(formatted).ok();
        log::error!("{}", message);
    }
}

impl Drop for TaskUi {
    fn drop(&mut self) {
        // spinner 清理操作不应 panic，但以防万一用 let _ 吞掉
        let _ = self.inner.spinners[self.slot_idx].set_message(String::new());
        self.inner.spinners[self.slot_idx].disable_steady_tick();
        // 归还槽位（使用 into_inner 恢复毒化的 Mutex，确保不会因
        // PoisonError 导致 slot 泄漏）
        self.inner
            .free_slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(self.slot_idx);
        // 推进主进度条
        self.inner.main_pb.inc(1);
    }
}

// ── 辅助函数 ──

/// 截断过长的项目名（> 32 字符时保留前 30 字符 + ".."），保证 spinner 行宽可控。
/// 使用字符计数而非字节切片，确保多字节 UTF-8 字符不会导致 panic。
fn truncate_project_name(name: &str) -> String {
    let char_count = name.chars().count();
    if char_count > 32 {
        let truncated: String = name.chars().take(30).collect();
        format!("{}..", truncated)
    } else {
        name.to_string()
    }
}
