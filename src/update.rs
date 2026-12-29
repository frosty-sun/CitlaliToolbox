//! 更新检测与自动下载：从 GitHub Releases 获取最新版本并下载安装包。
//!
//! 版本检测使用 Releases 页面的 302 跳转解析最新 tag，避免 GitHub API 匿名限流；
//! 安装包下载依次尝试 gh-proxy.com、github.akams.cn 加速节点，不可用时自动回退 GitHub 原始地址。

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use ureq::ResponseExt as _;

const REPO: &str = "yhc0501/CitlaliToolbox";
const LATEST_RELEASE_URL: &str = "https://github.com/yhc0501/CitlaliToolbox/releases/latest";
const RELEASES_BASE: &str = "https://github.com/yhc0501/CitlaliToolbox/releases";
/// GitHub 下载加速站前缀，用法：`https://gh-proxy.com/https://github.com/...`
const GH_PROXY_PREFIX: &str = "https://gh-proxy.com/";
/// github.akams.cn 是 GitHub 加速节点选择页，本身不直接代理文件；
/// 这里采用其节点列表中排在前列的 gh.dpik.top 节点，用法同样为 `https://节点/原始地址`。
const AKAMS_NODE_PREFIX: &str = "https://gh.dpik.top/";
const AKAMS_NAME: &str = "github.akams.cn";
const USER_AGENT: &str = "CitlaliToolbox";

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

/// 更新安装包下载的实时进度快照（由后台下载线程写入，UI 定时轮询）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DownloadProgress {
    pub busy: bool,
    /// 当前阶段，例如「正在下载更新」
    pub stage: String,
    /// 附加提示，例如加速线路不可用已回退原始地址
    pub message: String,
    /// 当前下载线路，例如「gh-proxy.com 加速线路」「GitHub 原始地址」
    pub source: String,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub percent: Option<u8>,
    /// 实时下载速度（字节/秒）
    pub speed_bps: u64,
}

static DOWNLOAD_BUSY: AtomicBool = AtomicBool::new(false);
static DOWNLOAD_PROGRESS: OnceLock<Mutex<DownloadProgress>> = OnceLock::new();

fn progress_cell() -> &'static Mutex<DownloadProgress> {
    DOWNLOAD_PROGRESS.get_or_init(|| Mutex::new(DownloadProgress::default()))
}

/// 读取当前更新下载进度快照。
pub fn download_progress() -> DownloadProgress {
    progress_cell()
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_default()
}

fn update_progress(apply: impl FnOnce(&mut DownloadProgress)) {
    if let Ok(mut guard) = progress_cell().lock() {
        apply(&mut guard);
    }
}

struct DownloadGuard;

impl DownloadGuard {
    fn acquire() -> Result<Self> {
        if DOWNLOAD_BUSY
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            bail!("已有更新下载任务正在进行中");
        }
        update_progress(|progress| {
            *progress = DownloadProgress {
                busy: true,
                stage: "准备下载".to_owned(),
                ..Default::default()
            };
        });
        Ok(Self)
    }
}

impl Drop for DownloadGuard {
    fn drop(&mut self) {
        DOWNLOAD_BUSY.store(false, Ordering::SeqCst);
        update_progress(|progress| {
            progress.busy = false;
            progress.speed_bps = 0;
        });
    }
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
        .header("User-Agent", USER_AGENT)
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

/// 一条候选下载线路。
#[derive(Debug, Clone, PartialEq)]
pub struct DownloadSource {
    /// 实际请求地址
    pub url: String,
    /// 线路名称（不带后缀），例如 `gh-proxy.com`、`github.akams.cn`
    pub name: String,
    /// 界面展示名称，例如 `gh-proxy.com 加速线路`、`GitHub 原始地址`
    pub label: String,
    /// 是否为加速线路（非 GitHub 原始地址）
    pub accelerated: bool,
}

/// 生成候选下载线路：GitHub 地址依次尝试 gh-proxy.com、github.akams.cn 加速节点，
/// 全部失败后回退 GitHub 原始地址。
pub fn download_candidates(original: &str) -> Vec<DownloadSource> {
    let original = original.trim();
    if original.is_empty() {
        return Vec::new();
    }
    let mut sources = Vec::new();
    if original.starts_with("https://github.com/") || original.starts_with("http://github.com/") {
        sources.push(DownloadSource {
            url: format!("{GH_PROXY_PREFIX}{original}"),
            name: "gh-proxy.com".to_owned(),
            label: "gh-proxy.com 加速线路".to_owned(),
            accelerated: true,
        });
        sources.push(DownloadSource {
            url: format!("{AKAMS_NODE_PREFIX}{original}"),
            name: AKAMS_NAME.to_owned(),
            label: format!("{AKAMS_NAME} 加速线路"),
            accelerated: true,
        });
    }
    sources.push(DownloadSource {
        url: original.to_owned(),
        name: "GitHub".to_owned(),
        label: "GitHub 原始地址".to_owned(),
        accelerated: false,
    });
    sources
}

fn accelerator_labels(failed: &[String]) -> String {
    failed
        .iter()
        .map(|name| format!("{name} 加速线路"))
        .collect::<Vec<_>>()
        .join("、")
}

fn download_agent() -> ureq::Agent {
    let config = ureq::config::Config::builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build();
    config.new_agent()
}

fn safe_file_component(input: &str) -> String {
    let cleaned: String = input
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.').to_owned();
    if trimmed.is_empty() {
        "latest".to_owned()
    } else {
        trimmed
    }
}

fn installer_file_name(release: &ReleaseInfo) -> String {
    let from_url = release
        .download_url
        .as_deref()
        .and_then(|url| url.split(['?', '#']).next())
        .and_then(|url| url.rsplit('/').next())
        .filter(|name| name.to_ascii_lowercase().ends_with(".exe"))
        .map(safe_file_component)
        .filter(|name| name.to_ascii_lowercase().ends_with(".exe"));
    from_url.unwrap_or_else(|| {
        format!(
            "CitlaliToolbox-{}-Setup.exe",
            safe_file_component(&release.version)
        )
    })
}

/// 下载单个候选地址到临时文件，并实时更新全局进度。
fn download_to_file(
    agent: &ureq::Agent,
    url: &str,
    tmp_path: &Path,
    source_label: &str,
) -> Result<()> {
    let mut response = agent
        .get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|error| anyhow!("连接下载地址失败: {error}"))?;

    if let Some(content_type) = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
    {
        let lower = content_type.to_ascii_lowercase();
        if lower.contains("text/html") || lower.contains("application/json") {
            bail!("下载地址返回了非安装包内容（{content_type}）");
        }
    }

    let total = response.body().content_length().unwrap_or(0);
    update_progress(|progress| {
        progress.stage = "正在下载更新".to_owned();
        progress.source = source_label.to_owned();
        progress.done_bytes = 0;
        progress.total_bytes = total;
        progress.percent = if total > 0 { Some(0) } else { None };
        progress.speed_bps = 0;
    });

    let mut reader = response.body_mut().as_reader();
    let mut file = File::create(tmp_path)
        .with_context(|| format!("创建临时文件失败: {}", tmp_path.display()))?;
    let mut buffer = vec![0u8; 32 * 1024];
    let mut done = 0u64;
    let mut first_chunk = true;
    let mut last_update = Instant::now();
    let mut last_time = last_update;
    let mut last_bytes = 0u64;
    let mut speed_ema = 0.0f64;

    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| anyhow!("下载中断: {error}"))?;
        if read == 0 {
            break;
        }
        if first_chunk {
            first_chunk = false;
            if read < 2 || &buffer[..2] != b"MZ" {
                bail!("下载内容不是有效的安装程序");
            }
        }
        file.write_all(&buffer[..read])
            .with_context(|| format!("写入临时文件失败: {}", tmp_path.display()))?;
        done += read as u64;

        let now = Instant::now();
        let elapsed_since_update = now.duration_since(last_update);
        if elapsed_since_update >= Duration::from_millis(100)
            || (total > 0 && done >= total)
        {
            let elapsed = now.duration_since(last_time).as_secs_f64();
            if elapsed > 0.0 {
                let instant_speed = (done - last_bytes) as f64 / elapsed;
                speed_ema = if speed_ema <= 0.0 {
                    instant_speed
                } else {
                    speed_ema * 0.6 + instant_speed * 0.4
                };
            }
            last_time = now;
            last_bytes = done;
            last_update = now;
            let speed_bps = speed_ema.max(0.0) as u64;
            let percent = if total > 0 {
                Some(((done.min(total)) * 100 / total).min(100) as u8)
            } else {
                None
            };
            update_progress(|progress| {
                progress.done_bytes = done;
                progress.total_bytes = total;
                progress.percent = percent;
                progress.speed_bps = speed_bps;
            });
        }
    }
    file.flush()
        .with_context(|| format!("写入临时文件失败: {}", tmp_path.display()))?;

    if total > 0 && done != total {
        bail!("下载不完整：期望 {total} 字节，实际 {done} 字节");
    }
    if done < 2 {
        bail!("下载内容为空");
    }
    Ok(())
}

fn verify_installer(path: &Path) -> Result<()> {
    let mut file = File::open(path)
        .with_context(|| format!("无法读取下载的安装包: {}", path.display()))?;
    let mut magic = [0u8; 2];
    file.read_exact(&mut magic)
        .map_err(|_| anyhow!("下载的安装包不完整"))?;
    if &magic != b"MZ" {
        bail!("下载的文件不是有效的安装程序");
    }
    let size = fs::metadata(path)
        .with_context(|| format!("无法读取下载的安装包: {}", path.display()))?
        .len();
    if size < 64 * 1024 {
        bail!("下载的安装包大小异常（{size} 字节）");
    }
    Ok(())
}

/// 自动下载更新安装包：依次尝试 gh-proxy.com、github.akams.cn 加速线路，
/// 均不可用时回退 GitHub 原始地址。
///
/// 下载到 `dest_dir` 下的 `.part` 临时文件，校验为有效安装程序后原子重命名；
/// 返回最终安装包路径。
pub fn download_installer(release: &ReleaseInfo, dest_dir: &Path) -> Result<PathBuf> {
    let original = release
        .download_url
        .clone()
        .ok_or_else(|| anyhow!("该版本未提供安装包下载地址"))?;
    let candidates = download_candidates(&original);
    if candidates.is_empty() {
        bail!("该版本未提供安装包下载地址");
    }
    download_installer_from_candidates(release, dest_dir, &candidates)
}

fn download_installer_from_candidates(
    release: &ReleaseInfo,
    dest_dir: &Path,
    candidates: &[DownloadSource],
) -> Result<PathBuf> {
    let _guard = DownloadGuard::acquire()?;
    fs::create_dir_all(dest_dir)
        .with_context(|| format!("创建更新目录失败: {}", dest_dir.display()))?;
    let file_name = installer_file_name(release);
    let final_path = dest_dir.join(&file_name);
    let tmp_path = dest_dir.join(format!("{file_name}.part"));
    let agent = download_agent();

    let mut last_error: Option<anyhow::Error> = None;
    let mut failed_accelerators: Vec<String> = Vec::new();
    for (index, source) in candidates.iter().enumerate() {
        let _ = fs::remove_file(&tmp_path);
        update_progress(|progress| {
            progress.busy = true;
            progress.stage = if source.accelerated {
                format!("正在连接 {} 加速线路…", source.name)
            } else if index > 0 {
                "正在连接 GitHub 原始地址…".to_owned()
            } else {
                "正在连接下载地址…".to_owned()
            };
            progress.message = if index > 0 && !failed_accelerators.is_empty() {
                format!(
                    "{}不可用，已切换为 {}",
                    accelerator_labels(&failed_accelerators),
                    source.label
                )
            } else {
                String::new()
            };
            progress.source = source.label.clone();
            progress.done_bytes = 0;
            progress.total_bytes = 0;
            progress.percent = None;
            progress.speed_bps = 0;
        });

        let attempt = download_to_file(&agent, &source.url, &tmp_path, &source.label)
            .and_then(|()| verify_installer(&tmp_path));
        match attempt {
            Ok(()) => {
                if final_path.exists() {
                    let _ = fs::remove_file(&final_path);
                }
                fs::rename(&tmp_path, &final_path).with_context(|| {
                    format!("保存更新安装包失败: {}", final_path.display())
                })?;
                // 清理旧版本安装包，只保留当前下载的这一份
                if let Ok(entries) = fs::read_dir(dest_dir) {
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                        if name != file_name.to_ascii_lowercase()
                            && name.starts_with("citlalitoolbox-")
                            && name.ends_with("-setup.exe")
                        {
                            let _ = fs::remove_file(entry.path());
                        }
                    }
                }
                update_progress(|progress| {
                    progress.busy = false;
                    progress.stage = "下载完成".to_owned();
                    progress.speed_bps = 0;
                    progress.percent = Some(100);
                    if progress.total_bytes > 0 {
                        progress.done_bytes = progress.total_bytes;
                    }
                });
                return Ok(final_path);
            }
            Err(error) => {
                last_error = Some(error);
            }
        }
        let _ = fs::remove_file(&tmp_path);
        if source.accelerated {
            failed_accelerators.push(source.name.clone());
        }

        if index + 1 < candidates.len() {
            let next = &candidates[index + 1];
            let failed = accelerator_labels(&failed_accelerators);
            update_progress(|progress| {
                progress.stage = format!("{failed}不可用，正在切换线路…");
                progress.message = format!("{failed}不可用，正在尝试 {}", next.label);
                progress.speed_bps = 0;
            });
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    let error = last_error.unwrap_or_else(|| anyhow!("下载更新失败"));
    update_progress(|progress| {
        progress.busy = false;
        progress.stage = "下载失败".to_owned();
        progress.message = format!("{error}");
        progress.speed_bps = 0;
    });
    Err(error)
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

    /// 下载测试共享全局下载状态，串行执行避免相互干扰。
    fn serial_download_test() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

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
    fn builds_download_candidates_with_proxy_fallback() {
        let original =
            "https://github.com/yhc0501/CitlaliToolbox/releases/download/v0.3.1/CitlaliToolbox-0.3.1-Setup.exe";
        let candidates = download_candidates(original);
        assert_eq!(candidates.len(), 3);
        assert_eq!(candidates[0].url, format!("https://gh-proxy.com/{original}"));
        assert_eq!(candidates[0].name, "gh-proxy.com");
        assert_eq!(candidates[0].label, "gh-proxy.com 加速线路");
        assert!(candidates[0].accelerated);
        assert_eq!(candidates[1].url, format!("https://gh.dpik.top/{original}"));
        assert_eq!(candidates[1].name, "github.akams.cn");
        assert_eq!(candidates[1].label, "github.akams.cn 加速线路");
        assert!(candidates[1].accelerated);
        assert_eq!(candidates[2].url, original);
        assert_eq!(candidates[2].label, "GitHub 原始地址");
        assert!(!candidates[2].accelerated);

        let other = "https://example.com/file.exe";
        let other_candidates = download_candidates(other);
        assert_eq!(other_candidates.len(), 1);
        assert_eq!(other_candidates[0].url, other);
        assert!(!other_candidates[0].accelerated);
        assert!(download_candidates("   ").is_empty());
    }

    #[test]
    fn derives_installer_file_name() {
        let release = ReleaseInfo {
            version: "0.3.1".to_owned(),
            tag: "v0.3.1".to_owned(),
            page_url: "https://example.com".to_owned(),
            download_url: Some(
                "https://github.com/yhc0501/CitlaliToolbox/releases/download/v0.3.1/CitlaliToolbox-0.3.1-Setup.exe"
                    .to_owned(),
            ),
        };
        assert_eq!(
            installer_file_name(&release),
            "CitlaliToolbox-0.3.1-Setup.exe"
        );

        let fallback = ReleaseInfo {
            download_url: None,
            ..release
        };
        assert_eq!(
            installer_file_name(&fallback),
            "CitlaliToolbox-0.3.1-Setup.exe"
        );
    }

    #[test]
    fn downloads_with_progress_from_local_server() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;

        let _serial = serial_download_test();
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let mut payload = b"MZ".to_vec();
        payload.resize(200 * 1024, 0x41);
        let body = payload.clone();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&body);
        });

        let dir = std::env::temp_dir().join(format!(
            "citlali-update-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create dir");
        let target = dir.join("payload.part");
        let url = format!("http://127.0.0.1:{port}/CitlaliToolbox-0.3.1-Setup.exe");
        let agent = download_agent();
        download_to_file(&agent, &url, &target, "测试加速线路").expect("download");
        server.join().expect("server");
        assert_eq!(fs::metadata(&target).expect("meta").len(), 200 * 1024);
        let snapshot = download_progress();
        assert_eq!(snapshot.total_bytes, 200 * 1024);
        assert_eq!(snapshot.percent, Some(100));
        assert_eq!(snapshot.source, "测试加速线路");
        verify_installer(&target).expect("verify");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_html_error_page() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;

        let _serial = serial_download_test();
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            let body = "<html>rate limited</html>";
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(body.as_bytes());
        });

        let dir = std::env::temp_dir().join(format!(
            "citlali-update-test-html-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create dir");
        let target = dir.join("payload.part");
        let url = format!("http://127.0.0.1:{port}/CitlaliToolbox-0.3.1-Setup.exe");
        let agent = download_agent();
        let error =
            download_to_file(&agent, &url, &target, "测试加速线路").expect_err("should reject");
        assert!(error.to_string().contains("非安装包内容"));
        server.join().expect("server");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn falls_back_to_original_when_proxy_fails() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;

        let _serial = serial_download_test();
        // 第一个地址模拟加速站不可用（返回 HTML 错误页）
        let bad_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let bad_port = bad_listener.local_addr().expect("addr").port();
        let bad_server = std::thread::spawn(move || {
            let (mut stream, _) = bad_listener.accept().expect("accept");
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            let body = "<html>proxy unavailable</html>";
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(body.as_bytes());
        });

        // 第二个地址模拟 GitHub 原始地址
        let good_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let good_port = good_listener.local_addr().expect("addr").port();
        let good_server = std::thread::spawn(move || {
            let (mut stream, _) = good_listener.accept().expect("accept");
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            let mut body = b"MZ".to_vec();
            body.resize(128 * 1024, 0x42);
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&body);
        });

        let release = ReleaseInfo {
            version: "0.3.1".to_owned(),
            tag: "v0.3.1".to_owned(),
            page_url: "https://example.com".to_owned(),
            download_url: Some(
                "https://github.com/yhc0501/CitlaliToolbox/releases/download/v0.3.1/CitlaliToolbox-0.3.1-Setup.exe"
                    .to_owned(),
            ),
        };
        let candidates = vec![
            DownloadSource {
                url: format!("http://127.0.0.1:{bad_port}/proxy/CitlaliToolbox-0.3.1-Setup.exe"),
                name: "gh-proxy.com".to_owned(),
                label: "gh-proxy.com 加速线路".to_owned(),
                accelerated: true,
            },
            DownloadSource {
                url: format!("http://127.0.0.1:{good_port}/CitlaliToolbox-0.3.1-Setup.exe"),
                name: "GitHub".to_owned(),
                label: "GitHub 原始地址".to_owned(),
                accelerated: false,
            },
        ];
        let dir = std::env::temp_dir().join(format!(
            "citlali-update-test-fallback-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let path = download_installer_from_candidates(&release, &dir, &candidates)
            .expect("fallback download should succeed");
        bad_server.join().expect("bad server");
        good_server.join().expect("good server");
        assert_eq!(path, dir.join("CitlaliToolbox-0.3.1-Setup.exe"));
        assert_eq!(fs::metadata(&path).expect("meta").len(), 128 * 1024);
        let snapshot = download_progress();
        assert_eq!(snapshot.stage, "下载完成");
        assert_eq!(snapshot.percent, Some(100));
        assert_eq!(snapshot.source, "GitHub 原始地址");
        assert!(snapshot
            .message
            .contains("gh-proxy.com 加速线路不可用，已切换为 GitHub 原始地址"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tries_second_accelerator_when_first_fails() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;

        let _serial = serial_download_test();
        let bad_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let bad_port = bad_listener.local_addr().expect("addr").port();
        let bad_server = std::thread::spawn(move || {
            let (mut stream, _) = bad_listener.accept().expect("accept");
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(
                b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        });

        let akams_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let akams_port = akams_listener.local_addr().expect("addr").port();
        let akams_server = std::thread::spawn(move || {
            let (mut stream, _) = akams_listener.accept().expect("accept");
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            let mut body = b"MZ".to_vec();
            body.resize(96 * 1024, 0x43);
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&body);
        });

        let release = ReleaseInfo {
            version: "0.3.1".to_owned(),
            tag: "v0.3.1".to_owned(),
            page_url: "https://example.com".to_owned(),
            download_url: Some(
                "https://github.com/yhc0501/CitlaliToolbox/releases/download/v0.3.1/CitlaliToolbox-0.3.1-Setup.exe"
                    .to_owned(),
            ),
        };
        let candidates = vec![
            DownloadSource {
                url: format!("http://127.0.0.1:{bad_port}/gh-proxy/CitlaliToolbox-0.3.1-Setup.exe"),
                name: "gh-proxy.com".to_owned(),
                label: "gh-proxy.com 加速线路".to_owned(),
                accelerated: true,
            },
            DownloadSource {
                url: format!("http://127.0.0.1:{akams_port}/akams/CitlaliToolbox-0.3.1-Setup.exe"),
                name: "github.akams.cn".to_owned(),
                label: "github.akams.cn 加速线路".to_owned(),
                accelerated: true,
            },
            DownloadSource {
                url: "http://127.0.0.1:9/original/CitlaliToolbox-0.3.1-Setup.exe".to_owned(),
                name: "GitHub".to_owned(),
                label: "GitHub 原始地址".to_owned(),
                accelerated: false,
            },
        ];
        let dir = std::env::temp_dir().join(format!(
            "citlali-update-test-second-proxy-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let path = download_installer_from_candidates(&release, &dir, &candidates)
            .expect("second accelerator should succeed");
        bad_server.join().expect("bad server");
        akams_server.join().expect("akams server");
        assert_eq!(path, dir.join("CitlaliToolbox-0.3.1-Setup.exe"));
        let snapshot = download_progress();
        assert_eq!(snapshot.stage, "下载完成");
        assert_eq!(snapshot.source, "github.akams.cn 加速线路");
        assert_eq!(
            snapshot.message,
            "gh-proxy.com 加速线路不可用，已切换为 github.akams.cn 加速线路"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    fn online_release() -> ReleaseInfo {
        ReleaseInfo {
            version: "0.3.0".to_owned(),
            tag: "v0.3.0".to_owned(),
            page_url: "https://github.com/yhc0501/CitlaliToolbox/releases/tag/v0.3.0"
                .to_owned(),
            download_url: Some(
                "https://github.com/yhc0501/CitlaliToolbox/releases/download/v0.3.0/CitlaliToolbox-0.3.0-Setup.exe"
                    .to_owned(),
            ),
        }
    }

    #[test]
    #[ignore = "需要联网，手动运行验证加速站下载"]
    fn downloads_installer_online() {
        let _serial = serial_download_test();
        let release = online_release();
        let dir = std::env::temp_dir().join("citlali-update-online-test");
        let _ = fs::remove_dir_all(&dir);
        let path = download_installer(&release, &dir).expect("download failed");
        let meta = fs::metadata(&path).expect("meta");
        assert!(meta.len() > 1024 * 1024, "size = {}", meta.len());
        assert_eq!(path.file_name().unwrap(), "CitlaliToolbox-0.3.0-Setup.exe");
        let snapshot = download_progress();
        assert_eq!(snapshot.stage, "下载完成");
        assert_eq!(snapshot.percent, Some(100));
        assert_eq!(snapshot.source, "gh-proxy.com 加速线路");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "需要联网，手动运行验证 github.akams.cn 节点下载"]
    fn downloads_installer_via_akams_online() {
        let _serial = serial_download_test();
        let release = online_release();
        let original = release.download_url.clone().expect("download url");
        let akams = download_candidates(&original)
            .into_iter()
            .find(|source| source.name == "github.akams.cn")
            .expect("akams candidate");
        let dir = std::env::temp_dir().join("citlali-update-online-akams-test");
        let _ = fs::remove_dir_all(&dir);
        let path = download_installer_from_candidates(&release, &dir, &[akams])
            .expect("akams download failed");
        let meta = fs::metadata(&path).expect("meta");
        assert!(meta.len() > 1024 * 1024, "size = {}", meta.len());
        let snapshot = download_progress();
        assert_eq!(snapshot.stage, "下载完成");
        assert_eq!(snapshot.source, "github.akams.cn 加速线路");
        let _ = fs::remove_dir_all(&dir);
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
