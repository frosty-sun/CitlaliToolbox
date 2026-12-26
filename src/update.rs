//! 更新检测：从 GitHub Releases 获取最新版本。
//!
//! 使用 Releases 页面的 302 跳转解析最新 tag，避免 GitHub API 匿名限流。

use std::time::Duration;

use anyhow::{anyhow, Result};
use ureq::ResponseExt as _;

const REPO: &str = "yhc0501/CitlaliToolbox";
const LATEST_RELEASE_URL: &str = "https://github.com/yhc0501/CitlaliToolbox/releases/latest";
const RELEASES_BASE: &str = "https://github.com/yhc0501/CitlaliToolbox/releases";

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    /// 最新版本号，不含前缀 v，例如 `0.2.5`
    pub version: String,
    /// Git 标签，例如 `v0.2.5`
    pub tag: String,
    /// 发布页面地址
    pub page_url: String,
    /// 安装包下载地址
    pub download_url: Option<String>,
}

#[derive(Debug, Clone)]
pub enum CheckOutcome {
    UpToDate { latest: String },
    Available(ReleaseInfo),
}

pub fn check(current: &str) -> Result<CheckOutcome> {
    let config = ureq::config::Config::builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build();
    let agent = config.new_agent();

    let response = agent
        .get(LATEST_RELEASE_URL)
        .header("User-Agent", "CitlaliToolbox")
        .call()
        .map_err(|error| anyhow!("无法连接到 GitHub: {error}"))?;

    let final_url = response.get_uri().to_string();
    let tag = final_url
        .split("/releases/tag/")
        .nth(1)
        .and_then(|rest| rest.split(['?', '#']).next())
        .filter(|tag| !tag.is_empty())
        .ok_or_else(|| anyhow!("未找到可用的正式版本"))?;
    let tag = tag.to_owned();
    let latest = tag.trim_start_matches(['v', 'V']).to_owned();

    if !is_newer(current, &latest) {
        return Ok(CheckOutcome::UpToDate { latest });
    }

    let asset_name = format!("CitlaliToolbox-{latest}-Setup.exe");
    Ok(CheckOutcome::Available(ReleaseInfo {
        version: latest,
        page_url: format!("{RELEASES_BASE}/tag/{tag}"),
        download_url: Some(format!(
            "https://github.com/{REPO}/releases/download/{tag}/{asset_name}"
        )),
        tag,
    }))
}

/// 判断 `latest` 是否比 `current` 更新，按数字段比较，忽略前缀 v 与预发布后缀。
pub fn is_newer(current: &str, latest: &str) -> bool {
    match (parse_version(current), parse_version(latest)) {
        (Some(current), Some(latest)) => latest > current,
        _ => false,
    }
}

fn parse_version(input: &str) -> Option<(u64, u64, u64)> {
    let trimmed = input.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next().unwrap_or(trimmed);
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(is_newer("0.2.4", "0.2.5"));
        assert!(is_newer("0.2.9", "0.3.0"));
        assert!(is_newer("0.9.9", "1.0.0"));
        assert!(is_newer("0.2.4", "v0.2.5"));
        assert!(!is_newer("0.2.4", "0.2.4"));
        assert!(!is_newer("0.2.5", "0.2.4"));
        assert!(!is_newer("0.2.4", "not-a-version"));
    }

    #[test]
    fn parses_version_components() {
        assert_eq!(parse_version("v0.2.5"), Some((0, 2, 5)));
        assert_eq!(parse_version("1.2"), Some((1, 2, 0)));
        assert_eq!(parse_version("1.2.3-beta.1"), Some((1, 2, 3)));
    }

    #[test]
    #[ignore = "需要联网，手动运行验证 GitHub 更新检测"]
    fn checks_latest_release_online() {
        match check("0.0.1").expect("check failed") {
            CheckOutcome::Available(info) => {
                assert!(!info.version.is_empty());
                assert!(info.page_url.contains("/releases/tag/"));
                assert!(info
                    .download_url
                    .as_deref()
                    .unwrap_or_default()
                    .ends_with(&format!("CitlaliToolbox-{}-Setup.exe", info.version)));
            }
            CheckOutcome::UpToDate { .. } => panic!("expected newer version"),
        }
        assert!(matches!(
            check("999.0.0").expect("check failed"),
            CheckOutcome::UpToDate { .. }
        ));
    }
}
