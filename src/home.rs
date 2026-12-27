//! 官方启动器主页数据：背景图、轮播图与资讯，来源为米哈游启动器公开接口。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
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
    pub background_image: String,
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
    if !data.background_image.is_empty()
        && !Path::new(&data.background_image).is_file()
    {
        data.background_image.clear();
    }
    data.banners.retain(|banner| {
        !banner.image.is_empty() && Path::new(&banner.image).is_file()
    });
    Some(data)
}

fn save_cached(data_dir: &Path, data: &HomeData) -> Result<()> {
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
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" => ext,
        _ => "img".to_owned(),
    }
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

fn parse_background_urls(value: &Value) -> Vec<String> {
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
    let mut urls = Vec::new();
    for item in backgrounds {
        let url = item
            .get("background")
            .and_then(|bg| bg.get("url"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        if !url.is_empty() && !urls.contains(&url) {
            urls.push(url);
        }
    }
    urls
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
        for url in parse_background_urls(background_json) {
            if let Ok(path) = download_image(&url, &dir) {
                data.background_image = path.to_string_lossy().into_owned();
                break;
            }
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
