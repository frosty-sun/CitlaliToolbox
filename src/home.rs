//! 官方启动器主页数据：背景图、轮播图与资讯，来源为米哈游启动器公开接口。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use gpui_kit::RenderImage;
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const CONTENT_API: &str = "https://hyp-api.mihoyo.com/hyp/hyp-connect/api/getGameContent?launcher_id=jGHBHlcOq1&game_id=1Z8W5NHUQb&language=zh-cn";
const BACKGROUND_API: &str = "https://hyp-api.mihoyo.com/hyp/hyp-connect/api/getAllGameBasicInfo?launcher_id=jGHBHlcOq1&language=zh-cn&game_id=1Z8W5NHUQb";
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HomeBanner {
    pub url: String,
    pub link: String,
    pub image: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HomeBackground {
    pub id: String,
    /// 接口背景类型，例如 BACKGROUND_TYPE_VIDEO / BACKGROUND_TYPE_UNSPECIFIED
    pub kind: String,
    pub cover_url: String,
    pub cover_image: String,
    pub video_url: String,
    pub video_file: String,
    pub link: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HomePost {
    pub title: String,
    pub link: String,
    pub date: String,
    /// activity / announce / info
    pub kind: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HomeData {
    /// 旧版单背景字段，保留用于兼容旧缓存；实际轮播使用 backgrounds
    pub background_image: String,
    pub backgrounds: Vec<HomeBackground>,
    pub banners: Vec<HomeBanner>,
    pub posts: Vec<HomePost>,
    pub fetched_at: i64,
}

impl HomeData {
    pub fn posts_by_kind(&self, kind: &str) -> Vec<&HomePost> {
        self.posts.iter().filter(|post| post.kind == kind).collect()
    }
}

pub fn cache_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("Cache").join("Home")
}

fn cache_file(data_dir: &Path) -> PathBuf {
    cache_dir(data_dir).join("home_cache.json")
}

pub fn load_cached(data_dir: &Path) -> Option<HomeData> {
    let text = fs::read_to_string(cache_file(data_dir)).ok()?;
    let mut data: HomeData = serde_json::from_str(&text).ok()?;
    if data.backgrounds.is_empty()
        && !data.background_image.is_empty()
        && Path::new(&data.background_image).is_file()
    {
        data.backgrounds.push(HomeBackground {
            cover_image: data.background_image.clone(),
            ..Default::default()
        });
    }
    for background in &mut data.backgrounds {
        if background.cover_image.is_empty()
            || !Path::new(&background.cover_image).is_file()
        {
            background.cover_image.clear();
        }
        if !background.video_file.is_empty()
            && !Path::new(&background.video_file).is_file()
        {
            background.video_file.clear();
        }
    }
    data.backgrounds.retain(|background| !background.cover_image.is_empty());
    if let Some(first) = data.backgrounds.first() {
        data.background_image = first.cover_image.clone();
    } else {
        data.background_image.clear();
    }
    data.banners.retain(|banner| {
        !banner.image.is_empty() && Path::new(&banner.image).is_file()
    });
    Some(data)
}

pub fn save_cached(data_dir: &Path, data: &HomeData) -> Result<()> {
    let dir = cache_dir(data_dir);
    fs::create_dir_all(&dir)?;
    let text = serde_json::to_string(data)?;
    let path = cache_file(data_dir);
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text)?;
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    fs::rename(tmp, path)?;
    Ok(())
}

fn new_agent() -> ureq::Agent {
    let config = ureq::config::Config::builder()
        .timeout_global(Some(Duration::from_secs(25)))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build();
    config.new_agent()
}

fn request_json(url: &str) -> Result<Value> {
    let agent = new_agent();
    let mut response = agent
        .get(url)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/json")
        .call()
        .map_err(|error| anyhow!("请求官方启动器数据失败: {error}"))?;
    response
        .body_mut()
        .read_json()
        .map_err(|error| anyhow!("解析官方启动器数据失败: {error}"))
}

fn url_hash(url: &str) -> String {
    let mut hasher = Md5::new();
    hasher.update(url.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn url_extension(url: &str) -> String {
    let without_query = url
        .split('?')
        .next()
        .unwrap_or(url)
        .split('#')
        .next()
        .unwrap_or(url);
    let ext = Path::new(without_query)
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "webm" | "mp4" => ext,
        _ => "img".to_owned(),
    }
}

const RAW_CACHE_MAGIC: &[u8; 8] = b"CTHRAW01";

fn raw_cache_path(image: &Path) -> PathBuf {
    let mut path = image.as_os_str().to_os_string();
    path.push(".raw");
    PathBuf::from(path)
}

/// 把图片解码成 BGRA 原始像素缓存到本地，避免每次打开首页都重新解码大图导致黑屏闪烁。
pub fn ensure_raw_cache(image: &Path) -> Result<PathBuf> {
    let raw_path = raw_cache_path(image);
    if fs::metadata(&raw_path)
        .map(|meta| meta.len() > 16)
        .unwrap_or(false)
    {
        return Ok(raw_path);
    }
    let decoded = image::ImageReader::open(image)
        .with_context(|| format!("打开图片失败: {}", image.display()))?
        .with_guessed_format()?
        .decode()
        .with_context(|| format!("解码图片失败: {}", image.display()))?;
    let mut rgba = decoded.into_rgba8();
    let raw: &mut [u8] = &mut rgba;
    for pixel in raw.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let (width, height) = (rgba.width(), rgba.height());
    let mut bytes = Vec::with_capacity(16 + rgba.as_raw().len());
    bytes.extend_from_slice(RAW_CACHE_MAGIC);
    bytes.extend_from_slice(&width.to_le_bytes());
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes.extend_from_slice(rgba.as_raw());

    let mut tmp = raw_path.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, bytes)?;
    if raw_path.exists() {
        let _ = fs::remove_file(&raw_path);
    }
    fs::rename(&tmp, &raw_path)?;
    Ok(raw_path)
}

/// 从本地原始像素缓存同步恢复背景图；缓存不存在或损坏时返回 None。
pub fn load_background_image(image: &Path) -> Option<Arc<RenderImage>> {
    let bytes = fs::read(raw_cache_path(image)).ok()?;
    if bytes.len() < 16 || &bytes[..8] != RAW_CACHE_MAGIC {
        return None;
    }
    let width = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
    let height = u32::from_le_bytes(bytes[12..16].try_into().ok()?);
    if width == 0 || height == 0 {
        return None;
    }
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    let data = &bytes[16..];
    if data.len() != expected {
        return None;
    }
    let buffer =
        image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(width, height, data.to_vec())?;
    Some(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}

pub fn download_image(url: &str, dir: &Path) -> Result<PathBuf> {
    if url.trim().is_empty() {
        return Err(anyhow!("图片地址为空"));
    }
    let dir = if dir.as_os_str().is_empty() {
        return Err(anyhow!("图片缓存目录为空"));
    } else {
        dir
    };
    fs::create_dir_all(dir)?;
    let path = dir.join(format!("{}.{}", url_hash(url), url_extension(url)));
    if path.is_file() && fs::metadata(&path).map(|meta| meta.len() > 0).unwrap_or(false) {
        return Ok(path);
    }

    let agent = new_agent();
    let mut response = agent
        .get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|error| anyhow!("下载图片失败: {error}"))?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(128 * 1024 * 1024)
        .read_to_vec()
        .map_err(|error| anyhow!("读取图片数据失败: {error}"))?;
    if bytes.is_empty() {
        return Err(anyhow!("下载到的图片为空"));
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    fs::rename(&tmp, &path)?;
    Ok(path)
}

fn parse_backgrounds(value: &Value) -> Vec<HomeBackground> {
    let Some(backgrounds) = value
        .get("data")
        .and_then(|data| data.get("game_info_list"))
        .and_then(Value::as_array)
        .and_then(|list| list.first())
        .and_then(|game| game.get("backgrounds"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut list: Vec<HomeBackground> = Vec::new();
    for item in backgrounds {
        let background = item.get("background");
        let cover_url = text_of(background.and_then(|bg| bg.get("url")));
        if cover_url.is_empty() {
            continue;
        }
        if list.iter().any(|existing| existing.cover_url == cover_url) {
            continue;
        }
        let video_url = text_of(item.get("video").and_then(|video| video.get("url")));
        list.push(HomeBackground {
            id: text_of(item.get("id")),
            kind: text_of(item.get("type")),
            cover_url,
            cover_image: String::new(),
            video_url,
            video_file: String::new(),
            link: text_of(background.and_then(|bg| bg.get("link"))),
        });
    }
    list
}

fn text_of(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// 从官方启动器接口拉取主页数据，并缓存图片与资讯到数据目录。
pub fn fetch(data_dir: &Path) -> Result<HomeData> {
    let content_json = request_json(CONTENT_API).context("获取官方资讯失败")?;
    let background_json = request_json(BACKGROUND_API).ok();
    let dir = cache_dir(data_dir);
    fs::create_dir_all(&dir)?;

    let mut data = HomeData {
        fetched_at: chrono::Utc::now().timestamp(),
        ..Default::default()
    };

    if let Some(background_json) = background_json.as_ref() {
        for mut background in parse_backgrounds(background_json) {
            let Ok(path) = download_image(&background.cover_url, &dir) else {
                continue;
            };
            let _ = ensure_raw_cache(&path);
            background.cover_image = path.to_string_lossy().into_owned();
            if !background.video_url.is_empty() {
                let candidate = dir.join(format!(
                    "{}.{}",
                    url_hash(&background.video_url),
                    url_extension(&background.video_url)
                ));
                if candidate.is_file()
                    && fs::metadata(&candidate)
                        .map(|meta| meta.len() > 0)
                        .unwrap_or(false)
                {
                    background.video_file = candidate.to_string_lossy().into_owned();
                }
            }
            data.backgrounds.push(background);
        }
        if let Some(first) = data.backgrounds.first() {
            data.background_image = first.cover_image.clone();
        }
    }

    let content = content_json
        .get("data")
        .and_then(|data| data.get("content"))
        .ok_or_else(|| anyhow!("官方资讯数据为空"))?;

    if let Some(banners) = content.get("banners").and_then(Value::as_array) {
        for banner in banners {
            let image = banner.get("image").unwrap_or(&Value::Null);
            let url = text_of(image.get("url"));
            if url.is_empty() {
                continue;
            }
            let link = text_of(image.get("link"));
            let Ok(path) = download_image(&url, &dir) else {
                continue;
            };
            data.banners.push(HomeBanner {
                url,
                link,
                image: path.to_string_lossy().into_owned(),
            });
        }
    }

    if let Some(posts) = content.get("posts").and_then(Value::as_array) {
        for post in posts {
            let kind = match text_of(post.get("type")).as_str() {
                "POST_TYPE_ACTIVITY" => "activity",
                "POST_TYPE_ANNOUNCE" => "announce",
                "POST_TYPE_INFO" => "info",
                _ => continue,
            };
            let title = text_of(post.get("title"));
            if title.is_empty() {
                continue;
            }
            data.posts.push(HomePost {
                title,
                link: text_of(post.get("link")),
                date: text_of(post.get("date")),
                kind: kind.to_owned(),
            });
        }
    }

    let _ = save_cached(data_dir, &data);
    Ok(data)
}
