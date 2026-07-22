//! 日志模块
//!
//! 使用 `fern` 配置文件日志：
//! - DEBUG 级别，带毫秒级时间戳，用于事后审查
//! - 终端输出由 `ui` 模块的 `TerminalUi` 负责（进度条 + 内联消息）

use anyhow::Result;
use chrono::Local;
use log::LevelFilter;
use std::path::{Path, PathBuf};

/// 解析日志文件路径：若文件已存在，则在文件名中插入时间戳以避免覆盖。
///
/// 例如 `upload.log` 已存在时返回 `upload_20260709_132759.log`
pub fn resolve_log_path(log_file: &Path) -> PathBuf {
    if !log_file.exists() {
        return log_file.to_path_buf();
    }

    let timestamp = Local::now().format("%Y%m%d_%H%M%S").to_string();

    match (log_file.file_stem(), log_file.extension()) {
        (Some(stem), Some(ext)) => {
            let parent = log_file.parent().unwrap_or_else(|| Path::new("."));
            parent.join(format!(
                "{}_{}.{}",
                stem.to_string_lossy(),
                timestamp,
                ext.to_string_lossy()
            ))
        }
        _ => {
            // 无扩展名，直接追加时间戳
            PathBuf::from(format!("{}_{}", log_file.display(), timestamp))
        }
    }
}

/// 初始化文件日志系统
///
/// 日志仅写入文件，不输出到终端（终端输出由 `TerminalUi` 负责）。
///
/// # Arguments
/// * `log_file` - 日志文件路径
pub fn init_logger(log_file: &Path) -> Result<()> {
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
        .chain(fern::log_file(log_file)?)
        .apply()?;

    Ok(())
}
