//! Manifest XML 解析与修改模块
//!
//! 负责解析 repo 工具使用的 manifest XML 文件，
//! 提取其中的 `<project>` 元素（仓库列表）以及 `<remote>`、`<default>` 元数据。
//! 同时支持修改 manifest XML 中的 fetch、review、revision 属性。

use anyhow::{Context, Result};
use quick_xml::events::Event;
use quick_xml::Reader;
use regex::Regex;
use std::collections::HashSet;
use std::path::Path;

/// Manifest 中描述的一个项目（子仓库）
#[derive(Debug, Clone)]
pub struct ManifestProject {
    /// 项目名称（唯一标识，对应 Gerrit 中的仓库名）
    pub name: String,
    /// 项目在本地文件系统中的路径（若未指定则等于 name）
    pub path: String,
}

/// Manifest 的元数据（remote 和 default 元素）
#[derive(Debug, Clone)]
pub struct ManifestMeta {
    pub fetch_url: String,
    pub review_url: Option<String>,
    pub revision: String,
}

/// 解析 manifest XML 文件，提取所有项目（去重，按 name 去重）
pub fn parse_manifest(path: &Path) -> Result<Vec<ManifestProject>> {
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read manifest file: {}", path.display()))?;

    let mut reader = Reader::from_str(&content);
    reader.config_mut().trim_text(true);

    let mut projects = Vec::new();
    let mut seen = HashSet::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Empty(ref e)) | Ok(Event::Start(ref e)) => {
                if e.name().as_ref() == b"project" {
                    // 提取 name 属性（必填）
                    let name: String = e
                        .try_get_attribute("name")
                        .ok()
                        .flatten()
                        .map(|a| {
                            a.decode_and_unescape_value(reader.decoder())
                                .map(|cow| cow.into_owned())
                                .unwrap_or_default()
                        })
                        .unwrap_or_default();

                    if name.is_empty() {
                        continue;
                    }

                    // 去重：同名项目只保留第一个
                    if seen.contains(&name) {
                        continue;
                    }
                    seen.insert(name.clone());

                    // 提取 path 属性（可选，默认等于 name）
                    let path: String = e
                        .try_get_attribute("path")
                        .ok()
                        .flatten()
                        .map(|a| {
                            a.decode_and_unescape_value(reader.decoder())
                                .map(|cow| cow.into_owned())
                                .unwrap_or_else(|_| name.clone())
                        })
                        .unwrap_or_else(|| name.clone());

                    projects.push(ManifestProject { name, path });
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                anyhow::bail!(
                    "Error parsing manifest XML at position {}: {}",
                    reader.buffer_position(),
                    e
                );
            }
            _ => (),
        }
        buf.clear();
    }

    Ok(projects)
}

/// 提取 manifest XML 中的元数据：fetch、review、revision
pub fn extract_manifest_meta(path: &Path) -> Result<ManifestMeta> {
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read manifest file: {}", path.display()))?;

    let mut reader = Reader::from_str(&content);
    reader.config_mut().trim_text(true);

    let mut fetch_url = String::new();
    let mut review_url: Option<String> = None;
    let mut revision = String::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Empty(ref e)) | Ok(Event::Start(ref e)) => {
                let decoder = reader.decoder();
                let tag_name = e.name();
                if tag_name.as_ref() == b"remote" {
                    if fetch_url.is_empty() {
                        fetch_url = e
                            .try_get_attribute("fetch")
                            .ok()
                            .flatten()
                            .map(|a| {
                                a.decode_and_unescape_value(decoder.clone())
                                    .map(|cow| cow.into_owned())
                                    .unwrap_or_default()
                            })
                            .unwrap_or_default();
                    }
                    if review_url.is_none() {
                        review_url = e
                            .try_get_attribute("review")
                            .ok()
                            .flatten()
                            .map(|a| {
                                a.decode_and_unescape_value(decoder)
                                    .map(|cow| cow.into_owned())
                                    .unwrap_or_default()
                            });
                    }
                } else if tag_name.as_ref() == b"default" {
                    if revision.is_empty() {
                        revision = e
                            .try_get_attribute("revision")
                            .ok()
                            .flatten()
                            .map(|a| {
                                a.decode_and_unescape_value(reader.decoder())
                                    .map(|cow| cow.into_owned())
                                    .unwrap_or_default()
                            })
                            .unwrap_or_default();
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => (),
        }
        buf.clear();
    }

    Ok(ManifestMeta {
        fetch_url,
        review_url,
        revision,
    })
}

/// 修改 manifest XML 内容，更新 fetch、review 和 revision 属性
///
/// 使用正则表达式精确替换 `<remote>` 和 `<default>` 元素中的目标属性。
/// 如果 review 属性不存在，则在 `<remote>` 元素末尾添加。
/// 所有替换均限定在目标标签内，避免误改其他元素（如 `<project>`）的同名属性。
pub fn modify_manifest_xml(
    content: &str,
    fetch_url: &str,
    review_url: &str,
    revision: &str,
) -> String {
    let mut result = content.to_string();

    // 替换 <remote ...> 中的 fetch 和 review 属性
    if !fetch_url.is_empty() || !review_url.is_empty() {
        let re_remote_tag = Regex::new(r"<remote[^>]*>").unwrap();
        result = re_remote_tag
            .replace_all(&result, |caps: &regex::Captures| {
                let mut tag = caps[0].to_string();

                if !fetch_url.is_empty() {
                    let re_fetch = Regex::new(r#"fetch="[^"]*""#).unwrap();
                    if re_fetch.is_match(&tag) {
                        tag = re_fetch
                            .replace(&tag, format!(r#"fetch="{}""#, fetch_url))
                            .to_string();
                    }
                }

                if !review_url.is_empty() {
                    let re_review = Regex::new(r#"review="[^"]*""#).unwrap();
                    if re_review.is_match(&tag) {
                        tag = re_review
                            .replace(&tag, format!(r#"review="{}""#, review_url))
                            .to_string();
                    } else {
                        // review 属性不存在，在标签闭合前插入
                        let re_end = Regex::new(r"(\s*/?>)$").unwrap();
                        tag = re_end
                            .replace(&tag, format!(r#" review="{}"$1"#, review_url))
                            .to_string();
                    }
                }

                tag
            })
            .to_string();
    }

    // 替换 <default ...> 中的 revision 属性（限定在 <default> 标签内）
    if !revision.is_empty() {
        let re_default_tag = Regex::new(r"<default[^>]*>").unwrap();
        result = re_default_tag
            .replace_all(&result, |caps: &regex::Captures| {
                let tag = &caps[0];
                let re_rev = Regex::new(r#"revision="[^"]*""#).unwrap();
                if re_rev.is_match(tag) {
                    re_rev
                        .replace(tag, format!(r#"revision="{}""#, revision))
                        .to_string()
                } else {
                    tag.to_string()
                }
            })
            .to_string();
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_manifest() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<manifest>
  <remote name="origin" fetch="ssh://example.com:29418/" review="example.com:8080" />
  <default remote="origin" revision="main" />
  <project name="repo-a" path="repo-a" />
  <project name="repo-b" />
  <project name="repo-a" path="duplicate" />
</manifest>"#;

        let path = Path::new("/tmp/test_manifest.xml");
        std::fs::write(path, xml).unwrap();
        let projects = parse_manifest(path).unwrap();
        std::fs::remove_file(path).ok();

        assert_eq!(projects.len(), 2);
        assert_eq!(projects[0].name, "repo-a");
        assert_eq!(projects[0].path, "repo-a");
        assert_eq!(projects[1].name, "repo-b");
        assert_eq!(projects[1].path, "repo-b");
    }

    #[test]
    fn test_modify_manifest() {
        let xml = r#"<manifest>
  <remote name="origin" fetch="old_url" review="old_review" />
  <default remote="origin" revision="old_rev" />
</manifest>"#;

        let modified = modify_manifest_xml(xml, "new_fetch", "new_review", "new_rev");

        assert!(modified.contains(r#"fetch="new_fetch""#));
        assert!(modified.contains(r#"review="new_review""#));
        assert!(modified.contains(r#"revision="new_rev""#));
    }
}
