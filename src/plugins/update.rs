//! 内置插件（CitlaliIsland）的 GitHub Release 更新检查与自动下载安装。

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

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
    pub notes: String,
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
}

#[derive(Debug, Deserialize)]
struct ReleaseDto {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<AssetDto>,
}

#[derive(Debug, Deserialize)]
struct AssetDto {
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
}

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

/// 从发布资产中选出插件 DLL：优先 `CitlaliIsland*.dll`，其次包含 Citlali 的 zip。
fn pick_asset(assets: &[(String, String)]) -> Option<(String, String)> {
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

pub fn island_install_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("plugins").join("island")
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

/// 检查 CitlaliIsland 最新发布版本。
pub fn check_island(installed: &str) -> Result<CheckOutcome> {
    let url = format!("https://api.github.com/repos/{ISLAND_REPO}/releases");
    let mut response = agent()
        .get(&url)
        .header("User-Agent", "CitlaliToolbox")
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|error| anyhow!("无法连接到 GitHub: {error}"))?;
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|error| anyhow!("读取响应失败: {error}"))?;
    let releases: Vec<ReleaseDto> =
        serde_json::from_str(&text).map_err(|error| anyhow!("解析发布信息失败: {error}"))?;
    let Some(release) = releases
        .into_iter()
        .find(|release| !release.draft && !release.prerelease && !release.tag_name.trim().is_empty())
    else {
        return Ok(CheckOutcome::NoRelease);
    };

    let tag = release.tag_name.trim().to_owned();
    let version = tag.trim_start_matches(['v', 'V']).to_owned();
    let page_url = if release.html_url.trim().is_empty() {
        format!("https://github.com/{ISLAND_REPO}/releases/tag/{tag}")
    } else {
        release.html_url.clone()
    };

    if !crate::update::is_newer(installed, &version) {
        return Ok(CheckOutcome::UpToDate { latest: version });
    }

    let assets: Vec<(String, String)> = release
        .assets
        .iter()
        .map(|asset| (asset.name.clone(), asset.browser_download_url.clone()))
        .collect();
    let (asset_name, download_url) = match pick_asset(&assets) {
        Some((name, url)) => (Some(name), Some(url)),
        None => (None, None),
    };

    Ok(CheckOutcome::Available(ReleaseInfo {
        version,
        tag,
        page_url,
        asset_name,
        download_url,
        notes: release.body,
    }))
}

fn extract_dll_from_zip(bytes: &[u8]) -> Result<Vec<u8>> {
    let reader = std::io::Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(reader).context("无法读取插件压缩包")?;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .context("读取压缩包条目失败")?;
        let name = entry.name().to_ascii_lowercase();
        if name.ends_with(".dll") && name.contains("citlaliisland") {
            let mut buffer = Vec::new();
            std::io::copy(&mut entry, &mut buffer).context("解压插件 DLL 失败")?;
            return Ok(buffer);
        }
    }
    bail!("压缩包中未找到 CitlaliIsland DLL")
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

/// 下载并安装指定发布版本的插件 DLL，返回安装后的 DLL 路径。
pub fn download_and_install(data_dir: &Path, release: &ReleaseInfo) -> Result<PathBuf> {
    let url = release
        .download_url
        .clone()
        .ok_or_else(|| anyhow!("该版本未提供可下载的插件文件"))?;
    let mut response = agent()
        .get(&url)
        .header("User-Agent", "CitlaliToolbox")
        .call()
        .map_err(|error| anyhow!("下载插件失败: {error}"))?;
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .read_to_end(&mut bytes)
        .map_err(|error| anyhow!("读取下载内容失败: {error}"))?;

    let is_zip = release
        .asset_name
        .as_deref()
        .map(|name| name.to_ascii_lowercase().ends_with(".zip"))
        .unwrap_or(false);
    let dll_bytes = if is_zip {
        extract_dll_from_zip(&bytes)?
    } else {
        bytes
    };
    if dll_bytes.len() < 2 || &dll_bytes[..2] != b"MZ" {
        bail!("下载的文件不是有效的 DLL");
    }

    let dir = island_install_dir(data_dir);
    fs::create_dir_all(&dir).with_context(|| format!("创建插件目录失败: {}", dir.display()))?;
    let file_name = format!("CitlaliIsland_{}.dll", safe_version(&release.version));
    let target = dir.join(&file_name);
    let tmp = target.with_extension("dll.tmp");
    fs::write(&tmp, &dll_bytes).with_context(|| format!("写入 {} 失败", tmp.display()))?;
    if target.exists() {
        let _ = fs::remove_file(&target);
    }
    fs::rename(&tmp, &target).with_context(|| format!("保存 {} 失败", target.display()))?;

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

    let installed = InstalledIsland {
        version: release.version.clone(),
        file: file_name,
    };
    let text = serde_json::to_string_pretty(&installed)?;
    let install_path = dir.join(INSTALL_FILE);
    let tmp = install_path.with_extension("json.tmp");
    fs::write(&tmp, text).with_context(|| format!("写入 {} 失败", tmp.display()))?;
    if install_path.exists() {
        let _ = fs::remove_file(&install_path);
    }
    fs::rename(&tmp, &install_path)
        .with_context(|| format!("保存 {} 失败", install_path.display()))?;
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
            ("source.zip".to_owned(), "https://example.com/src.zip".to_owned()),
        ];
        let picked = pick_asset(&assets).unwrap();
        assert_eq!(picked.0, "CitlaliIsland_7.3.1.dll");

        let zip_only = vec![(
            "CitlaliIsland-7.3.1.zip".to_owned(),
            "https://example.com/island.zip".to_owned(),
        )];
        assert_eq!(pick_asset(&zip_only).unwrap().0, "CitlaliIsland-7.3.1.zip");
        assert!(pick_asset(&[]).is_none());
    }

    #[test]
    fn sanitizes_version_for_filename() {
        assert_eq!(safe_version("v7.3.1"), "7.3.1");
        assert_eq!(safe_version("7.3.1/beta"), "7.3.1_beta");
        assert_eq!(safe_version(""), "latest");
    }
}
