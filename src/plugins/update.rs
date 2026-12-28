//! 内置插件（CitlaliIsland）的 GitHub Release 更新检查与自动下载安装。
//!
//! 发布包可同时提供插件 DLL 与清单（`plugin.json` / `plugins.json`，或 zip 内包含），
//! 清单会安装到 `{data_dir}/plugins/<id>/plugin.json`，下次启动工具箱时自动生效，
//! 因此插件新增设置项只需发布新的插件版本，无需更新工具箱。

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ureq::ResponseExt as _;

use crate::plugins::PluginManifest;

const ISLAND_REPO: &str = "yhc0501/CitlaliIsland";
const INSTALL_FILE: &str = "install.json";

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    /// 发布版本号（去掉前缀 v）
    pub version: String,
    /// Git 标签，例如 `v7.3.1`
    pub tag: String,
    /// 发布页面地址
    pub page_url: String,
    /// 选中的插件文件资产名
    pub asset_name: Option<String>,
    /// 插件文件下载地址
    pub download_url: Option<String>,
    /// 随发布包提供的插件清单资产（`plugin.json` / `plugins.json` 等）
    pub manifest_assets: Vec<(String, String)>,
    pub notes: String,
}

impl ReleaseInfo {
    pub fn has_manifest(&self) -> bool {
        !self.manifest_assets.is_empty()
    }
}

#[derive(Debug, Clone)]
pub enum CheckOutcome {
    UpToDate { latest: String },
    Available(ReleaseInfo),
    /// 仓库尚未发布任何版本
    NoRelease,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct InstalledIsland {
    version: String,
    file: String,
    /// 上一次由更新器写入的插件清单 ID，用于在清单被移除时清理旧文件
    #[serde(default)]
    manifests: Vec<String>,
}

const ISLAND_RELEASES_BASE: &str = "https://github.com/yhc0501/CitlaliIsland/releases";

fn agent() -> ureq::Agent {
    let config = ureq::config::Config::builder()
        .timeout_global(Some(Duration::from_secs(60)))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build();
    config.new_agent()
}

/// 选出插件 DLL 下载资产：优先 `CitlaliIsland*.dll`，其次包含 Citlali 的 zip。
fn pick_plugin_asset(assets: &[(String, String)]) -> Option<(String, String)> {
    for (name, url) in assets {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".dll") && lower.contains("citlaliisland") {
            return Some((name.clone(), url.clone()));
        }
    }
    for (name, url) in assets {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".zip") && lower.contains("citlali") {
            return Some((name.clone(), url.clone()));
        }
    }
    assets
        .iter()
        .find(|(name, _)| name.to_ascii_lowercase().ends_with(".zip"))
        .cloned()
}

/// 选出随发布包分发的插件清单资产。
fn pick_manifest_assets(assets: &[(String, String)]) -> Vec<(String, String)> {
    assets
        .iter()
        .filter(|(name, _)| {
            let lower = name.to_ascii_lowercase();
            lower.ends_with(".json")
                && (lower == "plugin.json"
                    || lower == "plugins.json"
                    || lower == "manifests.json"
                    || lower.contains("plugin"))
        })
        .cloned()
        .collect()
}

/// 解析插件清单包：支持单个清单、清单数组，或 `{"plugins": [...]}` 包装格式。
fn parse_manifest_bundle(text: &str) -> Result<Vec<PluginManifest>> {
    let value: Value = serde_json::from_str(text).context("插件清单不是有效的 JSON")?;
    if let Some(array) = value.as_array() {
        let mut manifests = Vec::new();
        for item in array {
            manifests.push(
                serde_json::from_value::<PluginManifest>(item.clone())
                    .context("插件清单数组项格式错误")?,
            );
        }
        return Ok(manifests);
    }
    if let Some(items) = value.get("plugins").and_then(Value::as_array) {
        let mut manifests = Vec::new();
        for item in items {
            manifests.push(
                serde_json::from_value::<PluginManifest>(item.clone())
                    .context("plugins 清单项格式错误")?,
            );
        }
        return Ok(manifests);
    }
    let manifest: PluginManifest =
        serde_json::from_value(value).context("插件清单格式错误")?;
    Ok(vec![manifest])
}

pub fn island_install_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("plugins").join("island")
}

fn plugin_manifest_path(data_dir: &Path, plugin_id: &str) -> PathBuf {
    data_dir
        .join("plugins")
        .join(safe_plugin_id(plugin_id))
        .join("plugin.json")
}

fn safe_plugin_id(id: &str) -> String {
    id.trim()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '-')
        .collect()
}

/// 已下载安装的插件版本与 DLL 路径；没有或文件缺失时返回 None。
pub fn installed_island(data_dir: &Path) -> Option<(String, PathBuf)> {
    let dir = island_install_dir(data_dir);
    let text = fs::read_to_string(dir.join(INSTALL_FILE)).ok()?;
    let info: InstalledIsland = serde_json::from_str(&text).ok()?;
    if info.version.trim().is_empty() || info.file.trim().is_empty() {
        return None;
    }
    let path = dir.join(&info.file);
    if path.is_file() {
        Some((info.version, path))
    } else {
        None
    }
}

/// 当前生效的插件版本：优先已下载安装的版本，否则使用内置版本。
pub fn installed_island_version(data_dir: &Path) -> String {
    installed_island(data_dir)
        .map(|(version, _)| version)
        .unwrap_or_else(|| crate::assets::ISLAND_VERSION.to_owned())
}

/// 解析最新正式版标签：跟随 Releases 的 `/latest` 重定向，避免 GitHub API 匿名限流。
fn latest_release_tag() -> Result<Option<String>> {
    let response = agent()
        .get(&format!("{ISLAND_RELEASES_BASE}/latest"))
        .header("User-Agent", "CitlaliToolbox")
        .call();
    let response = match response {
        Ok(response) => response,
        Err(ureq::Error::StatusCode(404)) => return Ok(None),
        Err(error) => return Err(anyhow!("无法连接到 GitHub: {error}")),
    };
    let final_url = response.get_uri().to_string();
    let tag = final_url
        .split("/releases/tag/")
        .nth(1)
        .and_then(|rest| rest.split(['?', '#']).next())
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(str::to_owned);
    Ok(tag)
}

/// 读取发布页的附件列表（HTML 片段），不经过 GitHub API。
fn fetch_release_assets(tag: &str) -> Result<Vec<(String, String)>> {
    let url = format!("{ISLAND_RELEASES_BASE}/expanded_assets/{tag}");
    let mut response = agent()
        .get(&url)
        .header("User-Agent", "CitlaliToolbox")
        .call()
        .map_err(|error| anyhow!("无法连接到 GitHub: {error}"))?;
    let html = response
        .body_mut()
        .read_to_string()
        .map_err(|error| anyhow!("读取响应失败: {error}"))?;
    Ok(parse_release_assets(&html, tag))
}

fn parse_release_assets(html: &str, tag: &str) -> Vec<(String, String)> {
    let marker = format!("/{ISLAND_REPO}/releases/download/{tag}/");
    let mut assets: Vec<(String, String)> = Vec::new();
    let mut rest = html;
    while let Some(position) = rest.find(&marker) {
        rest = &rest[position + marker.len()..];
        let end = rest
            .find(|ch: char| {
                ch == '"' || ch == '\'' || ch == '<' || ch == '&' || ch.is_whitespace()
            })
            .unwrap_or(rest.len());
        let encoded = &rest[..end];
        if encoded.is_empty() {
            continue;
        }
        let name = percent_decode(encoded);
        if assets.iter().any(|(existing, _)| existing == &name) {
            continue;
        }
        let url = format!("https://github.com/{ISLAND_REPO}/releases/download/{tag}/{encoded}");
        assets.push((name, url));
    }
    assets
}

/// 从 Release Atom 订阅中读取对应标签的更新说明（不经过 GitHub API）。
fn fetch_release_notes(tag: &str) -> String {
    let fetch = || -> Result<String> {
        let mut response = agent()
            .get(&format!("https://github.com/{ISLAND_REPO}/releases.atom"))
            .header("User-Agent", "CitlaliToolbox")
            .call()
            .map_err(|error| anyhow!("无法连接到 GitHub: {error}"))?;
        let xml = response
            .body_mut()
            .read_to_string()
            .map_err(|error| anyhow!("读取响应失败: {error}"))?;
        Ok(parse_release_notes(&xml, tag))
    };
    fetch().unwrap_or_default()
}

fn parse_release_notes(xml: &str, tag: &str) -> String {
    let link = format!("/releases/tag/{tag}\"");
    let open = "<content type=\"html\">";
    for entry in xml.split("<entry>").skip(1) {
        let entry = entry.split("</entry>").next().unwrap_or(entry);
        if !entry.contains(&link) {
            continue;
        }
        let Some(start) = entry.find(open).map(|index| index + open.len()) else {
            continue;
        };
        let Some(end) = entry[start..].find("</content>") else {
            continue;
        };
        let html = unescape_html(&entry[start..start + end]);
        return html_to_text(&html);
    }
    String::new()
}

fn html_to_text(html: &str) -> String {
    let mut out = String::new();
    let mut chars = html.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '<' {
            out.push(ch);
            continue;
        }
        let mut tag = String::new();
        for next in chars.by_ref() {
            if next == '>' {
                break;
            }
            tag.push(next);
        }
        let closing = tag.trim_start().starts_with('/');
        let name = tag
            .trim_start_matches('/')
            .trim()
            .split(|ch: char| ch.is_whitespace() || ch == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        match name.as_str() {
            "li" if !closing => {
                push_line_break(&mut out);
                out.push_str("- ");
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" if !closing => {
                push_blank_line(&mut out);
                out.push_str("## ");
            }
            "br" | "p" | "div" | "li" | "ul" | "ol" | "h1" | "h2" | "h3" | "h4" | "h5"
            | "h6" | "blockquote" | "pre" => push_line_break(&mut out),
            _ => {}
        }
    }
    collapse_lines(&unescape_html(&out))
}

fn push_line_break(out: &mut String) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

fn push_blank_line(out: &mut String) {
    push_line_break(out);
    if !out.is_empty() && !out.ends_with("\n\n") {
        out.push('\n');
    }
}

fn collapse_lines(input: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            let previous = lines.last().copied().unwrap_or("");
            if !previous.is_empty() && !previous.starts_with("- ") {
                lines.push("");
            }
        } else {
            lines.push(trimmed);
        }
    }
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn unescape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(position) = rest.find('&') {
        out.push_str(&rest[..position]);
        rest = &rest[position..];
        let Some(end) = rest.find(';') else {
            out.push_str(rest);
            return out;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" | "#x27" => Some('\''),
            "nbsp" => Some(' '),
            "amp" => Some('&'),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16).ok().and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => {
                entity[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        if let Some(ch) = decoded {
            out.push(ch);
            rest = &rest[end + 1..];
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let Ok(value) = u8::from_str_radix(&input[index + 1..index + 3], 16) {
                out.push(value);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 检查 CitlaliIsland 最新发布版本。
pub fn check_island(installed: &str) -> Result<CheckOutcome> {
    let Some(tag) = latest_release_tag()? else {
        return Ok(CheckOutcome::NoRelease);
    };
    let version = tag.trim_start_matches(['v', 'V']).to_owned();
    let page_url = format!("{ISLAND_RELEASES_BASE}/tag/{tag}");

    if !crate::update::is_newer(installed, &version) {
        return Ok(CheckOutcome::UpToDate { latest: version });
    }

    let assets = fetch_release_assets(&tag)?;
    let (asset_name, download_url) = match pick_plugin_asset(&assets) {
        Some((name, url)) => (Some(name), Some(url)),
        None => (None, None),
    };
    let manifest_assets = pick_manifest_assets(&assets);
    let notes = fetch_release_notes(&tag);

    Ok(CheckOutcome::Available(ReleaseInfo {
        version,
        tag,
        page_url,
        asset_name,
        download_url,
        manifest_assets,
        notes,
    }))
}

/// 从 zip 中同时提取插件 DLL 与可能包含的插件清单。
fn extract_from_zip(bytes: &[u8]) -> Result<(Vec<u8>, Vec<PluginManifest>)> {
    let reader = std::io::Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(reader).context("无法读取插件压缩包")?;
    let mut dll: Option<Vec<u8>> = None;
    let mut manifests = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .context("读取压缩包条目失败")?;
        let name = entry.name().to_ascii_lowercase();
        if dll.is_none() && name.ends_with(".dll") && name.contains("citlaliisland") {
            let mut buffer = Vec::new();
            std::io::copy(&mut entry, &mut buffer).context("解压插件 DLL 失败")?;
            dll = Some(buffer);
        } else if name.ends_with(".json") {
            let mut text = String::new();
            let mut limited = (&mut entry).take(1024 * 1024);
            if limited.read_to_string(&mut text).is_ok() {
                if let Ok(parsed) = parse_manifest_bundle(&text) {
                    manifests.extend(parsed);
                }
            }
        }
    }
    let dll = dll.ok_or_else(|| anyhow!("压缩包中未找到 CitlaliIsland DLL"))?;
    Ok((dll, manifests))
}

fn safe_version(input: &str) -> String {
    let cleaned: String = input
        .trim()
        .trim_start_matches(['v', 'V'])
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '.' || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "latest".to_owned()
    } else {
        cleaned
    }
}

fn download_bytes(url: &str) -> Result<Vec<u8>> {
    let mut response = agent()
        .get(url)
        .header("User-Agent", "CitlaliToolbox")
        .call()
        .map_err(|error| anyhow!("下载插件失败: {error}"))?;
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .read_to_end(&mut bytes)
        .map_err(|error| anyhow!("读取下载内容失败: {error}"))?;
    Ok(bytes)
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("创建目录失败: {}", parent.display()))?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes).with_context(|| format!("写入 {} 失败", tmp.display()))?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).with_context(|| format!("保存 {} 失败", path.display()))?;
    Ok(())
}

/// 下载并安装指定发布版本的插件 DLL 与随附清单，返回安装后的 DLL 路径。
pub fn download_and_install(data_dir: &Path, release: &ReleaseInfo) -> Result<PathBuf> {
    let url = release
        .download_url
        .clone()
        .ok_or_else(|| anyhow!("该版本未提供可下载的插件文件"))?;
    let bytes = download_bytes(&url)?;

    let is_zip = release
        .asset_name
        .as_deref()
        .map(|name| name.to_ascii_lowercase().ends_with(".zip"))
        .unwrap_or(false);
    let (dll_bytes, mut manifests) = if is_zip {
        extract_from_zip(&bytes)?
    } else {
        (bytes, Vec::new())
    };
    if dll_bytes.len() < 2 || &dll_bytes[..2] != b"MZ" {
        bail!("下载的文件不是有效的 DLL");
    }

    // 下载随发布包提供的独立清单资产并解析校验（解析失败则不写入，保持旧清单）
    for (_, manifest_url) in &release.manifest_assets {
        let manifest_bytes = download_bytes(manifest_url)?;
        let text = String::from_utf8(manifest_bytes)
            .context("插件清单不是有效的 UTF-8 文本")?;
        let parsed = parse_manifest_bundle(&text)?;
        manifests.extend(parsed);
    }

    // 校验并收集清单：按 id 去重，只接受可安全作为目录名的 id
    let mut manifest_map: BTreeMap<String, PluginManifest> = BTreeMap::new();
    for manifest in manifests {
        let safe_id = safe_plugin_id(&manifest.id);
        if safe_id.is_empty() || safe_id != manifest.id {
            bail!("插件清单包含无效的插件 ID: {}", manifest.id);
        }
        manifest_map.insert(manifest.id.clone(), manifest);
    }

    let dir = island_install_dir(data_dir);
    fs::create_dir_all(&dir).with_context(|| format!("创建插件目录失败: {}", dir.display()))?;
    let file_name = format!("CitlaliIsland_{}.dll", safe_version(&release.version));
    let target = dir.join(&file_name);
    atomic_write(&target, &dll_bytes)?;

    // 清理旧版本插件文件，只保留当前版本
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name != file_name.to_ascii_lowercase()
                && name.starts_with("citlaliisland_")
                && name.ends_with(".dll")
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    // 写入插件自带的清单，下次启动工具箱时按新清单渲染界面
    let previous = fs::read_to_string(dir.join(INSTALL_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<InstalledIsland>(&text).ok())
        .map(|info| info.manifests)
        .unwrap_or_default();
    for (plugin_id, manifest) in &manifest_map {
        let text = serde_json::to_string_pretty(manifest)?;
        atomic_write(
            &plugin_manifest_path(data_dir, plugin_id),
            text.as_bytes(),
        )?;
    }
    // 完整清单包中已移除的插件，清理上次安装的覆盖清单，回退到内置兜底
    if !manifest_map.is_empty() {
        for old_id in &previous {
            if !manifest_map.contains_key(old_id) {
                let path = plugin_manifest_path(data_dir, old_id);
                if path.exists() {
                    let _ = fs::remove_file(path);
                }
            }
        }
    }

    let installed = InstalledIsland {
        version: release.version.clone(),
        file: file_name,
        manifests: if manifest_map.is_empty() {
            previous
        } else {
            manifest_map.keys().cloned().collect()
        },
    };
    let text = serde_json::to_string_pretty(&installed)?;
    atomic_write(&dir.join(INSTALL_FILE), text.as_bytes())?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_plugin_asset() {
        let assets = vec![
            ("README.md".to_owned(), "https://example.com/readme".to_owned()),
            (
                "CitlaliIsland_7.3.1.dll".to_owned(),
                "https://example.com/island.dll".to_owned(),
            ),
            (
                "plugins.json".to_owned(),
                "https://example.com/plugins.json".to_owned(),
            ),
            ("source.zip".to_owned(), "https://example.com/src.zip".to_owned()),
        ];
        let picked = pick_plugin_asset(&assets).unwrap();
        assert_eq!(picked.0, "CitlaliIsland_7.3.1.dll");
        let manifests = pick_manifest_assets(&assets);
        assert_eq!(manifests.len(), 1);
        assert_eq!(manifests[0].0, "plugins.json");

        let zip_only = vec![(
            "CitlaliIsland-7.3.1.zip".to_owned(),
            "https://example.com/island.zip".to_owned(),
        )];
        assert_eq!(pick_plugin_asset(&zip_only).unwrap().0, "CitlaliIsland-7.3.1.zip");
        assert!(pick_plugin_asset(&[]).is_none());
    }

    #[test]
    fn parses_manifest_bundles() {
        let single = parse_manifest_bundle(r#"{"id":"island","name":"游戏增强"}"#).unwrap();
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].id, "island");

        let wrapped = parse_manifest_bundle(
            r#"{"plugins":[{"id":"island","name":"增强"},{"id":"autopickup","name":"拾取"}]}"#,
        )
        .unwrap();
        assert_eq!(wrapped.len(), 2);

        let array =
            parse_manifest_bundle(r#"[{"id":"island","name":"增强"},{"id":"autopickup","name":"拾取"}]"#)
                .unwrap();
        assert_eq!(array.len(), 2);
        assert!(parse_manifest_bundle("<html>not json</html>").is_err());
    }

    #[test]
    fn sanitizes_version_and_plugin_id() {
        assert_eq!(safe_version("v7.3.1"), "7.3.1");
        assert_eq!(safe_version("7.3.1/beta"), "7.3.1_beta");
        assert_eq!(safe_version(""), "latest");
        assert_eq!(safe_plugin_id("island"), "island");
        assert_eq!(safe_plugin_id("../evil"), "evil");
    }

    #[test]
    fn parses_assets_from_release_page() {
        let html = r#"
            <a href="/yhc0501/CitlaliIsland/releases/download/v0.1.0/CitlaliIsland_0.1.0.dll">dll</a>
            <a href="/other/repo/releases/download/v0.1.0/other.dll">other</a>
            <a href="/yhc0501/CitlaliIsland/releases/download/v0.1.0/plugins.json">manifest</a>
            <a href="/yhc0501/CitlaliIsland/releases/download/v0.1.0/CitlaliIsland_0.1.0.dll">dup</a>
        "#;
        let assets = parse_release_assets(html, "v0.1.0");
        assert_eq!(assets.len(), 2);
        assert_eq!(assets[0].0, "CitlaliIsland_0.1.0.dll");
        assert_eq!(
            assets[0].1,
            "https://github.com/yhc0501/CitlaliIsland/releases/download/v0.1.0/CitlaliIsland_0.1.0.dll"
        );
        assert_eq!(assets[1].0, "plugins.json");
    }

    #[test]
    fn parses_notes_from_atom_feed() {
        let xml = r#"
            <entry>
              <link rel="alternate" type="text/html" href="https://github.com/yhc0501/CitlaliIsland/releases/tag/v0.0.9"/>
              <content type="html">&lt;h2&gt;旧版本&lt;/h2&gt;</content>
            </entry>
            <entry>
              <link rel="alternate" type="text/html" href="https://github.com/yhc0501/CitlaliIsland/releases/tag/v0.1.0"/>
              <content type="html">&lt;h2&gt;更新内容&lt;/h2&gt;
&lt;ul&gt;
&lt;li&gt;fix banner &amp;lt;test&amp;gt;&lt;/li&gt;
&lt;li&gt;add feature&lt;/li&gt;
&lt;/ul&gt;</content>
            </entry>
        "#;
        let notes = parse_release_notes(xml, "v0.1.0");
        assert_eq!(
            notes,
            "## 更新内容\n\n- fix banner <test>\n- add feature"
        );
        assert_eq!(parse_release_notes(xml, "v9.9.9"), "");
    }

    #[test]
    #[ignore = "需要联网，手动运行验证 GitHub 插件更新检测"]
    fn checks_plugin_release_online() {
        match check_island("0.0.0").expect("check failed") {
            CheckOutcome::Available(info) => {
                assert!(!info.version.is_empty());
                assert!(info.download_url.is_some());
                assert!(info
                    .manifest_assets
                    .iter()
                    .any(|(name, _)| name == "plugins.json"));
                assert!(info.notes.contains("更新内容"));
            }
            CheckOutcome::UpToDate { .. } => panic!("expected available release"),
            CheckOutcome::NoRelease => panic!("expected release"),
        }
        assert!(matches!(
            check_island("999.0.0").expect("check failed"),
            CheckOutcome::UpToDate { .. }
        ));
    }
}
