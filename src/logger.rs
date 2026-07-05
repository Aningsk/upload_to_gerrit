//! 日志与终端输出模块
//!
//! 使用 `fern` 搭建双通道日志：
//! - 文件通道：DEBUG 级别，带毫秒级时间戳，用于事后审查
//! - 终端通道：INFO 级别，带颜色，简洁明了
//!
//! 使用 `indicatif` 提供终端进度条。

use anyhow::Result;
use chrono::Local;
use fern::colors::{Color, ColoredLevelConfig};
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use log::LevelFilter;
use std::path::Path;
use std::sync::Arc;

/// 初始化日志系统
///
/// # Arguments
/// * `log_file` - 日志文件路径
/// * `verbose` - 是否启用 DEBUG 级别的终端输出
pub fn init_logger(log_file: &Path, verbose: bool) -> Result<()> {
    let colors = ColoredLevelConfig::new()
        .info(Color::Green)
        .warn(Color::Yellow)
        .error(Color::Red)
        .debug(Color::Blue);

    let terminal_level = if verbose {
        LevelFilter::Debug
    } else {
        LevelFilter::Info
    };

    fern::Dispatch::new()
        // ── 文件日志：完整详细，用于事后审查 ──
        .chain(
            fern::Dispatch::new()
                .format(|out, message, record| {
                    out.finish(format_args!(
                        "[{} {:5} {}] {}",
                        Local::now().format("%Y-%m-%d %H:%M:%S%.3f"),
                        record.level(),
                        record.target(),
                        message
                    ))
                })
                .level(LevelFilter::Debug)
                .chain(fern::log_file(log_file)?),
        )
        // ── 终端日志：简洁彩色，用于实时查看 ──
        .chain(
            fern::Dispatch::new()
                .format(move |out, message, record| {
                    out.finish(format_args!(
                        "[{}] {}",
                        colors.color(record.level()),
                        message
                    ))
                })
                .level(terminal_level)
                .chain(std::io::stdout()),
        )
        .apply()?;

    Ok(())
}

/// 创建终端进度条组
///
/// 返回：
/// - MultiProgress 管理器
/// - 主进度条（显示完成项目数）
/// - 状态文本条（显示当前处理的项目）
pub fn create_progress_bars(total: u64) -> (Arc<MultiProgress>, ProgressBar, ProgressBar) {
    let multi = Arc::new(MultiProgress::new());

    let main_pb = multi.add(ProgressBar::new(total));
    main_pb.set_style(
        ProgressStyle::default_bar()
            .template("{prefix} [{bar:40.cyan/blue}] {pos}/{len} ({eta})")
            .unwrap()
            .progress_chars("=> "),
    );
    main_pb.set_prefix("Projects");

    let status_pb = multi.add(ProgressBar::new_spinner());
    status_pb.set_style(
        ProgressStyle::default_spinner()
            .template("{spinner:.green} {msg}")
            .unwrap(),
    );
    status_pb.set_message("Initializing...");

    (multi, main_pb, status_pb)
}
