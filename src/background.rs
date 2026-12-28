//! 非主页页面自定义背景图：导入到本地缓存、解码为 GPUI 可渲染图片。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use gpui_kit::RenderImage;

/// 默认遮罩强度（百分比）。
pub const DEFAULT_OVERLAY: u8 = 55;
/// 遮罩强度上限（百分比），避免完全遮住背景图。
pub const MAX_OVERLAY: u8 = 90;
/// 每次调整遮罩的步长（百分比）。
pub const OVERLAY_STEP: i32 = 10;

const SUPPORTED_FORMATS: &[(&str, image::ImageFormat)] = &[
    ("jpg", image::ImageFormat::Jpeg),
    ("png", image::ImageFormat::Png),
    ("webp", image::ImageFormat::WebP),
    ("gif", image::ImageFormat::Gif),
    ("bmp", image::ImageFormat::Bmp),
];

pub fn cache_dir() -> PathBuf {
    crate::paths::local_root()
        .join("Cache")
        .join("PageBackground")
}

/// 把用户选择的图片复制到应用缓存并预解码，返回缓存文件路径。
pub fn import(source: &Path) -> Result<PathBuf> {
    import_into(source, &cache_dir())
}

fn import_into(source: &Path, dir: &Path) -> Result<PathBuf> {
    if !source.is_file() {
        return Err(anyhow!("所选图片文件不存在"));
    }
    let reader = image::ImageReader::open(source)
        .with_context(|| format!("打开图片失败: {}", source.display()))?
        .with_guessed_format()
        .context("无法识别图片格式")?;
    let format = reader
        .format()
        .ok_or_else(|| anyhow!("无法识别图片格式，请选择 JPG、PNG、WebP、GIF 或 BMP 图片"))?;
    let extension = SUPPORTED_FORMATS
        .iter()
        .find(|(_, candidate)| *candidate == format)
        .map(|(extension, _)| *extension)
        .ok_or_else(|| anyhow!("不支持的图片格式，请选择 JPG、PNG、WebP、GIF 或 BMP 图片"))?;
    reader
        .decode()
        .context("图片解码失败，文件可能已损坏或格式不受支持")?;

    fs::create_dir_all(dir).with_context(|| format!("创建背景缓存目录失败: {}", dir.display()))?;
    let dest = dir.join(format!("custom.{extension}"));
    let tmp = dir.join(format!("custom.{extension}.tmp"));
    let _ = fs::remove_file(&tmp);
    fs::copy(source, &tmp)
        .with_context(|| format!("复制背景图片失败: {}", source.display()))?;
    if dest.exists() {
        let _ = fs::remove_file(&dest);
    }
    fs::rename(&tmp, &dest).context("保存背景图片失败")?;

    // 同名文件被替换时旧 raw 缓存仍存在，必须连同其他旧格式缓存一起移除后重新生成。
    remove_stale_cache(dir, &dest);
    crate::home::ensure_raw_cache(&dest).context("生成背景图缓存失败")?;
    Ok(dest)
}

/// 清理除当前背景图以外的旧缓存文件（包括同名旧 raw 缓存与旧格式文件）。
fn remove_stale_cache(dir: &Path, keep: &Path) {
    let keep_name = keep.file_name().and_then(|name| name.to_str());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with("custom.") || Some(name) == keep_name {
            continue;
        }
        let _ = fs::remove_file(entry.path());
    }
}

/// 删除缓存目录中的自定义背景图文件。
pub fn remove_cached() {
    remove_cached_in(&cache_dir());
}

fn remove_cached_in(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.starts_with("custom.") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// 从配置中保存的缓存路径加载自定义背景图；缺失、损坏或未设置时返回 None。
pub fn load(configured_path: &str) -> Option<Arc<RenderImage>> {
    let path = Path::new(configured_path.trim());
    if configured_path.trim().is_empty() || !path.is_file() {
        return None;
    }
    if let Some(image) = crate::home::load_background_image(path) {
        return Some(image);
    }
    crate::home::ensure_raw_cache(path).ok()?;
    crate::home::load_background_image(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(name: &str) -> PathBuf {
        std::env::temp_dir()
            .join("citlali-toolbox-tests")
            .join(format!("{name}-{}", uuid::Uuid::new_v4()))
    }

    fn write_test_png(path: &Path, color: [u8; 4]) {
        let image = image::RgbaImage::from_pixel(2, 2, image::Rgba(color));
        image.save(path).expect("write test png");
    }

    #[test]
    fn imports_supported_image_and_replaces_stale_cache() {
        let base = test_dir("import");
        let cache = base.join("cache");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("custom.jpg"), b"old").unwrap();
        fs::write(cache.join("custom.jpg.raw"), b"old").unwrap();
        let source = base.join("source.png");
        write_test_png(&source, [120, 160, 200, 255]);

        let imported = import_into(&source, &cache).unwrap();
        assert_eq!(imported, cache.join("custom.png"));
        assert!(imported.is_file());
        assert!(cache.join("custom.png.raw").is_file());
        assert!(!cache.join("custom.jpg").exists());
        assert!(!cache.join("custom.jpg.raw").exists());
        let first = load(imported.to_str().unwrap()).expect("load first background");
        assert_eq!(first.as_bytes(0).unwrap()[..4], [200, 160, 120, 255]);

        // 再次选择同格式图片时，必须刷新同名 raw 缓存而不是继续显示旧图。
        let second = base.join("second.png");
        write_test_png(&second, [10, 20, 30, 255]);
        let imported_again = import_into(&second, &cache).unwrap();
        assert_eq!(imported_again, imported);
        let second_image = load(imported_again.to_str().unwrap()).expect("load replaced background");
        assert_eq!(second_image.as_bytes(0).unwrap()[..4], [30, 20, 10, 255]);

        remove_cached_in(&cache);
        assert!(!imported.exists());
        assert!(!cache.join("custom.png.raw").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_invalid_image() {
        let base = test_dir("invalid");
        fs::create_dir_all(&base).unwrap();
        let source = base.join("broken.png");
        fs::write(&source, b"not an image").unwrap();
        let cache = base.join("cache");
        assert!(import_into(&source, &cache).is_err());
        assert!(!cache.join("custom.png").exists());
        let _ = fs::remove_dir_all(&base);
    }
}
