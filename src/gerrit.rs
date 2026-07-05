//! Gerrit SSH 操作模块
//!
//! 负责解析 SSH URL 并通过 SSH 调用 Gerrit 的 `create-project` 命令。
//! 包括创建父项目和子项目（仓库）。

use anyhow::{Context, Result};
use std::process::Output;
use tokio::process::Command;

/// 解析 SSH URL 的三个组成部分：用户名、主机、端口
///
/// URL 格式：`ssh://user@host:port`（端口可选，默认 29418）
#[derive(Debug, Clone)]
pub struct SshTarget {
    pub user: String,
    pub host: String,
    pub port: u16,
}

/// 解析 Gerrit SSH URL
pub fn parse_ssh_url(url: &str) -> Result<SshTarget> {
    let without_prefix = url
        .strip_prefix("ssh://")
        .context("Invalid SSH URL: must start with 'ssh://'")?;

    let (user_part, rest) = without_prefix
        .split_once('@')
        .context("Invalid SSH URL: missing '@' separator")?;

    let (host, port) = if let Some((h, p)) = rest.split_once(':') {
        (h.to_string(), p.parse::<u16>().context("Invalid port number")?)
    } else {
        (rest.to_string(), 29418u16) // Gerrit 默认 SSH 端口
    };

    Ok(SshTarget {
        user: user_part.to_string(),
        host,
        port,
    })
}

/// 通过 SSH 在 Gerrit 上创建一个项目
///
/// 实际执行的命令：
/// `ssh -n -p <port> <user>@<host> gerrit create-project '<name>' --parent <parent>`
///
/// 注意：项目已存在时 Gerrit 返回错误，但我们将其视为成功（幂等性）
pub async fn create_project(
    target: &SshTarget,
    project_name: &str,
    parent: &str,
    dry_run: bool,
) -> Result<String> {
    let ssh_cmd = format!(
        "ssh -n -p {} {}@{} gerrit create-project '{}' --parent {}",
        target.port, target.user, target.host, project_name, parent
    );

    if dry_run {
        return Ok(format!("[DRY RUN] {}", ssh_cmd));
    }

    let output: Output = Command::new("ssh")
        .arg("-n")
        .arg("-p")
        .arg(target.port.to_string())
        .arg(format!("{}@{}", target.user, target.host))
        .arg("gerrit")
        .arg("create-project")
        .arg(project_name)
        .arg("--parent")
        .arg(parent)
        .output()
        .await
        .with_context(|| format!("Failed to execute SSH command for project '{}'", project_name))?;

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();

    // Gerrit create-project 在项目已存在时返回非零退出码，但这不影响流程
    if !output.status.success() {
        // 检查是否是 "already exists" 错误——这不算失败
        if stderr.contains("already exists") || stdout.contains("already exists") {
            log::info!("Project '{}' already exists on Gerrit", project_name);
            return Ok(format!("{} (already exists)", stdout.trim()));
        }
        // 其他错误需要报告
        log::warn!(
            "SSH command exited with non-zero status for '{}': {}",
            project_name,
            stderr.trim()
        );
    }

    Ok(format!("{}{}", stdout.trim(), stderr.trim()))
}

/// 创建一个空项目（无父项目），用于父项目本身
pub async fn create_root_project(
    target: &SshTarget,
    project_name: &str,
    dry_run: bool,
) -> Result<String> {
    let ssh_cmd = format!(
        "ssh -n -p {} {}@{} gerrit create-project '{}'",
        target.port, target.user, target.host, project_name
    );

    if dry_run {
        return Ok(format!("[DRY RUN] {}", ssh_cmd));
    }

    let output: Output = Command::new("ssh")
        .arg("-n")
        .arg("-p")
        .arg(target.port.to_string())
        .arg(format!("{}@{}", target.user, target.host))
        .arg("gerrit")
        .arg("create-project")
        .arg(project_name)
        .output()
        .await
        .with_context(|| {
            format!(
                "Failed to execute SSH command for root project '{}'",
                project_name
            )
        })?;

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();

    if !output.status.success() {
        if stderr.contains("already exists") || stdout.contains("already exists") {
            log::info!("Root project '{}' already exists on Gerrit", project_name);
            return Ok(format!("{} (already exists)", stdout.trim()));
        }
        log::warn!(
            "SSH command for root project '{}': {}",
            project_name,
            stderr.trim()
        );
    }

    Ok(format!("{}{}", stdout.trim(), stderr.trim()))
}
