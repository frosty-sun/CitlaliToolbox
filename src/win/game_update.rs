//! 游戏本体更新 / 预下载。
//!
//! 思路参考 Genshin-Valhalla 的 GameUpdate 模块：向官方 HYP 接口查询正式版与预下载版本，
//! 通过 Sophon 清单对比本地版本与目标版本，只下载有变化的区块；预下载只写入游戏目录的
//! `chunk` 缓存，更新/合并时再基于旧文件拼装新文件并回写版本号。
//!
//! 与参考实现相比，这里没有实现 `ldiff` 二进制补丁（getPatchBuild），统一使用清单区块差分；
//! 如果旧版本清单不可用，会退化为校验本地文件并补下缺失/损坏的资源。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use md5::{Digest, Md5};
use prost::Message;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use xxhash_rust::xxh64::xxh64;

use crate::win::game::{read_ini, GameInfo};

const USER_AGENT: &str = "CitlaliToolbox/0.3";
const CONCURRENT_DOWNLOADS: usize = 8;
const HTTP_TIMEOUT: Duration = Duration::from_secs(180);
const CHUNK_DIR: &str = "chunk";
const UPDATE_DIR: &str = "GameUpdate";
const PREVIEW_FILE: &str = "preview.json";
const TEMP_SUFFIX: &str = ".citlali-update.tmp";
const SCRIPT_VERSION_REL: &str = "Persistent\\ScriptVersion";

/// 游戏语音包目录名与官方清单 `matching_field` 的对应关系。
const VOICE_FIELDS: &[(&str, &str)] = &[
    ("Chinese", "zh-cn"),
    ("English(US)", "en-us"),
    ("Japanese", "ja-jp"),
    ("Korean", "ko-kr"),
];

// ---------------------------------------------------------------------------
// 官方接口数据结构
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq, Message)]
struct SophonManifestProto {
    #[prost(message, repeated, tag = "1")]
    assets: Vec<AssetProperty>,
}

#[derive(Clone, PartialEq, Message)]
struct AssetProperty {
    #[prost(string, tag = "1")]
    asset_name: String,
    #[prost(message, repeated, tag = "2")]
    asset_chunks: Vec<AssetChunk>,
    #[prost(int32, tag = "3")]
    asset_type: i32,
    #[prost(int64, tag = "4")]
    asset_size: i64,
    #[prost(string, tag = "5")]
    asset_hash_md5: String,
}

#[derive(Clone, PartialEq, Message)]
struct AssetChunk {
    #[prost(string, tag = "1")]
    chunk_name: String,
    #[prost(string, tag = "2")]
    chunk_decompressed_hash_md5: String,
    #[prost(int64, tag = "3")]
    chunk_on_file_offset: i64,
    #[prost(int64, tag = "4")]
    chunk_size: i64,
    #[prost(int64, tag = "5")]
    chunk_size_decompressed: i64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerKind {
    ChineseOfficial,
    ChineseBilibili,
    Oversea,
}

impl ServerKind {
    pub fn from_info(info: &GameInfo) -> Self {
        if info.is_oversea {
            Self::Oversea
        } else if info.channel == 14 {
            Self::ChineseBilibili
        } else {
            Self::ChineseOfficial
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::ChineseOfficial => "cn",
            Self::ChineseBilibili => "bili",
            Self::Oversea => "os",
        }
    }

    fn launcher_id(self) -> &'static str {
        match self {
            Self::ChineseOfficial => "jGHBHlcOq1",
            Self::ChineseBilibili => "umfgRO5gh5",
            Self::Oversea => "VYTpXlbWo8",
        }
    }

    fn game_id(self) -> &'static str {
        match self {
            Self::ChineseOfficial => "1Z8W5NHUQb",
            Self::ChineseBilibili => "T2S0Gz4Dr2",
            Self::Oversea => "gopR6Cufr3",
        }
    }

    fn hyp_api(self) -> &'static str {
        match self {
            Self::Oversea => "https://sg-hyp-api.hoyoverse.com/hyp/hyp-connect/api",
            _ => "https://hyp-api.mihoyo.com/hyp/hyp-connect/api",
        }
    }

    fn sophon_api(self) -> &'static str {
        match self {
            Self::Oversea => "https://sg-downloader-api.hoyoverse.com/downloader/sophon_chunk/api",
            _ => "https://downloader-api.mihoyo.com/downloader/sophon_chunk/api",
        }
    }
}

#[derive(Clone, Debug, Default)]
struct Branch {
    tag: String,
    package_id: String,
    password: String,
    branch: String,
    build_url: String,
}

#[derive(Clone, Debug)]
struct Branches {
    main: Branch,
    predownload: Option<Branch>,
}

#[derive(Clone, Debug)]
struct ManifestSource {
    manifest_id: String,
    checksum: String,
    compressed_size: u64,
    manifest_url_prefix: String,
    manifest_url_suffix: String,
    chunk_url_prefix: String,
    chunk_url_suffix: String,
}

#[derive(Clone, Debug)]
struct BuildSources {
    tag: String,
    manifests: HashMap<String, ManifestSource>,
}

struct LoadedManifest {
    #[allow(dead_code)]
    source: ManifestSource,
    proto: SophonManifestProto,
}

// ---------------------------------------------------------------------------
// 版本号
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct GameVersion {
    pub parts: [u32; 4],
}

pub fn parse_version(text: &str) -> Option<GameVersion> {
    let cleaned = text.trim().trim_start_matches(['v', 'V']);
    if cleaned.is_empty() {
        return None;
    }
    let mut parts = cleaned.split('.');
    let mut out = [0u32; 4];
    for (index, slot) in out.iter_mut().enumerate() {
        let Some(part) = parts.next() else {
            break;
        };
        let digits: String = part
            .chars()
            .take_while(|ch| ch.is_ascii_digit())
            .collect();
        if digits.is_empty() {
            return None;
        }
        *slot = digits.parse().ok()?;
        if index == 3 {
            break;
        }
    }
    Some(GameVersion { parts: out })
}

impl GameVersion {
    pub fn display(&self) -> String {
        if self.parts[3] != 0 {
            format!(
                "{}.{}.{}.{}",
                self.parts[0], self.parts[1], self.parts[2], self.parts[3]
            )
        } else {
            format!("{}.{}.{}", self.parts[0], self.parts[1], self.parts[2])
        }
    }
}

fn same_version(left: &str, right: &str) -> bool {
    match (parse_version(left), parse_version(right)) {
        (Some(a), Some(b)) => a == b,
        _ => left.trim().eq_ignore_ascii_case(right.trim()),
    }
}

// ---------------------------------------------------------------------------
// 对外状态
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GameUpdateCheck {
    pub local_version: String,
    pub release_version: Option<String>,
    /// 预下载版本（仅当其高于正式版时存在）
    pub predownload_version: Option<String>,
    pub update_available: bool,
    /// 可下载的预下载目标（预下载版本高于当前本地版本）
    pub preview_target: Option<String>,
    /// 本地缓存中可用的目标版本（可能是当前预下载版本，或已转正的正式版）
    pub cached_target: Option<String>,
    pub cache_ready: bool,
    pub checked_at: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProgressSnapshot {
    pub busy: bool,
    pub stage: String,
    pub message: String,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub percent: Option<u8>,
}

static PROGRESS: OnceLock<Mutex<ProgressSnapshot>> = OnceLock::new();
static BUSY: AtomicBool = AtomicBool::new(false);

fn progress_cell() -> &'static Mutex<ProgressSnapshot> {
    PROGRESS.get_or_init(|| Mutex::new(ProgressSnapshot::default()))
}

pub fn progress() -> ProgressSnapshot {
    progress_cell()
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_default()
}

pub fn is_busy() -> bool {
    BUSY.load(Ordering::SeqCst)
}

struct OpGuard;

impl OpGuard {
    fn acquire() -> Result<Self> {
        if BUSY
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            bail!("已有游戏更新任务正在进行中");
        }
        if let Ok(mut guard) = progress_cell().lock() {
            *guard = ProgressSnapshot {
                busy: true,
                ..Default::default()
            };
        }
        Ok(Self)
    }
}

impl Drop for OpGuard {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::SeqCst);
        if let Ok(mut guard) = progress_cell().lock() {
            guard.busy = false;
        }
    }
}

pub(crate) struct Reporter;

impl Reporter {
    pub(crate) fn stage(&self, stage: &str, message: impl Into<String>) {
        if let Ok(mut guard) = progress_cell().lock() {
            guard.busy = true;
            guard.stage = stage.to_owned();
            guard.message = message.into();
            guard.done_bytes = 0;
            guard.total_bytes = 0;
            guard.percent = None;
        }
    }

    pub(crate) fn bytes(&self, stage: &str, message: impl Into<String>, done: u64, total: u64) {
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

    pub(crate) fn file(&self, stage: &str, message: impl Into<String>, done: usize, total: usize) {
        if let Ok(mut guard) = progress_cell().lock() {
            guard.busy = true;
            guard.stage = stage.to_owned();
            guard.message = message.into();
            guard.done_bytes = 0;
            guard.total_bytes = 0;
            guard.percent = if total > 0 {
                Some((done.min(total) * 100 / total) as u8)
            } else {
                None
            };
        }
    }
}

// ---------------------------------------------------------------------------
// 缓存文件
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PreviewCache {
    game_dir: String,
    server: ServerKind,
    local_version: String,
    target_version: String,
    fields: Vec<String>,
    /// 合并所需区块：区块名 -> 压缩后大小
    blocks: BTreeMap<String, u64>,
    updated_at: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct BranchCache {
    release: String,
    predownload: Option<String>,
    checked_at: i64,
}

fn update_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(UPDATE_DIR)
}

fn preview_path(data_dir: &Path) -> PathBuf {
    update_dir(data_dir).join(PREVIEW_FILE)
}

fn branch_cache_path(data_dir: &Path, kind: ServerKind) -> PathBuf {
    update_dir(data_dir).join(format!("branches-{}.json", kind.key()))
}

fn read_preview(data_dir: &Path) -> Option<PreviewCache> {
    let text = fs::read_to_string(preview_path(data_dir)).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

fn save_preview(data_dir: &Path, preview: &PreviewCache) -> Result<()> {
    let text = serde_json::to_string_pretty(preview)?;
    write_atomic(&preview_path(data_dir), text.as_bytes())
}

// ---------------------------------------------------------------------------
// HTTP 与官方接口
// ---------------------------------------------------------------------------

fn encode_query(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn new_agent(timeout: Duration) -> ureq::Agent {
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

fn http_get_bytes(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>> {
    let mut response = agent
        .get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|error| anyhow!("网络请求失败: {error}"))?;
    let mut reader = response.body_mut().as_reader();
    let mut data = Vec::new();
    reader
        .read_to_end(&mut data)
        .map_err(|error| anyhow!("读取响应失败: {error}"))?;
    Ok(data)
}

fn http_get_bytes_retry(agent: &ureq::Agent, url: &str, attempts: usize) -> Result<Vec<u8>> {
    let mut last_error = String::new();
    for attempt in 0..attempts {
        match http_get_bytes(agent, url) {
            Ok(data) => return Ok(data),
            Err(error) => {
                last_error = error.to_string();
                if attempt + 1 < attempts {
                    thread::sleep(Duration::from_millis(600 * (attempt as u64 + 1)));
                }
            }
        }
    }
    bail!("{last_error}");
}

fn get_json(agent: &ureq::Agent, url: &str, context: &str) -> Result<Value> {
    let data = http_get_bytes_retry(agent, url, 3).with_context(|| context.to_owned())?;
    serde_json::from_slice(&data).with_context(|| format!("{context}：解析响应失败"))
}

fn ensure_retcode_zero(value: &Value, context: &str) -> Result<()> {
    let retcode = value.get("retcode").and_then(Value::as_i64).unwrap_or(-1);
    if retcode != 0 {
        let message = value
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("未知错误");
        bail!("{context}：{message} (retcode={retcode})");
    }
    Ok(())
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

fn parse_branch(value: &Value) -> Result<Branch> {
    let tag = json_string(value, "tag").ok_or_else(|| anyhow!("分支信息缺少版本号"))?;
    let package_id =
        json_string(value, "package_id").ok_or_else(|| anyhow!("分支信息缺少 package_id"))?;
    let password = json_string(value, "password").unwrap_or_default();
    let branch = json_string(value, "branch").unwrap_or_default();
    let build_url = json_string(value, "build_url").unwrap_or_default();
    Ok(Branch {
        tag,
        package_id,
        password,
        branch,
        build_url,
    })
}

fn fetch_branches(kind: ServerKind) -> Result<Branches> {
    let url = format!(
        "{}/getGameBranches?launcher_id={}&game_ids%5B%5D={}",
        kind.hyp_api(),
        encode_query(kind.launcher_id()),
        encode_query(kind.game_id())
    );
    let agent = new_agent(Duration::from_secs(45));
    let value = get_json(&agent, &url, "获取游戏版本信息失败")?;
    ensure_retcode_zero(&value, "获取游戏版本信息失败")?;
    let branches = value
        .get("data")
        .and_then(|data| data.get("game_branches"))
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("获取游戏版本信息失败：响应中缺少 game_branches"))?;
    let entry = branches
        .iter()
        .find(|item| {
            item.get("game")
                .and_then(|game| game.get("id"))
                .and_then(Value::as_str)
                == Some(kind.game_id())
        })
        .or_else(|| branches.first())
        .ok_or_else(|| anyhow!("获取游戏版本信息失败：未找到对应游戏"))?;
    let main_value = entry
        .get("main")
        .filter(|value| value.is_object())
        .ok_or_else(|| anyhow!("获取游戏版本信息失败：未找到正式版本分支"))?;
    let main = parse_branch(main_value)?;
    let predownload = entry
        .get("pre_download")
        .filter(|value| value.is_object())
        .map(parse_branch)
        .transpose()?;
    Ok(Branches { main, predownload })
}

fn fetch_build_request(
    kind: ServerKind,
    branch: &Branch,
    is_predownload: bool,
    tag: Option<&str>,
) -> Result<BuildSources> {
    let url = if !branch.build_url.is_empty() && tag.is_none() {
        branch.build_url.clone()
    } else {
        let branch_name = if !branch.branch.is_empty() {
            branch.branch.clone()
        } else if is_predownload {
            "predownload".to_owned()
        } else {
            "main".to_owned()
        };
        let mut url = format!(
            "{}/getBuild?branch={}&package_id={}&password={}",
            kind.sophon_api(),
            encode_query(&branch_name),
            encode_query(&branch.package_id),
            encode_query(&branch.password)
        );
        if let Some(tag) = tag {
            if !tag.is_empty() {
                url.push_str("&tag=");
                url.push_str(&encode_query(tag));
            }
        }
        url
    };
    let agent = new_agent(Duration::from_secs(45));
    let value = get_json(&agent, &url, "获取游戏资源清单信息失败")?;
    ensure_retcode_zero(&value, "获取游戏资源清单信息失败")?;
    let data = value
        .get("data")
        .filter(|value| value.is_object())
        .ok_or_else(|| anyhow!("获取游戏资源清单信息失败：响应中缺少 data"))?;
    let returned_tag = json_string(data, "tag").unwrap_or_default();
    let list = data
        .get("manifests")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("获取游戏资源清单信息失败：响应中缺少 manifests"))?;
    let mut manifests = HashMap::new();
    for item in list {
        let field = json_string(item, "matching_field")
            .or_else(|| json_string(item, "category_id"))
            .unwrap_or_default()
            .to_ascii_lowercase();
        if field.is_empty() {
            continue;
        }
        let manifest = item
            .get("manifest")
            .ok_or_else(|| anyhow!("资源清单信息不完整：缺少 manifest"))?;
        let manifest_id = json_string(manifest, "id")
            .ok_or_else(|| anyhow!("资源清单信息不完整：缺少 id"))?;
        let checksum = json_string(manifest, "checksum").unwrap_or_default();
        let compressed_size = json_u64(manifest, "compressed_size");
        let manifest_download = item
            .get("manifest_download")
            .ok_or_else(|| anyhow!("资源清单信息不完整：缺少 manifest_download"))?;
        let manifest_url_prefix = json_string(manifest_download, "url_prefix")
            .ok_or_else(|| anyhow!("资源清单信息不完整：缺少清单下载地址"))?;
        let manifest_url_suffix =
            json_string(manifest_download, "url_suffix").unwrap_or_default();
        let chunk_download = item
            .get("chunk_download")
            .ok_or_else(|| anyhow!("资源清单信息不完整：缺少 chunk_download"))?;
        let chunk_url_prefix = json_string(chunk_download, "url_prefix")
            .ok_or_else(|| anyhow!("资源清单信息不完整：缺少区块下载地址"))?;
        let chunk_url_suffix = json_string(chunk_download, "url_suffix").unwrap_or_default();
        manifests.insert(
            field,
            ManifestSource {
                manifest_id,
                checksum,
                compressed_size,
                manifest_url_prefix,
                manifest_url_suffix,
                chunk_url_prefix,
                chunk_url_suffix,
            },
        );
    }
    if manifests.is_empty() {
        bail!("获取游戏资源清单信息失败：未返回任何清单");
    }
    Ok(BuildSources {
        tag: returned_tag,
        manifests,
    })
}

fn fetch_target_build(
    kind: ServerKind,
    branch: &Branch,
    is_predownload: bool,
    expected_tag: &str,
) -> Result<BuildSources> {
    let mut attempts: Vec<Option<&str>> = Vec::new();
    if !branch.build_url.is_empty() {
        attempts.push(None);
    }
    if !expected_tag.trim().is_empty() {
        attempts.push(Some(expected_tag));
    }
    if attempts.last().copied().flatten().is_some() {
        attempts.push(None);
    }
    let mut last_error = None;
    for tag in attempts {
        match fetch_build_request(kind, branch, is_predownload, tag) {
            Ok(sources) => {
                if same_version(&sources.tag, expected_tag) {
                    return Ok(sources);
                }
                last_error = Some(anyhow!(
                    "官方返回的版本（{}）与目标版本（{}）不一致",
                    sources.tag,
                    expected_tag
                ));
            }
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow!("获取官方资源清单失败")))
}

fn fetch_manifests(
    agent: &ureq::Agent,
    sources: &BuildSources,
    fields: &[String],
) -> Result<HashMap<String, LoadedManifest>> {
    let mut result = HashMap::new();
    for field in fields {
        let key = field.to_ascii_lowercase();
        let source = sources.manifests.get(&key).ok_or_else(|| {
            anyhow!("官方资源清单缺少分类「{field}」，无法更新")
        })?;
        let url = format!(
            "{}/{}{}",
            source.manifest_url_prefix.trim_end_matches('/'),
            source.manifest_id,
            source.manifest_url_suffix
        );
        let compressed = http_get_bytes_retry(agent, &url, 3)
            .with_context(|| format!("下载资源清单失败: {}", source.manifest_id))?;
        if source.compressed_size != 0 && compressed.len() as u64 != source.compressed_size {
            bail!(
                "资源清单大小不正确: {}（期望 {}，实际 {}）",
                source.manifest_id,
                source.compressed_size,
                compressed.len()
            );
        }
        let decoded = zstd::stream::decode_all(compressed.as_slice())
            .with_context(|| format!("解压资源清单失败: {}", source.manifest_id))?;
        if !source.checksum.is_empty() {
            let actual = md5_hex_bytes(&decoded);
            if !actual.eq_ignore_ascii_case(&source.checksum) {
                bail!("资源清单校验失败: {}", source.manifest_id);
            }
        }
        let proto = SophonManifestProto::decode(decoded.as_slice())
            .with_context(|| format!("解析资源清单失败: {}", source.manifest_id))?;
        result.insert(
            key,
            LoadedManifest {
                source: source.clone(),
                proto,
            },
        );
    }
    Ok(result)
}

fn fetch_local_manifests(
    kind: ServerKind,
    main_branch: &Branch,
    local_version: &str,
    fields: &[String],
) -> Result<HashMap<String, LoadedManifest>> {
    let sources = fetch_build_request(kind, main_branch, false, Some(local_version))?;
    if !same_version(&sources.tag, local_version) {
        bail!(
            "官方未提供本地版本 {} 的资源清单（返回 {}）",
            local_version,
            sources.tag
        );
    }
    let agent = new_agent(HTTP_TIMEOUT);
    fetch_manifests(&agent, &sources, fields)
}

// ---------------------------------------------------------------------------
// 哈希、路径与区块
// ---------------------------------------------------------------------------

pub(crate) fn md5_hex_bytes(data: &[u8]) -> String {
    let mut hasher = Md5::new();
    hasher.update(data);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn md5_file(path: &Path) -> Result<String> {
    let mut file = File::open(path).with_context(|| format!("无法读取文件: {}", path.display()))?;
    let mut hasher = Md5::new();
    let mut buffer = [0u8; 256 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .with_context(|| format!("读取文件失败: {}", path.display()))?;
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

fn file_xxh64_hex(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut buffer = [0u8; 256 * 1024];
    let mut hasher = xxhash_rust::xxh64::Xxh64::new(0);
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:016x}", hasher.digest()))
}

fn hash_prefix(name: &str) -> &str {
    name.split('_').next().unwrap_or_default()
}

fn chunk_name_matches_hash(name: &str, bytes: &[u8]) -> bool {
    let actual = format!("{:016x}", xxh64(bytes, 0));
    actual.eq_ignore_ascii_case(hash_prefix(name))
}

fn validate_block_name(name: &str) -> Result<()> {
    let bytes = name.as_bytes();
    if bytes.len() != 49
        || bytes[16] != b'_'
        || !bytes[..16].iter().all(|b| b.is_ascii_hexdigit())
        || !bytes[17..].iter().all(|b| b.is_ascii_hexdigit())
    {
        bail!("无效的资源区块名称: {name}");
    }
    Ok(())
}

fn safe_relative(asset_name: &str) -> Result<PathBuf> {
    let mut out = PathBuf::new();
    for component in Path::new(asset_name).components() {
        match component {
            Component::Normal(part) => out.push(part),
            _ => bail!("无效的游戏资源路径: {asset_name}"),
        }
    }
    if out.as_os_str().is_empty() {
        bail!("无效的游戏资源路径: {asset_name}");
    }
    Ok(out)
}

fn join_asset_path(root: &Path, asset_name: &str) -> Result<PathBuf> {
    Ok(root.join(safe_relative(asset_name)?))
}

fn temp_path_for(dest: &Path) -> Result<PathBuf> {
    let file_name = dest
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow!("无效的文件路径: {}", dest.display()))?;
    Ok(dest.with_file_name(format!("{file_name}{TEMP_SUFFIX}")))
}

fn same_path(left: &Path, right: &Path) -> bool {
    match (fs::canonicalize(left), fs::canonicalize(right)) {
        (Ok(a), Ok(b)) => a == b,
        _ => {
            let normalize = |path: &Path| {
                path.to_string_lossy()
                    .replace('/', "\\")
                    .trim_end_matches('\\')
                    .to_ascii_lowercase()
            };
            normalize(left) == normalize(right)
        }
    }
}

fn same_fields(left: &[String], right: &[String]) -> bool {
    let a: HashSet<String> = left.iter().map(|s| s.to_ascii_lowercase()).collect();
    let b: HashSet<String> = right.iter().map(|s| s.to_ascii_lowercase()).collect();
    a == b
}

// ---------------------------------------------------------------------------
// 本地游戏状态
// ---------------------------------------------------------------------------

/// 读取当前游戏版本：优先 config.ini 的 `game_version`，其次 ScriptVersion。
pub fn read_local_version(game_dir: &Path, info: &GameInfo) -> Option<String> {
    if let Ok(ini) = read_ini(&game_dir.join(crate::win::game::CONFIG_FILE)) {
        if let Some(version) = ini
            .get("game_version")
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
        {
            return Some(version);
        }
    }
    if let Some(version) = info
        .config_version
        .clone()
        .filter(|value| !value.trim().is_empty())
    {
        return Some(version);
    }
    if let Some(version) = info
        .installed_version
        .clone()
        .filter(|value| !value.trim().is_empty())
    {
        return Some(version);
    }
    let script = game_dir
        .join(if info.is_oversea {
            "GenshinImpact_Data"
        } else {
            "YuanShen_Data"
        })
        .join(SCRIPT_VERSION_REL);
    fs::read_to_string(script)
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn has_voice_packages(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry
            .path()
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.eq_ignore_ascii_case("pck"))
            .unwrap_or(false)
    })
}

fn installed_fields(game_dir: &Path, info: &GameInfo) -> Vec<String> {
    let data_name = if info.is_oversea {
        "GenshinImpact_Data"
    } else {
        "YuanShen_Data"
    };
    let data = game_dir.join(data_name);
    let streaming = data.join("StreamingAssets").join("AudioAssets");
    let persistent = data.join("Persistent").join("AudioAssets");
    let mut fields = vec!["game".to_owned()];
    for (folder, field) in VOICE_FIELDS {
        let marker = game_dir.join(format!("Audio_{folder}_pkg_version"));
        if has_voice_packages(&streaming.join(folder))
            || has_voice_packages(&persistent.join(folder))
            || marker.is_file()
        {
            fields.push((*field).to_owned());
        }
    }
    fields
}

/// 检测游戏进程是否正在运行（不仅是本程序启动的进程）。
pub fn game_process_running(info: &GameInfo) -> bool {
    if crate::win::game::is_running() {
        return true;
    }
    let own_name = info
        .exe_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let Ok(output) = std::process::Command::new("tasklist")
            .args(["/FO", "CSV", "/NH"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        else {
            return false;
        };
        let text = String::from_utf8_lossy(&output.stdout).to_ascii_lowercase();
        let expected = if own_name.is_empty() {
            vec!["\"yuanshen.exe\"".to_owned(), "\"genshinimpact.exe\"".to_owned()]
        } else {
            vec![format!("\"{own_name}\"")]
        };
        expected.iter().any(|needle| text.contains(needle))
    }
    #[cfg(not(windows))]
    {
        let _ = own_name;
        false
    }
}

/// 回写游戏版本号到 config.ini（General 段）与 ScriptVersion。
fn write_game_version(game_dir: &Path, info: &GameInfo, tag: &str) -> Result<()> {
    let config_path = game_dir.join(crate::win::game::CONFIG_FILE);
    let text = fs::read_to_string(&config_path)
        .with_context(|| format!("读取 {} 失败", config_path.display()))?;
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.lines().map(ToOwned::to_owned).collect();
    let mut section = String::new();
    let mut found_section = false;
    let mut updated = false;
    for line in lines.iter_mut() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed[1..trimmed.len() - 1].trim().to_owned();
            if section.eq_ignore_ascii_case("General") {
                found_section = true;
            }
            continue;
        }
        if section.eq_ignore_ascii_case("General") {
            if let Some((key, _)) = trimmed.split_once('=') {
                if key.trim().eq_ignore_ascii_case("game_version") {
                    let indent_len = line.len() - line.trim_start().len();
                    *line = format!("{}{}={}", &line[..indent_len], key.trim(), tag);
                    updated = true;
                }
            }
        }
    }
    if !found_section {
        lines.push("[General]".to_owned());
        lines.push(format!("game_version={tag}"));
    } else if !updated {
        // 在 General 段末尾插入
        let mut insert_at = lines.len();
        let mut in_general = false;
        for (index, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                if in_general {
                    insert_at = index;
                    break;
                }
                in_general = trimmed[1..trimmed.len() - 1]
                    .trim()
                    .eq_ignore_ascii_case("General");
            }
        }
        lines.insert(insert_at, format!("game_version={tag}"));
    }
    let mut out = lines.join(newline);
    out.push_str(newline);
    fs::write(&config_path, out)
        .with_context(|| format!("写入 {} 失败", config_path.display()))?;

    let script_path = game_dir
        .join(if info.is_oversea {
            "GenshinImpact_Data"
        } else {
            "YuanShen_Data"
        })
        .join(SCRIPT_VERSION_REL);
    if script_path.parent().map(|parent| parent.is_dir()).unwrap_or(false) {
        let _ = fs::write(&script_path, format!("{tag}\n"));
    }

    let read_back = read_ini(&config_path)
        .ok()
        .and_then(|ini| ini.get("game_version").cloned())
        .unwrap_or_default();
    if !same_version(&read_back, tag) {
        bail!("无法确认游戏版本已写入 config.ini");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 更新检查
// ---------------------------------------------------------------------------

/// 检查官方正式版与预下载版本。
pub fn check(data_dir: &Path, info: &GameInfo) -> Result<GameUpdateCheck> {
    let local = read_local_version(&info.game_dir, info)
        .ok_or_else(|| anyhow!("无法读取当前游戏版本，请确认游戏文件完整"))?;
    let kind = ServerKind::from_info(info);
    let branches = fetch_branches(kind)?;
    let release = branches.main.tag.trim().to_owned();
    if parse_version(&release).is_none() {
        bail!("官方返回了无效的版本号: {release}");
    }
    let predownload = branches
        .predownload
        .as_ref()
        .map(|branch| branch.tag.trim().to_owned())
        .filter(|tag| !tag.is_empty());
    let checked_at = chrono::Utc::now().timestamp();
    let cache = BranchCache {
        release: release.clone(),
        predownload: predownload.clone(),
        checked_at,
    };
    if let Ok(text) = serde_json::to_string(&cache) {
        let _ = write_atomic(&branch_cache_path(data_dir, kind), text.as_bytes());
    }
    Ok(assemble_check(
        data_dir,
        info,
        kind,
        &local,
        Some(&release),
        predownload.as_deref(),
        checked_at,
    ))
}

/// 使用上次检查结果快速恢复展示（不发起网络请求）。
pub fn load_cached_check(data_dir: &Path, info: &GameInfo) -> Option<GameUpdateCheck> {
    let local = read_local_version(&info.game_dir, info)?;
    let kind = ServerKind::from_info(info);
    let text = fs::read_to_string(branch_cache_path(data_dir, kind)).ok()?;
    let cache: BranchCache = serde_json::from_str(&text).ok()?;
    let release = cache.release.trim();
    if release.is_empty() {
        return None;
    }
    Some(assemble_check(
        data_dir,
        info,
        kind,
        &local,
        Some(release),
        cache.predownload.as_deref(),
        cache.checked_at,
    ))
}

fn assemble_check(
    data_dir: &Path,
    info: &GameInfo,
    kind: ServerKind,
    local: &str,
    release: Option<&str>,
    predownload_raw: Option<&str>,
    checked_at: i64,
) -> GameUpdateCheck {
    let local_v = parse_version(local);
    let release = release.map(str::trim).filter(|text| !text.is_empty());
    let release_v = release.and_then(parse_version);
    let pre_raw = predownload_raw.map(str::trim).filter(|text| !text.is_empty());
    let pre_v = pre_raw.and_then(parse_version);

    let update_available = match (release_v, local_v) {
        (Some(release), Some(local)) => release > local,
        _ => false,
    };
    // 预下载版本必须高于正式版才算有效预下载
    let predownload_version = match (pre_raw, pre_v, release_v) {
        (Some(raw), Some(pre), Some(release)) if pre > release => Some(raw.to_owned()),
        _ => None,
    };
    let preview_target = match (pre_raw, pre_v, release_v, local_v) {
        (Some(raw), Some(pre), Some(release), Some(local)) if pre > release && pre > local => {
            Some(raw.to_owned())
        }
        _ => None,
    };

    let mut cached_target = None;
    let mut cache_ready = false;
    if let Some(cache) = read_preview(data_dir) {
        let fields = installed_fields(&info.game_dir, info);
        let cache_target_v = parse_version(&cache.target_version);
        let target_ok = match (cache_target_v, local_v) {
            (Some(target), Some(local)) if target > local => {
                let is_release = release_v.map(|release| release == target).unwrap_or(false);
                let is_preview =
                    preview_target.as_deref().and_then(parse_version) == Some(target);
                is_release || is_preview
            }
            _ => false,
        };
        let fields_ok = same_fields(&cache.fields, &fields);
        if same_path(Path::new(&cache.game_dir), &info.game_dir)
            && cache.server == kind
            && same_version(&cache.local_version, local)
            && fields_ok
            && target_ok
        {
            cached_target = Some(cache.target_version.clone());
            cache_ready = blocks_available(&info.game_dir.join(CHUNK_DIR), &cache.blocks);
        }
    }

    GameUpdateCheck {
        local_version: local.to_owned(),
        release_version: release.map(ToOwned::to_owned),
        predownload_version,
        update_available,
        preview_target,
        cached_target,
        cache_ready,
        checked_at,
    }
}

fn blocks_available(chunk_dir: &Path, blocks: &BTreeMap<String, u64>) -> bool {
    if blocks.is_empty() {
        return true;
    }
    let Ok(entries) = fs::read_dir(chunk_dir) else {
        return false;
    };
    let mut files: HashMap<String, u64> = HashMap::new();
    for entry in entries.flatten() {
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                files.insert(
                    entry.file_name().to_string_lossy().into_owned(),
                    meta.len(),
                );
            }
        }
    }
    blocks
        .iter()
        .all(|(name, size)| files.get(name).map(|len| len == size).unwrap_or(false))
}

// ---------------------------------------------------------------------------
// 清单差分计划
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ChunkInfo {
    name: String,
    md5: String,
    offset: i64,
    compressed_size: i64,
    decompressed_size: i64,
}

#[derive(Clone)]
struct AssetInfo {
    name: String,
    size: i64,
    md5: String,
    chunks: Vec<ChunkInfo>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpKind {
    Add,
    Modify,
    Delete,
}

struct AssetOp {
    kind: OpKind,
    old_name: Option<String>,
    old_chunks: HashMap<String, ChunkInfo>,
    new: Option<AssetInfo>,
    chunk_prefix: String,
    chunk_suffix: String,
}

#[derive(Clone)]
struct DownloadChunk {
    name: String,
    url: String,
    size: u64,
}

fn asset_info(asset: &AssetProperty) -> Result<AssetInfo> {
    if asset.asset_size < 0 {
        bail!("资源信息不完整: {}", asset.asset_name);
    }
    let mut chunks = Vec::with_capacity(asset.asset_chunks.len());
    for chunk in &asset.asset_chunks {
        if chunk.chunk_name.is_empty() {
            bail!("资源区块信息不完整: {}", asset.asset_name);
        }
        validate_block_name(&chunk.chunk_name)?;
        if chunk.chunk_on_file_offset < 0
            || chunk.chunk_size < 0
            || chunk.chunk_size_decompressed < 0
        {
            bail!("资源区块信息无效: {}", chunk.chunk_name);
        }
        chunks.push(ChunkInfo {
            name: chunk.chunk_name.clone(),
            md5: chunk.chunk_decompressed_hash_md5.to_ascii_lowercase(),
            offset: chunk.chunk_on_file_offset,
            compressed_size: chunk.chunk_size,
            decompressed_size: chunk.chunk_size_decompressed,
        });
    }
    Ok(AssetInfo {
        name: asset.asset_name.clone(),
        size: asset.asset_size,
        md5: asset.asset_hash_md5.to_ascii_lowercase(),
        chunks,
    })
}

fn chunk_from_proto(chunk: &AssetChunk) -> Result<ChunkInfo> {
    validate_block_name(&chunk.chunk_name)?;
    if chunk.chunk_on_file_offset < 0
        || chunk.chunk_size < 0
        || chunk.chunk_size_decompressed < 0
    {
        bail!("资源区块信息无效: {}", chunk.chunk_name);
    }
    Ok(ChunkInfo {
        name: chunk.chunk_name.clone(),
        md5: chunk.chunk_decompressed_hash_md5.to_ascii_lowercase(),
        offset: chunk.chunk_on_file_offset,
        compressed_size: chunk.chunk_size,
        decompressed_size: chunk.chunk_size_decompressed,
    })
}

fn build_operations(
    game_dir: &Path,
    target_manifests: &HashMap<String, LoadedManifest>,
    local_manifests: Option<&HashMap<String, LoadedManifest>>,
    fields: &[String],
    reporter: &Reporter,
) -> Result<Vec<AssetOp>> {
    let mut ops = Vec::new();
    for field in fields {
        let key = field.to_ascii_lowercase();
        let target_loaded = target_manifests
            .get(&key)
            .ok_or_else(|| anyhow!("目标资源清单缺少分类「{field}」"))?;
        let source = &target_loaded.source;
        let chunk_prefix = source.chunk_url_prefix.clone();
        let chunk_suffix = source.chunk_url_suffix.clone();
        let local_loaded = local_manifests.and_then(|map| map.get(&key));

        if let Some(local_loaded) = local_loaded {
            let mut local_map: HashMap<String, &AssetProperty> = HashMap::new();
            for asset in &local_loaded.proto.assets {
                local_map.insert(asset.asset_name.to_ascii_lowercase(), asset);
            }
            for target_asset in &target_loaded.proto.assets {
                let asset_key = target_asset.asset_name.to_ascii_lowercase();
                let old_asset = local_map.remove(&asset_key);
                match old_asset {
                    None => {
                        ops.push(AssetOp {
                            kind: OpKind::Add,
                            old_name: None,
                            old_chunks: HashMap::new(),
                            new: Some(asset_info(target_asset)?),
                            chunk_prefix: chunk_prefix.clone(),
                            chunk_suffix: chunk_suffix.clone(),
                        });
                    }
                    Some(old_asset) => {
                        if old_asset
                            .asset_hash_md5
                            .eq_ignore_ascii_case(&target_asset.asset_hash_md5)
                        {
                            continue;
                        }
                        let new = asset_info(target_asset)?;
                        let old_path = join_asset_path(game_dir, &old_asset.asset_name)?;
                        if !old_path.is_file() {
                            ops.push(AssetOp {
                                kind: OpKind::Add,
                                old_name: None,
                                old_chunks: HashMap::new(),
                                new: Some(new),
                                chunk_prefix: chunk_prefix.clone(),
                                chunk_suffix: chunk_suffix.clone(),
                            });
                            continue;
                        }
                        let mut old_chunks = HashMap::new();
                        let mut valid = true;
                        for chunk in &old_asset.asset_chunks {
                            match chunk_from_proto(chunk) {
                                Ok(info) => {
                                    old_chunks.insert(info.md5.clone(), info);
                                }
                                Err(_) => {
                                    valid = false;
                                    break;
                                }
                            }
                        }
                        if !valid {
                            ops.push(AssetOp {
                                kind: OpKind::Add,
                                old_name: None,
                                old_chunks: HashMap::new(),
                                new: Some(new),
                                chunk_prefix: chunk_prefix.clone(),
                                chunk_suffix: chunk_suffix.clone(),
                            });
                        } else {
                            ops.push(AssetOp {
                                kind: OpKind::Modify,
                                old_name: Some(old_asset.asset_name.clone()),
                                old_chunks,
                                new: Some(new),
                                chunk_prefix: chunk_prefix.clone(),
                                chunk_suffix: chunk_suffix.clone(),
                            });
                        }
                    }
                }
            }
            for old_asset in local_map.values() {
                if let Ok(old_path) = join_asset_path(game_dir, &old_asset.asset_name) {
                    if old_path.is_file() {
                        ops.push(AssetOp {
                            kind: OpKind::Delete,
                            old_name: Some(old_asset.asset_name.clone()),
                            old_chunks: HashMap::new(),
                            new: None,
                            chunk_prefix: String::new(),
                            chunk_suffix: String::new(),
                        });
                    }
                }
            }
        } else {
            // 无法获取本地版本清单时，逐个校验本地文件，损坏或缺失的整文件补齐
            let total = target_loaded.proto.assets.len();
            for (index, target_asset) in target_loaded.proto.assets.iter().enumerate() {
                if index % 64 == 0 || index + 1 == total {
                    reporter.file(
                        "校验本地文件",
                        format!("正在校验本地游戏文件（{}/{}）…", index + 1, total),
                        index + 1,
                        total,
                    );
                }
                let info = asset_info(target_asset)?;
                let path = join_asset_path(game_dir, &info.name)?;
                let ok = path.is_file()
                    && fs::metadata(&path)
                        .map(|meta| meta.len() == info.size as u64)
                        .unwrap_or(false)
                    && md5_file(&path)
                        .map(|actual| actual.eq_ignore_ascii_case(&info.md5))
                        .unwrap_or(false);
                if !ok {
                    ops.push(AssetOp {
                        kind: OpKind::Add,
                        old_name: None,
                        old_chunks: HashMap::new(),
                        new: Some(info),
                        chunk_prefix: chunk_prefix.clone(),
                        chunk_suffix: chunk_suffix.clone(),
                    });
                }
            }
        }
    }
    Ok(ops)
}

fn chunk_url(prefix: &str, suffix: &str, name: &str) -> String {
    format!("{}/{}{}", prefix.trim_end_matches('/'), name, suffix)
}

fn add_needed_chunk(
    map: &mut HashMap<String, DownloadChunk>,
    chunk: &ChunkInfo,
    prefix: &str,
    suffix: &str,
) {
    map.entry(chunk.name.clone()).or_insert_with(|| DownloadChunk {
        name: chunk.name.clone(),
        url: chunk_url(prefix, suffix, &chunk.name),
        size: chunk.compressed_size.max(0) as u64,
    });
}

fn collect_needed_chunks(ops: &[AssetOp]) -> HashMap<String, DownloadChunk> {
    let mut needed = HashMap::new();
    for op in ops {
        let Some(new) = &op.new else {
            continue;
        };
        for chunk in &new.chunks {
            match op.kind {
                OpKind::Add => add_needed_chunk(
                    &mut needed,
                    chunk,
                    &op.chunk_prefix,
                    &op.chunk_suffix,
                ),
                OpKind::Modify => {
                    if !op.old_chunks.contains_key(&chunk.md5) {
                        add_needed_chunk(
                            &mut needed,
                            chunk,
                            &op.chunk_prefix,
                            &op.chunk_suffix,
                        );
                    }
                }
                OpKind::Delete => {}
            }
        }
    }
    needed
}

// ---------------------------------------------------------------------------
// 区块缓存与下载
// ---------------------------------------------------------------------------

pub(crate) fn human_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", bytes as f64 / 1_073_741_824.0)
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    } else {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    }
}

pub(crate) fn ensure_free_space(path: &Path, download_bytes: u64) -> Result<()> {
    if download_bytes == 0 {
        return Ok(());
    }
    // 下载区块与合并时的临时文件同时存在，额外预留一部分空间
    let required = download_bytes.saturating_add(1024 * 1024 * 1024);
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut available = 0u64;
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut available,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok != 0 && available < required {
            bail!(
                "磁盘剩余空间不足：需要约 {}，当前可用 {}",
                human_size(required),
                human_size(available)
            );
        }
    }
    #[cfg(not(windows))]
    let _ = (path, required);
    Ok(())
}

fn prepare_chunks(
    chunk_dir: &Path,
    needed: &HashMap<String, DownloadChunk>,
    reporter: &Reporter,
) -> Result<()> {
    fs::create_dir_all(chunk_dir)
        .with_context(|| format!("创建区块缓存目录失败: {}", chunk_dir.display()))?;
    if needed.is_empty() {
        return Ok(());
    }
    let total_bytes: u64 = needed.values().map(|chunk| chunk.size).sum();
    reporter.stage("检查区块缓存", "正在检查已缓存的资源区块…");

    let mut existing: HashMap<String, u64> = HashMap::new();
    if let Ok(entries) = fs::read_dir(chunk_dir) {
        for entry in entries.flatten() {
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    existing.insert(
                        entry.file_name().to_string_lossy().into_owned(),
                        meta.len(),
                    );
                }
            }
        }
    }

    let mut pending = Vec::new();
    let mut cached_bytes = 0u64;
    for (name, chunk) in needed {
        validate_block_name(name)?;
        let size_ok = existing
            .get(name)
            .map(|len| *len == chunk.size)
            .unwrap_or(false);
        let hash_ok = if size_ok {
            file_xxh64_hex(&chunk_dir.join(name))
                .map(|hash| hash.eq_ignore_ascii_case(hash_prefix(name)))
                .unwrap_or(false)
        } else {
            false
        };
        if hash_ok {
            cached_bytes += chunk.size;
        } else {
            pending.push(chunk.clone());
        }
    }

    let pending_bytes = total_bytes.saturating_sub(cached_bytes);
    reporter.bytes(
        "下载资源",
        format!(
            "需要下载 {}（{} 个区块，已缓存 {}）",
            human_size(pending_bytes),
            pending.len(),
            human_size(cached_bytes)
        ),
        cached_bytes,
        total_bytes,
    );
    if pending.is_empty() {
        return Ok(());
    }
    ensure_free_space(chunk_dir, pending_bytes)?;
    download_chunks(&pending, chunk_dir, cached_bytes, total_bytes, reporter)
}

fn download_chunks(
    chunks: &[DownloadChunk],
    chunk_dir: &Path,
    initial_done: u64,
    total_bytes: u64,
    reporter: &Reporter,
) -> Result<()> {
    let worker_count = CONCURRENT_DOWNLOADS.min(chunks.len()).max(1);
    let next_index = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let done_bytes = AtomicU64::new(initial_done);
    let first_error: Mutex<Option<anyhow::Error>> = Mutex::new(None);

    thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                let agent = new_agent(HTTP_TIMEOUT);
                loop {
                    if failed.load(Ordering::Relaxed) {
                        break;
                    }
                    let index = next_index.fetch_add(1, Ordering::Relaxed);
                    let Some(chunk) = chunks.get(index) else {
                        break;
                    };
                    let result = (|| -> Result<()> {
                        let bytes = http_get_bytes_retry(&agent, &chunk.url, 3)
                            .with_context(|| format!("下载资源区块失败: {}", chunk.name))?;
                        if chunk.size != 0 && bytes.len() as u64 != chunk.size {
                            bail!(
                                "资源区块大小不正确: {}（期望 {}，实际 {}）",
                                chunk.name,
                                chunk.size,
                                bytes.len()
                            );
                        }
                        if !chunk_name_matches_hash(&chunk.name, &bytes) {
                            bail!("资源区块校验失败: {}", chunk.name);
                        }
                        let target = chunk_dir.join(&chunk.name);
                        let tmp = chunk_dir.join(format!("{}.{}.tmp", chunk.name, std::process::id()));
                        let _ = fs::remove_file(&tmp);
                        fs::write(&tmp, &bytes)
                            .with_context(|| format!("写入区块缓存失败: {}", chunk.name))?;
                        if target.exists() {
                            let _ = fs::remove_file(&target);
                        }
                        fs::rename(&tmp, &target)
                            .with_context(|| format!("保存区块缓存失败: {}", chunk.name))?;
                        Ok(())
                    })();
                    match result {
                        Ok(()) => {
                            let done = done_bytes.fetch_add(chunk.size, Ordering::Relaxed)
                                + chunk.size;
                            reporter.bytes(
                                "下载资源",
                                format!(
                                    "正在下载资源区块（已完成 {}/{}）…",
                                    human_size(done.min(total_bytes)),
                                    human_size(total_bytes)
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
        bail!("下载资源区块失败");
    }
    Ok(())
}

fn read_chunk_decompressed(chunk_dir: &Path, chunk: &ChunkInfo) -> Result<Vec<u8>> {
    let path = chunk_dir.join(&chunk.name);
    let compressed = fs::read(&path)
        .with_context(|| format!("缺少已下载的资源区块: {}", chunk.name))?;
    let data = match zstd::stream::decode_all(compressed.as_slice()) {
        Ok(data) => data,
        Err(error) => {
            let _ = fs::remove_file(&path);
            bail!("解压资源区块失败: {}: {error}", chunk.name);
        }
    };
    if data.len() as i64 != chunk.decompressed_size {
        let _ = fs::remove_file(&path);
        bail!("资源区块解压大小不正确: {}", chunk.name);
    }
    let actual = md5_hex_bytes(&data);
    if !actual.eq_ignore_ascii_case(&chunk.md5) {
        let _ = fs::remove_file(&path);
        bail!("资源区块内容校验失败: {}", chunk.name);
    }
    Ok(data)
}

fn copy_range(
    old: &mut File,
    old_offset: i64,
    new: &mut File,
    length: i64,
    old_path: &Path,
) -> Result<()> {
    if old_offset < 0 || length < 0 {
        bail!("无效的旧资源区块范围");
    }
    old.seek(SeekFrom::Start(old_offset as u64))?;
    let mut remaining = length as u64;
    let mut buffer = vec![0u8; 1024 * 1024];
    while remaining > 0 {
        let wanted = remaining.min(buffer.len() as u64) as usize;
        let read = old
            .read(&mut buffer[..wanted])
            .with_context(|| format!("读取旧资源失败: {}", old_path.display()))?;
        if read == 0 {
            bail!(
                "旧游戏资源文件不完整: {}（将尝试重新下载完整资源）",
                old_path.display()
            );
        }
        new.write_all(&buffer[..read])?;
        remaining -= read as u64;
    }
    Ok(())
}

fn verify_asset_file(path: &Path, asset: &AssetInfo) -> Result<()> {
    let size = fs::metadata(path)
        .with_context(|| format!("无法读取临时文件: {}", path.display()))?
        .len();
    if size != asset.size as u64 {
        bail!("资源文件大小不正确: {}", asset.name);
    }
    let actual = md5_file(path)?;
    if !actual.eq_ignore_ascii_case(&asset.md5) {
        bail!("资源文件校验失败: {}", asset.name);
    }
    Ok(())
}

fn build_asset_file(
    game_dir: &Path,
    chunk_dir: &Path,
    op: &AssetOp,
    dest: &Path,
) -> Result<()> {
    let new = op
        .new
        .as_ref()
        .ok_or_else(|| anyhow!("内部错误：缺少目标资源信息"))?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("创建目录失败: {}", parent.display()))?;
    }
    let temp = temp_path_for(dest)?;
    let _ = fs::remove_file(&temp);
    let result = (|| -> Result<()> {
        let mut output = File::create(&temp)
            .with_context(|| format!("创建临时文件失败: {}", temp.display()))?;
        let mut old = if op.kind == OpKind::Modify {
            let old_name = op
                .old_name
                .as_ref()
                .ok_or_else(|| anyhow!("内部错误：缺少旧资源文件名"))?;
            let old_path = join_asset_path(game_dir, old_name)?;
            let file = File::open(&old_path)
                .with_context(|| format!("打开旧资源文件失败: {}", old_path.display()))?;
            Some((file, old_path))
        } else {
            None
        };
        for chunk in &new.chunks {
            output.seek(SeekFrom::Start(chunk.offset as u64))?;
            let old_chunk = if old.is_some() {
                op.old_chunks.get(&chunk.md5)
            } else {
                None
            };
            if let Some(old_chunk) = old_chunk {
                let (file, path) = old.as_mut().expect("old file must exist");
                copy_range(
                    file,
                    old_chunk.offset,
                    &mut output,
                    old_chunk.decompressed_size,
                    path,
                )?;
            } else {
                let data = read_chunk_decompressed(chunk_dir, chunk)?;
                output.write_all(&data)?;
            }
        }
        output.set_len(new.size as u64)?;
        drop(output);
        verify_asset_file(&temp, new)?;
        fs::rename(&temp, dest).with_context(|| {
            format!(
                "替换游戏文件失败（请确认游戏已关闭）: {}",
                dest.display()
            )
        })?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn apply_operations(
    game_dir: &Path,
    chunk_dir: &Path,
    ops: &[AssetOp],
    reporter: &Reporter,
) -> Result<()> {
    let merge_ops: Vec<&AssetOp> = ops
        .iter()
        .filter(|op| op.kind != OpKind::Delete)
        .collect();
    let total = merge_ops.len();
    for (index, op) in merge_ops.iter().enumerate() {
        let asset = op
            .new
            .as_ref()
            .ok_or_else(|| anyhow!("内部错误：缺少目标资源信息"))?;
        reporter.file(
            "合并游戏文件",
            format!(
                "正在更新（{}/{}）：{}",
                index + 1,
                total,
                asset.name
            ),
            index + 1,
            total,
        );
        let dest = join_asset_path(game_dir, &asset.name)?;
        match build_asset_file(game_dir, chunk_dir, op, &dest) {
            Ok(()) => {}
            Err(error) if op.kind == OpKind::Modify => {
                // 旧文件可能已损坏：补齐该资源的全部区块后整文件重建
                let mut needed = HashMap::new();
                for chunk in &asset.chunks {
                    add_needed_chunk(
                        &mut needed,
                        chunk,
                        &op.chunk_prefix,
                        &op.chunk_suffix,
                    );
                }
                reporter.stage(
                    "补下载资源",
                    format!(
                        "{} 无法基于旧文件合并（{}），正在重新下载完整资源…",
                        asset.name, error
                    ),
                );
                prepare_chunks(chunk_dir, &needed, reporter)?;
                let fallback = AssetOp {
                    kind: OpKind::Add,
                    old_name: None,
                    old_chunks: HashMap::new(),
                    new: op.new.clone(),
                    chunk_prefix: op.chunk_prefix.clone(),
                    chunk_suffix: op.chunk_suffix.clone(),
                };
                build_asset_file(game_dir, chunk_dir, &fallback, &dest)
                    .with_context(|| format!("更新文件失败: {}", asset.name))?;
            }
            Err(error) => {
                return Err(error).with_context(|| format!("更新文件失败: {}", asset.name));
            }
        }
    }
    for op in ops.iter().filter(|op| op.kind == OpKind::Delete) {
        if let Some(old_name) = &op.old_name {
            if let Ok(path) = join_asset_path(game_dir, old_name) {
                if path.is_file() {
                    let _ = fs::remove_file(&path);
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 对外操作
// ---------------------------------------------------------------------------

/// 预下载指定版本（当前可用的预下载版本）到游戏目录的区块缓存。
pub fn predownload(data_dir: &Path, info: &GameInfo) -> Result<Option<String>> {
    let _guard = OpGuard::acquire()?;
    let reporter = Reporter;
    let kind = ServerKind::from_info(info);
    let local = read_local_version(&info.game_dir, info)
        .ok_or_else(|| anyhow!("无法读取当前游戏版本，请确认游戏文件完整"))?;
    let local_v = parse_version(&local).ok_or_else(|| anyhow!("无法识别本地版本号: {local}"))?;

    reporter.stage("预下载", "正在获取官方版本信息…");
    let branches = fetch_branches(kind)?;
    let release_v = parse_version(&branches.main.tag)
        .ok_or_else(|| anyhow!("官方返回了无效的版本号: {}", branches.main.tag))?;
    let Some(preview_branch) = branches.predownload.as_ref() else {
        return Ok(None);
    };
    let preview_v = parse_version(&preview_branch.tag)
        .ok_or_else(|| anyhow!("官方返回了无效的预下载版本号: {}", preview_branch.tag))?;
    if preview_v <= release_v || preview_v <= local_v {
        return Ok(None);
    }

    let fields = installed_fields(&info.game_dir, info);
    reporter.stage("预下载", "正在获取目标版本资源清单…");
    let target_sources = fetch_target_build(kind, preview_branch, true, &preview_branch.tag)?;
    let agent = new_agent(HTTP_TIMEOUT);
    let target_manifests = fetch_manifests(&agent, &target_sources, &fields)?;

    reporter.stage("预下载", "正在获取本地版本资源清单…");
    let local_manifests = fetch_local_manifests(kind, &branches.main, &local, &fields).ok();
    if local_manifests.is_none() {
        reporter.stage("预下载", "本地版本清单不可用，将校验本地文件后补齐差异…");
    }
    let ops = build_operations(
        &info.game_dir,
        &target_manifests,
        local_manifests.as_ref(),
        &fields,
        &reporter,
    )?;
    let needed = collect_needed_chunks(&ops);
    let chunk_dir = info.game_dir.join(CHUNK_DIR);
    prepare_chunks(&chunk_dir, &needed, &reporter)?;

    let blocks: BTreeMap<String, u64> = needed
        .iter()
        .map(|(name, chunk)| (name.clone(), chunk.size))
        .collect();
    let preview = PreviewCache {
        game_dir: info.game_dir.to_string_lossy().into_owned(),
        server: kind,
        local_version: local,
        target_version: preview_branch.tag.clone(),
        fields,
        blocks,
        updated_at: chrono::Utc::now().timestamp(),
    };
    save_preview(data_dir, &preview)?;
    reporter.stage(
        "预下载完成",
        format!("预下载 v{} 已缓存，可在主页合并安装", preview_branch.tag),
    );
    Ok(Some(preview_branch.tag.clone()))
}

/// 安装正式版更新；`allow_preview` 为真时，若正式版已是最新，则提前合并预下载版本。
pub fn install(
    data_dir: &Path,
    info: &GameInfo,
    allow_preview: bool,
) -> Result<Option<String>> {
    let _guard = OpGuard::acquire()?;
    let reporter = Reporter;
    if game_process_running(info) {
        bail!("请先关闭游戏后再更新");
    }
    let kind = ServerKind::from_info(info);
    let local = read_local_version(&info.game_dir, info)
        .ok_or_else(|| anyhow!("无法读取当前游戏版本，请确认游戏文件完整"))?;
    let local_v = parse_version(&local).ok_or_else(|| anyhow!("无法识别本地版本号: {local}"))?;

    reporter.stage("更新游戏", "正在获取官方版本信息…");
    let branches = fetch_branches(kind)?;
    let release_v = parse_version(&branches.main.tag)
        .ok_or_else(|| anyhow!("官方返回了无效的版本号: {}", branches.main.tag))?;

    let target: (&Branch, bool) = if release_v > local_v {
        (&branches.main, false)
    } else if allow_preview {
        match branches.predownload.as_ref().and_then(|branch| {
            parse_version(&branch.tag)
                .filter(|version| *version > local_v)
                .map(|_| branch)
        }) {
            Some(branch) => (branch, true),
            None => return Ok(None),
        }
    } else {
        return Ok(None);
    };
    let (target_branch, is_predownload) = target;
    let target_tag = target_branch.tag.clone();

    let fields = installed_fields(&info.game_dir, info);
    reporter.stage(
        "更新游戏",
        format!("正在获取 v{target_tag} 的资源清单…"),
    );
    let target_sources = fetch_target_build(kind, target_branch, is_predownload, &target_tag)?;
    let agent = new_agent(HTTP_TIMEOUT);
    let target_manifests = fetch_manifests(&agent, &target_sources, &fields)?;

    reporter.stage("更新游戏", "正在获取本地版本资源清单…");
    let local_manifests = fetch_local_manifests(kind, &branches.main, &local, &fields).ok();
    if local_manifests.is_none() {
        reporter.stage("更新游戏", "本地版本清单不可用，将校验本地文件后补齐差异…");
    }
    let ops = build_operations(
        &info.game_dir,
        &target_manifests,
        local_manifests.as_ref(),
        &fields,
        &reporter,
    )?;
    let needed = collect_needed_chunks(&ops);
    let chunk_dir = info.game_dir.join(CHUNK_DIR);
    prepare_chunks(&chunk_dir, &needed, &reporter)?;

    reporter.stage("更新游戏", "正在合并游戏文件…");
    apply_operations(&info.game_dir, &chunk_dir, &ops, &reporter)?;
    write_game_version(&info.game_dir, info, &target_tag)?;

    // 更新完成后清理已使用的缓存区块与预览状态
    let _ = fs::remove_file(preview_path(data_dir));
    for name in needed.keys() {
        let _ = fs::remove_file(chunk_dir.join(name));
    }
    reporter.stage("更新完成", format!("游戏已更新到 v{target_tag}"));
    Ok(Some(target_tag))
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_orders_versions() {
        let a = parse_version("7.3.0").unwrap();
        let b = parse_version("7.3.1").unwrap();
        let c = parse_version("7.4").unwrap();
        assert!(a < b);
        assert!(b < c);
        assert_eq!(a.display(), "7.3.0");
        assert_eq!(parse_version("v7.3.0").unwrap(), a);
        assert!(parse_version("").is_none());
        assert!(parse_version("abc").is_none());
        assert!(same_version("7.3", "7.3.0.0"));
    }

    #[test]
    fn validates_block_names() {
        let name = "0123456789abcdef_0123456789abcdef0123456789abcdef";
        assert!(validate_block_name(name).is_ok());
        assert!(validate_block_name("../evil").is_err());
        assert!(validate_block_name("0123456789abcde_0123456789abcdef0123456789abcdef").is_err());
        let digest = format!("{:016x}", xxh64(b"abc", 0));
        let real = format!("{digest}_{}", "0".repeat(32));
        assert!(chunk_name_matches_hash(&real, b"abc"));
        assert!(!chunk_name_matches_hash(&real, b"abd"));
    }

    #[test]
    fn builds_diff_operations() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("citlali-update-{nanos}"));
        let data = root.join("YuanShen_Data");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("changed.bin"), b"old").unwrap();
        fs::write(data.join("removed.bin"), b"gone").unwrap();

        let block_a = "aaaaaaaaaaaaaaaa_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let block_b = "cccccccccccccccc_dddddddddddddddddddddddddddddddd";
        let chunk = |name: &str, md5: &str, offset: i64, size: i64| AssetChunk {
            chunk_name: name.to_owned(),
            chunk_decompressed_hash_md5: md5.to_owned(),
            chunk_on_file_offset: offset,
            chunk_size: size,
            chunk_size_decompressed: size,
        };
        let local = SophonManifestProto {
            assets: vec![
                AssetProperty {
                    asset_name: "YuanShen_Data/same.bin".to_owned(),
                    asset_chunks: vec![chunk(block_a, "md5-a", 0, 3)],
                    asset_type: 0,
                    asset_size: 3,
                    asset_hash_md5: "md5-same".to_owned(),
                },
                AssetProperty {
                    asset_name: "YuanShen_Data/changed.bin".to_owned(),
                    asset_chunks: vec![chunk(block_a, "md5-a", 0, 3)],
                    asset_type: 0,
                    asset_size: 3,
                    asset_hash_md5: "md5-old".to_owned(),
                },
                AssetProperty {
                    asset_name: "YuanShen_Data/removed.bin".to_owned(),
                    asset_chunks: vec![chunk(block_a, "md5-a", 0, 3)],
                    asset_type: 0,
                    asset_size: 3,
                    asset_hash_md5: "md5-removed".to_owned(),
                },
            ],
        };
        let target = SophonManifestProto {
            assets: vec![
                AssetProperty {
                    asset_name: "YuanShen_Data/same.bin".to_owned(),
                    asset_chunks: vec![chunk(block_a, "md5-a", 0, 3)],
                    asset_type: 0,
                    asset_size: 3,
                    asset_hash_md5: "md5-same".to_owned(),
                },
                AssetProperty {
                    asset_name: "YuanShen_Data/changed.bin".to_owned(),
                    asset_chunks: vec![
                        chunk(block_a, "md5-a", 0, 3),
                        chunk(block_b, "md5-b", 3, 2),
                    ],
                    asset_type: 0,
                    asset_size: 5,
                    asset_hash_md5: "md5-new".to_owned(),
                },
                AssetProperty {
                    asset_name: "YuanShen_Data/added.bin".to_owned(),
                    asset_chunks: vec![chunk(block_b, "md5-b", 0, 2)],
                    asset_type: 0,
                    asset_size: 2,
                    asset_hash_md5: "md5-added".to_owned(),
                },
            ],
        };
        let source = ManifestSource {
            manifest_id: "m".to_owned(),
            checksum: String::new(),
            compressed_size: 0,
            manifest_url_prefix: "https://example.invalid/m".to_owned(),
            manifest_url_suffix: String::new(),
            chunk_url_prefix: "https://example.invalid/c".to_owned(),
            chunk_url_suffix: String::new(),
        };
        let mut target_map = HashMap::new();
        target_map.insert(
            "game".to_owned(),
            LoadedManifest {
                source: source.clone(),
                proto: target,
            },
        );
        let mut local_map = HashMap::new();
        local_map.insert(
            "game".to_owned(),
            LoadedManifest {
                source,
                proto: local,
            },
        );
        let reporter = Reporter;
        let fields = vec!["game".to_owned()];
        let ops = build_operations(&root, &target_map, Some(&local_map), &fields, &reporter)
            .unwrap();
        let adds: Vec<_> = ops
            .iter()
            .filter(|op| op.kind == OpKind::Add)
            .map(|op| op.new.as_ref().unwrap().name.clone())
            .collect();
        let modifies: Vec<_> = ops
            .iter()
            .filter(|op| op.kind == OpKind::Modify)
            .map(|op| op.old_name.clone().unwrap())
            .collect();
        let deletes: Vec<_> = ops
            .iter()
            .filter(|op| op.kind == OpKind::Delete)
            .map(|op| op.old_name.clone().unwrap())
            .collect();
        assert_eq!(adds, vec!["YuanShen_Data/added.bin"]);
        assert_eq!(modifies, vec!["YuanShen_Data/changed.bin"]);
        assert_eq!(deletes, vec!["YuanShen_Data/removed.bin"]);

        let needed = collect_needed_chunks(&ops);
        assert_eq!(needed.len(), 1);
        assert!(needed.contains_key(block_b));
        assert!(needed[block_b].url.ends_with(&format!("/{block_b}")));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn writes_game_version_to_config_ini() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("citlali-ver-{nanos}"));
        let script_dir = root.join("YuanShen_Data").join("Persistent");
        fs::create_dir_all(&script_dir).unwrap();
        fs::write(root.join("YuanShen.exe"), b"").unwrap();
        fs::write(
            root.join("config.ini"),
            "[General]\nchannel=1\ngame_version=7.3.0\n[Log]\nlevel=1\n",
        )
        .unwrap();
        fs::write(script_dir.join("ScriptVersion"), "7.3.0").unwrap();
        let info = GameInfo::read(&root.join("YuanShen.exe")).unwrap();
        write_game_version(&root, &info, "7.4.0").unwrap();
        let ini = read_ini(&root.join("config.ini")).unwrap();
        assert_eq!(ini.get("game_version").map(String::as_str), Some("7.4.0"));
        assert_eq!(ini.get("channel").map(String::as_str), Some("1"));
        assert_eq!(
            fs::read_to_string(script_dir.join("ScriptVersion"))
                .unwrap()
                .trim(),
            "7.4.0"
        );

        // 没有 General 段时追加
        fs::write(root.join("config.ini"), "channel=1\n").unwrap();
        write_game_version(&root, &info, "7.5.0").unwrap();
        let ini = read_ini(&root.join("config.ini")).unwrap();
        assert_eq!(ini.get("game_version").map(String::as_str), Some("7.5.0"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn applies_diff_chunks_to_existing_game_files() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("citlali-apply-{nanos}"));
        let game_dir = root.join("game");
        let data = game_dir.join("YuanShen_Data");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("changed.bin"), b"HELLO_OLD_WORLD").unwrap();
        fs::write(data.join("removed.bin"), b"gone").unwrap();

        let old_chunks_data: [&[u8]; 3] = [b"HELLO", b"_OLD_", b"WORLD"];
        let new_chunks_data: [&[u8]; 3] = [b"HELLO", b"_NEW_", b"WORLD"];
        let new_chunk_bytes = zstd::stream::encode_all(&b"_NEW_"[..], 3).unwrap();
        let new_chunk_name = format!(
            "{:016x}_{}",
            xxh64(&new_chunk_bytes, 0),
            md5_hex_bytes(b"_NEW_")
        );
        let chunk_dir = game_dir.join(CHUNK_DIR);
        fs::create_dir_all(&chunk_dir).unwrap();
        fs::write(chunk_dir.join(&new_chunk_name), &new_chunk_bytes).unwrap();

        let make_chunk = |name: &str, md5: &str, offset: i64, compressed: i64| AssetChunk {
            chunk_name: name.to_owned(),
            chunk_decompressed_hash_md5: md5.to_owned(),
            chunk_on_file_offset: offset,
            chunk_size: compressed,
            chunk_size_decompressed: 5,
        };
        let old_names: Vec<String> = old_chunks_data
            .iter()
            .map(|data| format!("{:016x}_{}", xxh64(&[], 0), md5_hex_bytes(data)))
            .collect();
        let old_chunks = vec![
            make_chunk(&old_names[0], &md5_hex_bytes(old_chunks_data[0]), 0, 0),
            make_chunk(&old_names[1], &md5_hex_bytes(old_chunks_data[1]), 5, 0),
            make_chunk(&old_names[2], &md5_hex_bytes(old_chunks_data[2]), 10, 0),
        ];
        let new_chunks = vec![
            make_chunk(&old_names[0], &md5_hex_bytes(new_chunks_data[0]), 0, 0),
            make_chunk(
                &new_chunk_name,
                &md5_hex_bytes(new_chunks_data[1]),
                5,
                new_chunk_bytes.len() as i64,
            ),
            make_chunk(&old_names[2], &md5_hex_bytes(new_chunks_data[2]), 10, 0),
        ];
        let target_content = b"HELLO_NEW_WORLD";
        let local = SophonManifestProto {
            assets: vec![
                AssetProperty {
                    asset_name: "YuanShen_Data/changed.bin".to_owned(),
                    asset_chunks: old_chunks,
                    asset_type: 0,
                    asset_size: 15,
                    asset_hash_md5: md5_hex_bytes(b"HELLO_OLD_WORLD"),
                },
                AssetProperty {
                    asset_name: "YuanShen_Data/removed.bin".to_owned(),
                    asset_chunks: vec![make_chunk(
                        &old_names[0],
                        &md5_hex_bytes(b"HELLO"),
                        0,
                        0,
                    )],
                    asset_type: 0,
                    asset_size: 4,
                    asset_hash_md5: md5_hex_bytes(b"gone"),
                },
            ],
        };
        let target = SophonManifestProto {
            assets: vec![AssetProperty {
                asset_name: "YuanShen_Data/changed.bin".to_owned(),
                asset_chunks: new_chunks,
                asset_type: 0,
                asset_size: 15,
                asset_hash_md5: md5_hex_bytes(target_content),
            }],
        };
        let source = ManifestSource {
            manifest_id: "m".to_owned(),
            checksum: String::new(),
            compressed_size: 0,
            manifest_url_prefix: "https://example.invalid".to_owned(),
            manifest_url_suffix: String::new(),
            chunk_url_prefix: "https://example.invalid".to_owned(),
            chunk_url_suffix: String::new(),
        };
        let mut target_map = HashMap::new();
        target_map.insert(
            "game".to_owned(),
            LoadedManifest {
                source: source.clone(),
                proto: target,
            },
        );
        let mut local_map = HashMap::new();
        local_map.insert(
            "game".to_owned(),
            LoadedManifest {
                source,
                proto: local,
            },
        );
        let reporter = Reporter;
        let ops =
            build_operations(&game_dir, &target_map, Some(&local_map), &["game".to_owned()], &reporter)
                .unwrap();
        let needed = collect_needed_chunks(&ops);
        assert_eq!(needed.len(), 1);
        assert!(needed.contains_key(&new_chunk_name));
        prepare_chunks(&chunk_dir, &needed, &reporter).unwrap();
        apply_operations(&game_dir, &chunk_dir, &ops, &reporter).unwrap();
        assert_eq!(
            fs::read(data.join("changed.bin")).unwrap(),
            target_content.to_vec()
        );
        assert!(!data.join("removed.bin").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn assembles_check_flags_from_versions() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("citlali-check-{nanos}"));
        let data = root.join("YuanShen_Data");
        fs::create_dir_all(&data).unwrap();
        fs::write(root.join("YuanShen.exe"), b"").unwrap();
        let info = GameInfo::read(&root.join("YuanShen.exe")).unwrap();

        let check = assemble_check(
            &root.join("data"),
            &info,
            ServerKind::ChineseOfficial,
            "7.3.0",
            Some("7.4.0"),
            Some("7.5.0"),
            1,
        );
        assert!(check.update_available);
        assert_eq!(check.release_version.as_deref(), Some("7.4.0"));
        assert_eq!(check.preview_target.as_deref(), Some("7.5.0"));
        assert_eq!(check.predownload_version.as_deref(), Some("7.5.0"));
        assert!(!check.cache_ready);

        let up_to_date = assemble_check(
            &root.join("data"),
            &info,
            ServerKind::ChineseOfficial,
            "7.4.0",
            Some("7.4.0"),
            Some("7.5.0"),
            1,
        );
        assert!(!up_to_date.update_available);
        assert_eq!(up_to_date.preview_target.as_deref(), Some("7.5.0"));

        let stale_preview = assemble_check(
            &root.join("data"),
            &info,
            ServerKind::ChineseOfficial,
            "7.3.0",
            Some("7.4.0"),
            Some("7.4.0"),
            1,
        );
        assert!(stale_preview.update_available);
        assert!(stale_preview.preview_target.is_none());
        assert!(stale_preview.predownload_version.is_none());

        let _ = fs::remove_dir_all(&root);
    }
}
