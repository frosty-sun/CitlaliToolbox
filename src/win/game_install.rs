//! 首次安装游戏：通过官方 Sophon 清单下载完整客户端文件到指定空目录。
//!
//! 安装清单使用 `GenshinDownloader` 风格的 `Manifest/FileEntry/Chunk` 协议
//! （`repeated FileEntry Files = 1`），与更新用的 `SophonManifestProto` 不同。

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use md5::{Digest, Md5};
use prost::Message;
use serde_json::Value;

use crate::win::game::{self, Scheme};
use crate::win::game_update::{self, ProgressSnapshot};

static PROGRESS: std::sync::OnceLock<Mutex<ProgressSnapshot>> = std::sync::OnceLock::new();
static BUSY: AtomicBool = AtomicBool::new(false);

fn progress_cell() -> &'static Mutex<ProgressSnapshot> {
    PROGRESS.get_or_init(|| Mutex::new(ProgressSnapshot::default()))
}

pub fn progress() -> ProgressSnapshot {
    progress_cell().lock().map(|guard| guard.clone()).unwrap_or_default()
}

pub fn is_busy() -> bool {
    BUSY.load(Ordering::SeqCst)
}

pub(crate) struct Reporter;

impl Reporter {
    fn stage(&self, stage: &str, message: impl Into<String>) {
        if let Ok(mut guard) = progress_cell().lock() {
            guard.busy = true;
            guard.stage = stage.to_owned();
            guard.message = message.into();
            guard.done_bytes = 0;
            guard.total_bytes = 0;
            guard.percent = None;
        }
    }

    fn bytes(&self, stage: &str, message: impl Into<String>, done: u64, total: u64) {
        if let Ok(mut guard) = progress_cell().lock() {
            guard.busy = true;
            guard.stage = stage.to_owned();
            guard.message = message.into();
            guard.done_bytes = done;
            guard.total_bytes = total;
            guard.percent = if total > 0 {
                Some((done.min(total) * 100 / total) as u8)
            } else {
                None
            };
        }
    }
}

struct InstallGuard;

impl InstallGuard {
    fn acquire() -> Result<Self> {
        if BUSY.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            bail!("已有游戏安装任务正在进行中");
        }
        if let Ok(mut guard) = progress_cell().lock() {
            *guard = ProgressSnapshot { busy: true, ..Default::default() };
        }
        Ok(Self)
    }
}

impl Drop for InstallGuard {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::SeqCst);
        if let Ok(mut guard) = progress_cell().lock() {
            guard.busy = false;
        }
    }
}

// ===========================================================================
// 官方安装清单（FileEntry/Chunk）协议
// ===========================================================================

#[derive(Clone, PartialEq, Message)]
struct InstallManifestProto {
    #[prost(message, repeated, tag = "1")]
    files: Vec<InstallFileEntry>,
}

#[derive(Clone, PartialEq, Message)]
struct InstallFileEntry {
    #[prost(string, tag = "1")]
    path: String,
    #[prost(message, repeated, tag = "2")]
    chunks: Vec<InstallChunk>,
    #[prost(bool, tag = "3")]
    is_folder: bool,
    #[prost(int64, tag = "4")]
    size: i64,
    #[prost(string, tag = "5")]
    checksum: String,
}

#[derive(Clone, PartialEq, Message)]
struct InstallChunk {
    #[prost(string, tag = "1")]
    id: String,
    #[prost(string, tag = "2")]
    checksum: String,
    #[prost(int64, tag = "3")]
    offset: i64,
    #[prost(int32, tag = "4")]
    compressed_size: i32,
    #[prost(int32, tag = "5")]
    uncompressed_size: i32,
}

#[derive(Clone, Debug)]
struct InstallTarget {
    tag: String,
    manifests: Vec<InstallSource>,
}

#[derive(Clone, Debug)]
struct InstallSource {
    field: String,
    manifest_id: String,
    checksum: String,
    compressed_size: u64,
    manifest_url_prefix: String,
    manifest_url_suffix: String,
    chunk_url_prefix: String,
    chunk_url_suffix: String,
}

#[derive(Clone, Debug)]
struct DownloadFile {
    path: String,
    size: i64,
    checksum: String,
    chunks: Vec<DownloadChunk>,
    url_prefix: String,
    url_suffix: String,
}

#[derive(Clone, Debug)]
struct DownloadChunk {
    id: String,
    compressed_size: i32,
    url: String,
}

fn http_agent(timeout: Duration) -> ureq::Agent {
    let config = ureq::config::Config::builder()
        .timeout_global(Some(timeout))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build();
    config.new_agent()
}

fn get_bytes(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>> {
    let mut response = agent
        .get(url)
        .header("User-Agent", "CitlaliToolbox/0.3")
        .call()
        .map_err(|error| anyhow!("网络请求失败: {error}"))?;
    let mut data = Vec::new();
    response
        .body_mut()
        .as_reader()
        .read_to_end(&mut data)
        .map_err(|error| anyhow!("读取响应失败: {error}"))?;
    Ok(data)
}

fn get_json(agent: &ureq::Agent, url: &str, context: &str) -> Result<Value> {
    let bytes = get_bytes(agent, url).with_context(|| context.to_owned())?;
    serde_json::from_slice(&bytes).with_context(|| format!("{context}：解析响应失败"))
}

fn json_string(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToOwned::to_owned)
}

fn json_u64(value: &Value, key: &str) -> u64 {
    value
        .get(key)
        .and_then(|item| {
            item.as_u64()
                .or_else(|| item.as_str().and_then(|text| text.trim().parse::<u64>().ok()))
        })
        .unwrap_or(0)
}

fn scheme_kind(scheme: &Scheme) -> &'static str {
    if scheme.is_oversea {
        "os"
    } else if scheme.channel == 14 {
        "bili"
    } else {
        "cn"
    }
}

fn hyp_api(scheme: &Scheme) -> &'static str {
    if scheme.is_oversea {
        "https://sg-hyp-api.hoyoverse.com/hyp/hyp-connect/api"
    } else {
        "https://hyp-api.mihoyo.com/hyp/hyp-connect/api"
    }
}

fn sophon_api(scheme: &Scheme) -> &'static str {
    if scheme.is_oversea {
        "https://sg-downloader-api.hoyoverse.com/downloader/sophon_chunk/api"
    } else {
        "https://downloader-api.mihoyo.com/downloader/sophon_chunk/api"
    }
}

fn fetch_main_branch(scheme: &Scheme) -> Result<(String, String, String)> {
    let url = format!(
        "{}/getGameBranches?launcher_id={}&game_ids%5B%5D={}",
        hyp_api(scheme),
        scheme.launcher_id,
        scheme.game_id
    );
    let agent = http_agent(Duration::from_secs(45));
    let value = get_json(&agent, &url, "获取游戏版本信息失败")?;
    let retcode = value.get("retcode").and_then(Value::as_i64).unwrap_or(-1);
    if retcode != 0 {
        bail!("获取游戏版本信息失败: retcode={retcode}");
    }
    let branches = value
        .get("data")
        .and_then(|data| data.get("game_branches"))
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("游戏版本信息缺失"))?;
    let entry = branches
        .iter()
        .find(|item| {
            item.get("game")
                .and_then(|game| game.get("id"))
                .and_then(Value::as_str)
                == Some(scheme.game_id)
        })
        .or_else(|| branches.first())
        .ok_or_else(|| anyhow!("未找到对应游戏分支"))?;
    let main = entry
        .get("main")
        .ok_or_else(|| anyhow!("未找到正式版本分支"))?;
    let package_id = json_string(main, "package_id").ok_or_else(|| anyhow!("分支缺少 package_id"))?;
    let password = json_string(main, "password").unwrap_or_default();
    let tag = json_string(main, "tag").ok_or_else(|| anyhow!("分支缺少版本号"))?;
    Ok((package_id, password, tag))
}

fn fetch_build_sources(scheme: &Scheme) -> Result<InstallTarget> {
    let (package_id, password, expected_tag) = fetch_main_branch(scheme)?;
    let url = format!(
        "{}/getBuild?branch=main&package_id={}&password={}",
        sophon_api(scheme),
        package_id,
        password
    );
    let agent = http_agent(Duration::from_secs(45));
    let value = get_json(&agent, &url, "获取安装资源清单失败")?;
    let retcode = value.get("retcode").and_then(Value::as_i64).unwrap_or(-1);
    if retcode != 0 {
        let message = value.get("message").and_then(Value::as_str).unwrap_or("未知错误");
        bail!("获取安装资源清单失败: {message} (retcode={retcode})");
    }
    let data = value.get("data").ok_or_else(|| anyhow!("安装资源清单缺失"))?;
    let tag = json_string(data, "tag").unwrap_or(expected_tag);
    let manifests = data
        .get("manifests")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("安装资源清单缺少 manifests"))?;
    let mut sources = Vec::new();
    for item in manifests {
        let field = json_string(item, "matching_field")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if field.is_empty() {
            continue;
        }
        let manifest = item
            .get("manifest")
            .ok_or_else(|| anyhow!("安装资源清单不完整"))?;
        let manifest_id = json_string(manifest, "id").ok_or_else(|| anyhow!("清单缺少 id"))?;
        let checksum = json_string(manifest, "checksum").unwrap_or_default();
        let compressed_size = json_u64(manifest, "compressed_size");
        let manifest_download = item
            .get("manifest_download")
            .ok_or_else(|| anyhow!("清单缺少 manifest_download"))?;
        let manifest_url_prefix = json_string(manifest_download, "url_prefix")
            .ok_or_else(|| anyhow!("清单缺少下载地址"))?;
        let manifest_url_suffix = json_string(manifest_download, "url_suffix").unwrap_or_default();
        let chunk_download = item
            .get("chunk_download")
            .ok_or_else(|| anyhow!("清单缺少 chunk_download"))?;
        let chunk_url_prefix = json_string(chunk_download, "url_prefix")
            .ok_or_else(|| anyhow!("清单缺少区块下载地址"))?;
        let chunk_url_suffix = json_string(chunk_download, "url_suffix").unwrap_or_default();
        sources.push(InstallSource {
            field,
            manifest_id,
            checksum,
            compressed_size,
            manifest_url_prefix,
            manifest_url_suffix,
            chunk_url_prefix,
            chunk_url_suffix,
        });
    }
    if sources.is_empty() {
        bail!("安装资源清单为空");
    }
    Ok(InstallTarget { tag, manifests: sources })
}

fn parse_install_manifest(bytes: &[u8]) -> Result<Vec<DownloadFile>> {
    let proto = InstallManifestProto::decode(bytes).context("解析安装清单失败")?;
    Ok(proto
        .files
        .into_iter()
        .filter(|file| !file.is_folder && !file.path.is_empty() && file.size > 0)
        .map(|file| DownloadFile {
            path: file.path,
            size: file.size,
            checksum: file.checksum,
            chunks: file
                .chunks
                .into_iter()
                .map(|chunk| DownloadChunk {
                    id: chunk.id,
                    compressed_size: chunk.compressed_size,
                    url: String::new(),
                })
                .collect(),
            url_prefix: String::new(),
            url_suffix: String::new(),
        })
        .collect())
}

fn load_install_files(target: &InstallTarget, language: &str) -> Result<Vec<DownloadFile>> {
    let agent = http_agent(Duration::from_secs(180));
    let mut files = Vec::new();
    for source in &target.manifests {
        // 只安装游戏本体与所选语音包。
        if source.field != "game" && source.field != language {
            continue;
        }
        let url = format!(
            "{}/{}{}",
            source.manifest_url_prefix.trim_end_matches('/'),
            source.manifest_id,
            source.manifest_url_suffix
        );
        let compressed = get_bytes(&agent, &url)
            .with_context(|| format!("下载安装清单失败: {}", source.manifest_id))?;
        if source.compressed_size != 0 && compressed.len() as u64 != source.compressed_size {
            bail!("安装清单大小不正确: {}", source.manifest_id);
        }
        let decoded = zstd::stream::decode_all(compressed.as_slice())
            .with_context(|| format!("解压安装清单失败: {}", source.manifest_id))?;
        if !source.checksum.is_empty()
            && !game_update::md5_hex_bytes(&decoded).eq_ignore_ascii_case(&source.checksum)
        {
            bail!("安装清单校验失败: {}", source.manifest_id);
        }
        let mut entries = parse_install_manifest(&decoded)?;
        for file in &mut entries {
            file.url_prefix = source.chunk_url_prefix.clone();
            file.url_suffix = source.chunk_url_suffix.clone();
            for chunk in &mut file.chunks {
                chunk.url = format!(
                    "{}/{}{}",
                    source.chunk_url_prefix.trim_end_matches('/'),
                    chunk.id,
                    source.chunk_url_suffix
                );
            }
        }
        files.extend(entries);
    }
    Ok(files)
}

fn safe_join(root: &Path, relative: &str) -> Result<PathBuf> {
    let mut out = root.to_path_buf();
    for part in relative.replace('\\', "/").split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains(':') {
            bail!("无效的安装路径: {relative}");
        }
        out.push(part);
    }
    if out == root {
        bail!("无效的安装路径: {relative}");
    }
    Ok(out)
}

fn file_md5(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Md5::new();
    let mut buffer = [0u8; 256 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// 检查目录是否可作为安装目标：允许为空或只含上次中断留下的 `staging`。
pub fn validate_install_dir(dir: &Path) -> Result<()> {
    if !dir.is_dir() {
        bail!("请先选择有效的安装目录");
    }
    let entries: Vec<_> = fs::read_dir(dir)
        .with_context(|| format!("无法读取安装目录: {}", dir.display()))?
        .flatten()
        .collect();
    let only_staging = entries
        .iter()
        .all(|entry| entry.file_name().to_string_lossy().eq_ignore_ascii_case("staging"));
    if !entries.is_empty() && !only_staging {
        bail!("请选择空目录或上次中断的安装目录");
    }
    Ok(())
}

/// 安装游戏到 `install_dir`。`language` 为 `zh-cn` / `en-us` / `ja-jp` / `ko-kr`。
pub fn install_game(
    install_dir: &Path,
    scheme: &Scheme,
    language: &str,
) -> Result<String> {
    let _guard = InstallGuard::acquire()?;
    let reporter = Reporter;
    let dir = install_dir
        .canonicalize()
        .unwrap_or_else(|_| install_dir.to_path_buf());
    validate_install_dir(&dir)?;
    let kind = scheme_kind(scheme);

    reporter.stage("安装游戏", "正在获取官方版本与清单信息…");
    let target = fetch_build_sources(scheme)?;
    reporter.stage(
        "安装游戏",
        format!("正在下载 v{} 的资源清单…", target.tag),
    );
    let files = load_install_files(&target, language)?;
    if files.is_empty() {
        bail!("官方安装清单中没有可下载的文件");
    }

    let total_files = files.len();
    let total_bytes: u64 = files.iter().map(|file| file.size.max(0) as u64).sum();
    let staging = dir.join("staging");
    fs::create_dir_all(&staging)?;

    // 已存在的同大小同 MD5 文件直接复用，支持中断后继续安装。
    let done_bytes = AtomicU64::new(0);
    let mut pending = Vec::new();
    for (index, file) in files.iter().enumerate() {
        if index % 32 == 0 {
            reporter.bytes(
                "安装游戏",
                format!("正在校验已安装文件（{}/{}）…", index + 1, total_files),
                0,
                total_bytes,
            );
        }
        let destination = safe_join(&staging, &file.path)?;
        if destination.is_file() {
            let size_ok = fs::metadata(&destination)
                .map(|meta| meta.len() as i64 == file.size)
                .unwrap_or(false);
            if size_ok
                && (file.checksum.is_empty()
                    || file_md5(&destination)
                        .map(|md5| md5.eq_ignore_ascii_case(&file.checksum))
                        .unwrap_or(false))
            {
                done_bytes.fetch_add(file.size.max(0) as u64, Ordering::Relaxed);
                continue;
            }
            let _ = fs::remove_file(&destination);
        }
        pending.push(file.clone());
    }

    let pending_bytes = pending
        .iter()
        .map(|file| file.size.max(0) as u64)
        .sum::<u64>();
    reporter.bytes(
        "安装游戏",
        format!(
            "需要下载 {}（{} 个文件，已复用 {}）",
            game_update::human_size(pending_bytes),
            pending.len(),
            game_update::human_size(total_bytes.saturating_sub(pending_bytes))
        ),
        total_bytes.saturating_sub(pending_bytes),
        total_bytes,
    );
    game_update::ensure_free_space(&dir, pending_bytes)?;

    download_files(&pending, &staging, &done_bytes, total_bytes, total_files, &reporter)?;

    // 全部文件校验通过后再搬到游戏目录顶层，避免半成品污染安装目录。
    reporter.stage("安装游戏", "正在整理已下载的游戏文件…");
    for file in &files {
        let staged = safe_join(&staging, &file.path)?;
        if !staged.is_file() {
            bail!("安装文件缺失: {}", file.path);
        }
        let destination = safe_join(&dir, &file.path)?;
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        if destination.exists() {
            let _ = fs::remove_file(&destination);
        }
        fs::rename(&staged, &destination)
            .with_context(|| format!("移动安装文件失败: {}", file.path))?;
    }
    let _ = fs::remove_dir_all(&staging);

    // 写入 config.ini / gid_ver，与官方客户端保持一致。
    let config_path = dir.join(game::CONFIG_FILE);
    let config = format!(
        "[General]\nuapc={{\"hk4e_{}\":{{\"uapc\":\"\"}},\"hyp\":{{\"uapc\":\"\"}}}}\nchannel={}\nsub_channel={}\ncps={}\ngame_version={}\n",
        if scheme.is_oversea { "global" } else { "cn" },
        scheme.channel,
        scheme.sub_channel,
        if scheme.channel == 14 { "bilibili" } else { "mihoyo" },
        target.tag
    );
    fs::write(&config_path, config)?;
    let _ = fs::write(dir.join("gid_ver"), &target.tag);

    // B 站渠道需要额外 SDK 组件。
    if scheme.channel == 14 && !scheme.is_oversea {
        game::ensure_channel_sdk(&dir.join("..").join("data"), &dir, scheme)
            .context("安装渠道组件失败（文件已下载，可重试安装补齐）")?;
    }
    let _ = kind;

    reporter.stage("安装完成", format!("游戏已安装到 v{}", target.tag));
    Ok(target.tag)
}

fn download_files(
    files: &[DownloadFile],
    staging: &Path,
    done_bytes: &AtomicU64,
    total_bytes: u64,
    total_files: usize,
    reporter: &Reporter,
) -> Result<()> {
    let worker_count = 4usize.min(files.len()).max(1);
    let next_file = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let completed_files = AtomicUsize::new(0);
    let first_error: Mutex<Option<anyhow::Error>> = Mutex::new(None);

    thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                let agent = http_agent(Duration::from_secs(300));
                loop {
                    if failed.load(Ordering::Relaxed) {
                        break;
                    }
                    let index = next_file.fetch_add(1, Ordering::Relaxed);
                    let Some(file) = files.get(index) else {
                        break;
                    };
                    let result = (|| -> Result<()> {
                        let destination = safe_join(staging, &file.path)?;
                        if let Some(parent) = destination.parent() {
                            fs::create_dir_all(parent)?;
                        }
                        let temp = destination.with_extension("citlali-install.tmp");
                        let _ = fs::remove_file(&temp);
                        {
                            let mut output = File::create(&temp)?;
                            for chunk in &file.chunks {
                                let compressed = get_bytes(&agent, &chunk.url)
                                    .with_context(|| format!("下载资源失败: {}", file.path))?;
                                if chunk.compressed_size > 0
                                    && compressed.len() as i32 != chunk.compressed_size
                                {
                                    bail!("资源区块大小不正确: {}", chunk.id);
                                }
                                let data = zstd::stream::decode_all(compressed.as_slice())
                                    .with_context(|| format!("解压资源失败: {}", chunk.id))?;
                                output.write_all(&data)?;
                            }
                        }
                        let size_ok = fs::metadata(&temp)
                            .map(|meta| meta.len() as i64 == file.size)
                            .unwrap_or(false);
                        if !size_ok {
                            let _ = fs::remove_file(&temp);
                            bail!("下载文件大小不正确: {}", file.path);
                        }
                        if !file.checksum.is_empty() {
                            let actual = file_md5(&temp)?;
                            if !actual.eq_ignore_ascii_case(&file.checksum) {
                                let _ = fs::remove_file(&temp);
                                bail!("下载文件校验失败: {}", file.path);
                            }
                        }
                        if destination.exists() {
                            let _ = fs::remove_file(&destination);
                        }
                        fs::rename(&temp, &destination)?;
                        Ok(())
                    })();
                    match result {
                        Ok(()) => {
                            let done = done_bytes.fetch_add(file.size.max(0) as u64, Ordering::Relaxed)
                                + file.size.max(0) as u64;
                            let completed = completed_files.fetch_add(1, Ordering::Relaxed) + 1;
                            reporter.bytes(
                                "安装游戏",
                                format!(
                                    "正在下载游戏文件（{}/{} · {} / {}）…",
                                    completed,
                                    total_files,
                                    game_update::human_size(done.min(total_bytes)),
                                    game_update::human_size(total_bytes)
                                ),
                                done,
                                total_bytes,
                            );
                        }
                        Err(error) => {
                            failed.store(true, Ordering::Relaxed);
                            if let Ok(mut slot) = first_error.lock() {
                                if slot.is_none() {
                                    *slot = Some(error);
                                }
                            }
                            break;
                        }
                    }
                }
            });
        }
    });

    if let Some(error) = first_error.into_inner().unwrap_or(None) {
        return Err(error);
    }
    if failed.load(Ordering::Relaxed) {
        bail!("下载游戏文件失败");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_file_manifest_decodes() {
        let proto = InstallManifestProto {
            files: vec![InstallFileEntry {
                path: "YuanShen.exe".to_owned(),
                chunks: vec![InstallChunk {
                    id: "abc".to_owned(),
                    checksum: String::new(),
                    offset: 0,
                    compressed_size: 3,
                    uncompressed_size: 5,
                }],
                is_folder: false,
                size: 5,
                checksum: "md5".to_owned(),
            }],
        };
        let mut bytes = Vec::new();
        proto.encode(&mut bytes).unwrap();
        let files = parse_install_manifest(&bytes).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "YuanShen.exe");
        assert_eq!(files[0].size, 5);
        assert_eq!(files[0].chunks[0].id, "abc");
    }

    #[test]
    fn validates_safe_install_paths() {
        let root = std::env::temp_dir();
        assert!(safe_join(&root, "YuanShen_Data/file.bin").is_ok());
        assert!(safe_join(&root, "../evil.bin").is_err());
        assert!(safe_join(&root, "C:/evil.bin").is_err());
    }

    #[test]
    fn rejects_non_empty_install_dir() {
        let root = std::env::temp_dir().join(format!(
            "citlali-install-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("existing.txt"), b"x").unwrap();
        assert!(validate_install_dir(&root).is_err());
        fs::remove_file(root.join("existing.txt")).unwrap();
        assert!(validate_install_dir(&root).is_ok());
        let _ = fs::remove_dir_all(&root);
    }
}
