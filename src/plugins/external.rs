//! 外部插件库：导入原生 `DLL + plugin.json` 或 FufuLauncher 风格的 `DLL + config.ini` 插件，
//! 并生成工具箱通用清单。
//!
//! 外部插件统一存放在 `{数据目录}/plugins/<id>/`，目录内包含 `plugin.json`（工具箱清单）、
//! `config.ini` 或 `config.json` 与插件 DLL。配置界面按清单渲染，启动时先把界面值写回配置文件，
//! 再通过提权辅助程序注入 DLL。

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{Map, Value};

use super::{
    bool_of, int_of, number_of, str_of, ItemKind, PluginBind, PluginGroup, PluginItem, PluginManifest,
    PluginMap,
};

const BUILTIN_IDS: &[&str] = &["island", "autopickup", "displaycd"];

#[derive(Debug, Clone)]
struct IniSection {
    name: String,
    keys: Vec<(String, String)>,
}

impl IniSection {
    fn get(&self, key: &str) -> Option<&str> {
        self.keys
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, value)| value.as_str())
    }
}

fn parse_ini(text: &str) -> Vec<IniSection> {
    let text = text.trim_start_matches('\u{feff}');
    let mut sections: Vec<IniSection> = Vec::new();
    let mut current: Option<IniSection> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if let Some(section) = current.take() {
                sections.push(section);
            }
            current = Some(IniSection {
                name: trimmed[1..trimmed.len() - 1].trim().to_owned(),
                keys: Vec::new(),
            });
            continue;
        }
        if let Some((key, value)) = trimmed.split_once('=') {
            if let Some(section) = current.as_mut() {
                section.keys.push((
                    key.trim().to_owned(),
                    value.trim().trim_matches('"').to_owned(),
                ));
            }
        }
    }
    if let Some(section) = current {
        sections.push(section);
    }
    sections
}

fn find_config_ini(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        if !entry.path().is_file() {
            continue;
        }
        if entry.file_name().to_string_lossy().eq_ignore_ascii_case("config.ini") {
            return Some(entry.path());
        }
    }
    None
}

fn find_config_ini_recursive(dir: &Path) -> Option<PathBuf> {
    if let Some(path) = find_config_ini(dir) {
        return Some(path);
    }
    for entry in fs::read_dir(dir).ok()?.flatten() {
        if entry.path().is_dir() {
            if let Some(path) = find_config_ini_recursive(&entry.path()) {
                return Some(path);
            }
        }
    }
    None
}

fn find_json_manifest(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        if !entry.path().is_file() {
            continue;
        }
        if entry.file_name().to_string_lossy().eq_ignore_ascii_case("plugin.json") {
            return Some(entry.path());
        }
    }
    None
}

fn find_json_manifest_recursive(dir: &Path) -> Option<PathBuf> {
    if let Some(path) = find_json_manifest(dir) {
        return Some(path);
    }
    for entry in fs::read_dir(dir).ok()?.flatten() {
        if entry.path().is_dir() {
            if let Some(path) = find_json_manifest_recursive(&entry.path()) {
                return Some(path);
            }
        }
    }
    None
}

fn sanitize_id(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_owned();
    if trimmed.is_empty() {
        "plugin".to_owned()
    } else {
        trimmed
    }
}

fn unique_id(plugins_dir: &Path, base: &str) -> String {
    let base = sanitize_id(base);
    if !BUILTIN_IDS.contains(&base.as_str()) && !plugins_dir.join(&base).exists() {
        return base;
    }
    let mut index = 2;
    loop {
        let candidate = format!("{base}-{index}");
        if !BUILTIN_IDS.contains(&candidate.as_str()) && !plugins_dir.join(&candidate).exists() {
            return candidate;
        }
        index += 1;
    }
}

fn safe_relative_path(name: &str) -> Result<PathBuf> {
    let mut out = PathBuf::new();
    for part in name.replace('\\', "/").split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains(':') {
            bail!("压缩包包含不安全路径: {name}");
        }
        out.push(part);
    }
    if out.as_os_str().is_empty() {
        bail!("压缩包包含空路径");
    }
    Ok(out)
}

fn extract_zip(src: &Path, dest: &Path) -> Result<()> {
    let file = File::open(src).with_context(|| format!("无法打开压缩包: {}", src.display()))?;
    let mut archive =
        zip::ZipArchive::new(file).with_context(|| format!("无法读取 ZIP 压缩包: {}", src.display()))?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let Some(rel) = entry.enclosed_name().map(|path| path.to_path_buf()) else {
            continue;
        };
        let out_path = dest.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out_path)?;
            continue;
        }
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut output = File::create(&out_path)?;
        io::copy(&mut entry, &mut output)?;
    }
    Ok(())
}

fn extract_7z(src: &Path, dest: &Path) -> Result<()> {
    let mut failed: Option<anyhow::Error> = None;
    sevenz_rust::decompress_file_with_extract_fn(src, dest, |entry, reader, path| {
        if entry.is_directory() {
            if let Err(error) = fs::create_dir_all(path) {
                failed = Some(error.into());
                return Err(sevenz_rust::Error::other("create directory failed"));
            }
            return Ok(true);
        }
        let Ok(relative) = safe_relative_path(entry.name()) else {
            failed = Some(anyhow!("压缩包包含不安全路径: {}", entry.name()));
            return Err(sevenz_rust::Error::other("unsafe path"));
        };
        let target = dest.join(relative);
        if let Some(parent) = target.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut output = match File::create(&target) {
            Ok(file) => file,
            Err(error) => {
                failed = Some(error.into());
                return Err(sevenz_rust::Error::other("create file failed"));
            }
        };
        if let Err(error) = io::copy(reader, &mut output) {
            failed = Some(error.into());
            return Err(sevenz_rust::Error::other("extract file failed"));
        }
        Ok(true)
    })
    .map_err(|error| failed.take().unwrap_or_else(|| anyhow!("解压 7z 失败: {error}")))?;
    Ok(())
}

fn extract_rar(src: &Path, dest: &Path) -> Result<()> {
    let mut archive = rar_reader::Archive::open_path(src, rar_reader::Limits::default())
        .with_context(|| format!("无法读取 RAR 压缩包: {}", src.display()))?;
    for index in 0..archive.entries().len() {
        let entry = &archive.entries()[index];
        if entry.is_link() {
            bail!("RAR 压缩包包含不支持的链接: {}", entry.name);
        }
        let relative = safe_relative_path(&entry.name)?;
        let target = dest.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut output = File::create(&target)?;
        archive.extract(index, &mut output)?;
    }
    Ok(())
}

fn copy_dir(source: &Path, destination: &Path) -> Result<()> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)?.flatten() {
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        let target = destination.join(entry.file_name());
        if metadata.is_dir() {
            copy_dir(&path, &target)?;
        } else if metadata.is_file() {
            fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

fn remove_dir_if_exists(path: &Path) {
    if path.is_dir() {
        let _ = fs::remove_dir_all(path);
    }
}

fn kind_from_type(text: &str) -> ItemKind {
    match text.trim().to_ascii_lowercase().as_str() {
        "bool" | "boolean" => ItemKind::Bool,
        "int" | "integer" | "float" | "double" | "number" => ItemKind::Number,
        "key" | "hotkey" => ItemKind::Hotkey,
        _ => ItemKind::Text,
    }
}

/// 从 `config.ini` 内容生成插件清单。
pub fn manifest_from_ini(id: &str, dir_name: &str, text: &str, fallback_name: &str) -> PluginManifest {
    let sections = parse_ini(text);
    let general = sections
        .iter()
        .find(|section| section.name.eq_ignore_ascii_case("General"));
    let name = general
        .and_then(|section| section.get("Name"))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(fallback_name)
        .to_owned();
    let description = general
        .and_then(|section| section.get("Description"))
        .unwrap_or_default()
        .to_owned();
    let developer = general
        .and_then(|section| section.get("Developer"))
        .unwrap_or_default()
        .to_owned();
    let file = general
        .and_then(|section| section.get("File"))
        .unwrap_or_default()
        .to_owned();
    let version = general
        .and_then(|section| section.get("Version"))
        .unwrap_or_default()
        .to_owned();
    let game_version = general
        .and_then(|section| section.get("GameVersion"))
        .unwrap_or_default()
        .to_owned();

    let mut items = Vec::new();
    for section in &sections {
        if section.name.eq_ignore_ascii_case("General") || section.name.eq_ignore_ascii_case("DEV") {
            continue;
        }
        let raw_type = section.get("Type").unwrap_or("string");
        let kind = kind_from_type(raw_type);
        let raw = section.get("Value").unwrap_or_default();
        let decimals = if raw_type.trim().eq_ignore_ascii_case("int") {
            Some(0)
        } else {
            None
        };
        let default = match kind {
            ItemKind::Bool => Value::Bool(matches!(
                raw.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )),
            ItemKind::Number => {
                if let Ok(int) = raw.trim().parse::<i64>() {
                    Value::from(int)
                } else if let Ok(float) = raw.trim().parse::<f64>() {
                    Value::from(float)
                } else {
                    Value::from(0)
                }
            }
            ItemKind::Hotkey => Value::from(raw.trim().parse::<i64>().unwrap_or(0)),
            _ => Value::String(raw.to_owned()),
        };
        items.push(PluginItem {
            key: section.name.clone(),
            label: section
                .get("Name")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(&section.name)
                .to_owned(),
            kind,
            default,
            group: Some("options".to_owned()),
            desc: section.get("Description").unwrap_or_default().to_owned(),
            min: None,
            max: None,
            step: None,
            unit: String::new(),
            decimals,
            options: Vec::new(),
            placeholder: String::new(),
            visible_when: Map::new(),
            wide: matches!(kind, ItemKind::Text),
            ini_section: Some(section.name.clone()),
        });
    }

    PluginManifest {
        schema: 1,
        id: id.to_owned(),
        name: name.clone(),
        short_name: None,
        description: description.clone(),
        author: if developer.is_empty() {
            "外部插件".to_owned()
        } else {
            developer.clone()
        },
        icon: "zap".to_owned(),
        default_enabled: false,
        bind: PluginBind::ExternalIni {
            dll: file,
            subdir: String::new(),
            display_name: name,
            description,
            developer,
            version,
            game_version,
            dir: Some(dir_name.to_owned()),
        },
        update: None,
        groups: vec![PluginGroup {
            id: "options".to_owned(),
            title: "插件设置".to_owned(),
        }],
        items,
    }
}

fn write_manifest(plugin_dir: &Path, manifest: &PluginManifest) -> Result<()> {
    let text = serde_json::to_string_pretty(manifest)?;
    fs::write(plugin_dir.join("plugin.json"), text)?;
    Ok(())
}

/// 从原生 `plugin.json` 清单生成外部插件清单（补充 `dir` 绑定）。
pub fn manifest_from_json(id: &str, dir_name: &str, text: &str) -> Result<PluginManifest> {
    let mut manifest: PluginManifest =
        serde_json::from_str(text).context("plugin.json 清单格式错误")?;
    manifest.id = id.to_owned();
    match &mut manifest.bind {
        PluginBind::ExternalJson { dir, .. } | PluginBind::ExternalIni { dir, .. } => {
            *dir = Some(dir_name.to_owned());
        }
        PluginBind::None | PluginBind::IslandShm => {
            bail!("plugin.json 需要声明 external_json 或 external_ini 绑定（指定要注入的 DLL）");
        }
    }
    match &manifest.bind {
        PluginBind::ExternalJson { dll, .. } | PluginBind::ExternalIni { dll, .. } => {
            if dll.trim().is_empty()
                || !dll.to_ascii_lowercase().ends_with(".dll")
                || dll.contains(['/', '\\'])
            {
                bail!("plugin.json 的 bind.dll 缺少有效的 DLL 文件名");
            }
        }
        _ => {}
    }
    Ok(manifest)
}

/// 校验原生 `plugin.json` 是否为外部插件可用的 DLL 绑定。
fn validate_json_manifest(text: &str) -> Result<()> {
    let manifest: PluginManifest =
        serde_json::from_str(text).context("plugin.json 清单格式错误")?;
    if !manifest.bind.is_external() {
        bail!("plugin.json 需要声明 external_json 或 external_ini 绑定");
    }
    match &manifest.bind {
        PluginBind::ExternalJson { dll, .. } | PluginBind::ExternalIni { dll, .. } => {
            if dll.trim().is_empty()
                || !dll.to_ascii_lowercase().ends_with(".dll")
                || dll.contains(['/', '\\'])
            {
                bail!("plugin.json 的 bind.dll 缺少有效的 DLL 文件名");
            }
        }
        _ => {}
    }
    Ok(())
}

/// 导入外部插件：支持文件夹、ZIP、7z、RAR 或单个 DLL。返回生成的插件 ID。
pub fn import_plugin(data_dir: &Path, source: &Path) -> Result<String> {
    let source = source
        .canonicalize()
        .with_context(|| format!("无法访问插件来源: {}", source.display()))?;
    if !source.exists() {
        bail!("插件来源不存在: {}", source.display());
    }
    let plugins_dir = data_dir.join("plugins");
    fs::create_dir_all(&plugins_dir)?;

    let fallback_name = source
        .file_stem()
        .map(|value| value.to_string_lossy().into_owned())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "plugin".to_owned());

    let staging = plugins_dir.join(format!(".import-{}", uuid::Uuid::new_v4().simple()));
    remove_dir_if_exists(&staging);
    fs::create_dir_all(&staging)?;
    let result = (|| -> Result<String> {
        let extension = source
            .extension()
            .map(|value| value.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();

        // 把插件内容整理到 staging（配置文件与 DLL 位于其顶层）。
        if source.is_dir() {
            let root = if find_json_manifest(&source).is_some() || find_config_ini(&source).is_some() {
                source.clone()
            } else if let Some(json) = find_json_manifest_recursive(&source) {
                json.parent().map(Path::to_path_buf).unwrap_or_else(|| source.clone())
            } else if let Some(ini) = find_config_ini_recursive(&source) {
                ini.parent().map(Path::to_path_buf).unwrap_or_else(|| source.clone())
            } else {
                bail!("所选文件夹内未找到 plugin.json 或 config.ini");
            };
            copy_dir(&root, &staging)?;
        } else if extension == "dll" {
            fs::copy(&source, staging.join(source.file_name().unwrap()))?;
            // 同目录存在原生 plugin.json 且其 bind.dll 指向所选 DLL 时一并复制。
            let mut has_json_manifest = false;
            if let Some(parent) = source.parent() {
                if let Some(manifest_path) = find_json_manifest(parent) {
                    if let Ok(text) = fs::read_to_string(&manifest_path) {
                        if validate_json_manifest(&text).is_ok() {
                            if let Ok(manifest) = serde_json::from_str::<PluginManifest>(&text) {
                                let dll_name = source
                                    .file_name()
                                    .map(|name| name.to_string_lossy().to_ascii_lowercase())
                                    .unwrap_or_default();
                                let points_to = match &manifest.bind {
                                    PluginBind::ExternalJson { dll, .. }
                                    | PluginBind::ExternalIni { dll, .. } => {
                                        dll.eq_ignore_ascii_case(&dll_name)
                                    }
                                    _ => false,
                                };
                                if points_to {
                                    fs::copy(&manifest_path, staging.join("plugin.json"))?;
                                    has_json_manifest = true;
                                }
                            }
                        }
                    }
                }
            }
            let mut has_config = has_json_manifest;
            if !has_config {
                if let Some(parent) = source.parent() {
                    if let Some(config) = find_config_ini(parent) {
                        let text = fs::read_to_string(&config).unwrap_or_default();
                        let parsed = parse_ini(&text);
                        let general = parsed
                            .iter()
                            .find(|section| section.name.eq_ignore_ascii_case("General"));
                        let file = general
                            .and_then(|section| section.get("File"))
                            .unwrap_or_default();
                        if file.eq_ignore_ascii_case(
                            &source.file_name().unwrap().to_string_lossy(),
                        ) {
                            fs::copy(&config, staging.join("config.ini"))?;
                            has_config = true;
                        }
                    }
                }
            }
            if !has_config {
                let dll_name = source.file_name().unwrap().to_string_lossy();
                let content = format!(
                    "[General]\nName = {fallback_name}\nFile = {dll_name}\n"
                );
                fs::write(staging.join("config.ini"), content)?;
            }
        } else if extension == "zip" {
            extract_zip(&source, &staging)?;
        } else if extension == "7z" {
            extract_7z(&source, &staging)?;
        } else if extension == "rar" {
            extract_rar(&source, &staging)?;
        } else {
            // 选择插件目录里的 config.ini / plugin.json（或其他文件）时，按所在目录导入。
            let parent = source.parent().map(Path::to_path_buf);
            let folder = parent
                .filter(|dir| find_config_ini(dir).is_some() || find_json_manifest(dir).is_some());
            if let Some(folder) = folder {
                copy_dir(&folder, &staging)?;
            } else {
                bail!("不支持的插件格式: .{extension}（支持文件夹、ZIP、7z、RAR 或 DLL）");
            }
        }

        // 若压缩包多包了一层目录，把 plugin.json / config.ini 所在目录提升到 staging 顶层。
        if find_json_manifest(&staging).is_none() && find_config_ini(&staging).is_none() {
            let nested = find_json_manifest_recursive(&staging)
                .or_else(|| find_config_ini_recursive(&staging));
            if let Some(marker) = nested {
                if let Some(root) = marker.parent().map(Path::to_path_buf) {
                    let promoted = plugins_dir.join(format!(".promote-{}", uuid::Uuid::new_v4().simple()));
                    remove_dir_if_exists(&promoted);
                    fs::create_dir_all(&promoted)?;
                    copy_dir(&root, &promoted)?;
                    remove_dir_if_exists(&staging);
                    fs::rename(&promoted, &staging)
                        .with_context(|| format!("整理插件目录失败: {}", staging.display()))?;
                }
            }
        }

        // 原生 JSON 插件优先：plugin.json 声明 external_json / external_ini 绑定。
        if let Some(manifest_path) = find_json_manifest(&staging) {
            let text = fs::read_to_string(&manifest_path)
                .with_context(|| format!("读取 {} 失败", manifest_path.display()))?;
            validate_json_manifest(&text)?;
            let parsed: PluginManifest =
                serde_json::from_str(&text).context("plugin.json 清单格式错误")?;
            let dll = match &parsed.bind {
                PluginBind::ExternalJson { dll, .. } | PluginBind::ExternalIni { dll, .. } => {
                    dll.clone()
                }
                _ => unreachable!(),
            };
            if !staging.join(&dll).is_file() {
                bail!("插件包内缺少 plugin.json 指定的 DLL: {dll}");
            }
            let id = unique_id(&plugins_dir, &fallback_name);
            let manifest = manifest_from_json(&id, &id, &text)?;
            write_manifest(&staging, &manifest)?;
            let target = plugins_dir.join(&id);
            remove_dir_if_exists(&target);
            fs::rename(&staging, &target)
                .with_context(|| format!("保存插件目录失败: {}", target.display()))?;
            return Ok(id);
        }

        let config_path = find_config_ini(&staging).ok_or_else(|| {
            anyhow!("插件包内未找到 plugin.json 或 config.ini，无法识别插件配置格式")
        })?;
        let text = fs::read_to_string(&config_path)
            .with_context(|| format!("读取 {} 失败", config_path.display()))?;
        let sections = parse_ini(&text);
        let general = sections
            .iter()
            .find(|section| section.name.eq_ignore_ascii_case("General"))
            .ok_or_else(|| anyhow!("config.ini 缺少 [General] 段"))?;
        let dll = general.get("File").unwrap_or_default().trim().to_owned();
        if dll.is_empty() || !dll.to_ascii_lowercase().ends_with(".dll") {
            bail!("config.ini 的 [General] 段缺少有效的 File（插件 DLL）");
        }
        let dll_path = staging.join(&dll);
        if !dll_path.is_file() {
            bail!("插件包内缺少 config.ini 指定的 DLL: {dll}");
        }

        let id = unique_id(&plugins_dir, &fallback_name);
        let manifest = manifest_from_ini(&id, &id, &text, &fallback_name);
        write_manifest(&staging, &manifest)?;
        let target = plugins_dir.join(&id);
        remove_dir_if_exists(&target);
        fs::rename(&staging, &target)
            .with_context(|| format!("保存插件目录失败: {}", target.display()))?;
        Ok(id)
    })();
    if result.is_err() {
        remove_dir_if_exists(&staging);
    }
    result
}

/// 移除外部插件目录。
pub fn remove_plugin(data_dir: &Path, dir_name: &str) -> Result<()> {
    if dir_name.trim().is_empty() || dir_name.contains(['/', '\\', '.']) {
        bail!("无效的外部插件目录");
    }
    if BUILTIN_IDS.contains(&dir_name) {
        bail!("内置插件不能移除");
    }
    let target = data_dir.join("plugins").join(dir_name);
    if target.is_dir() {
        fs::remove_dir_all(&target)
            .with_context(|| format!("移除插件目录失败: {}", target.display()))?;
    }
    Ok(())
}

fn ini_value(item: &PluginItem, plugins: &PluginMap, plugin_id: &str) -> String {
    match item.kind {
        ItemKind::Bool => {
            if bool_of(plugins, plugin_id, &item.key) {
                "1".to_owned()
            } else {
                "0".to_owned()
            }
        }
        ItemKind::Number => {
            if item.decimals == Some(0) {
                int_of(plugins, plugin_id, &item.key).to_string()
            } else {
                let value = number_of(plugins, plugin_id, &item.key);
                if value.fract() == 0.0 {
                    format!("{value:.1}")
                } else {
                    value.to_string()
                }
            }
        }
        ItemKind::Hotkey => int_of(plugins, plugin_id, &item.key).to_string(),
        _ => str_of(plugins, plugin_id, &item.key),
    }
}

/// 就地更新 `config.ini` 中清单里各配置项的 `Value`，保留其余键、注释与段顺序。
pub fn patch_ini_values(
    manifest: &PluginManifest,
    plugins: &PluginMap,
    path: &Path,
) -> Result<()> {
    let text = fs::read_to_string(path).with_context(|| format!("读取 {} 失败", path.display()))?;
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.lines().map(ToOwned::to_owned).collect();

    for item in &manifest.items {
        let Some(section) = item.ini_section.as_deref() else {
            continue;
        };
        let value = ini_value(item, plugins, &manifest.id);
        let mut start = None;
        for (index, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                if start.is_some() {
                    break;
                }
                if trimmed[1..trimmed.len() - 1].trim().eq_ignore_ascii_case(section) {
                    start = Some(index + 1);
                }
            }
        }
        let Some(start) = start else {
            lines.push(format!("[{section}]"));
            lines.push("Name = ".to_owned() + &item.label);
            lines.push(format!(
                "Type = {}",
                match item.kind {
                    ItemKind::Bool => "bool",
                    ItemKind::Number => "float",
                    ItemKind::Hotkey => "key",
                    _ => "string",
                }
            ));
            lines.push(format!("Value = {value}"));
            continue;
        };
        let mut updated = false;
        let mut end = start;
        while end < lines.len() {
            let trimmed = lines[end].trim();
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                break;
            }
            if let Some((key, _)) = trimmed.split_once('=') {
                if key.trim().eq_ignore_ascii_case("Value") {
                    let indent: String = lines[end]
                        .chars()
                        .take_while(|ch| ch.is_whitespace())
                        .collect();
                    let key_text = key.trim();
                    lines[end] = format!("{indent}{key_text} = {value}");
                    updated = true;
                    break;
                }
            }
            end += 1;
        }
        if !updated {
            lines.insert(end, format!("Value = {value}"));
        }
    }

    let mut out = lines.join(newline);
    out.push_str(newline);
    let tmp = path.with_extension("ini.tmp");
    fs::write(&tmp, out).with_context(|| format!("写入 {} 失败", tmp.display()))?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).with_context(|| format!("替换 {} 失败", path.display()))?;
    Ok(())
}

/// 读取外部插件目录中与清单对应的 `config.ini` 路径。
pub fn plugin_config_path(data_dir: &Path, dir_name: &str) -> PathBuf {
    data_dir.join("plugins").join(dir_name).join("config.ini")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "citlali-external-{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn builds_manifest_from_fufu_ini() {
        let text = "\u{feff}[General]\nName = 测试插件\nDescription = 示例\nDeveloper = 作者\nFile = Demo.dll\nVersion = 1.2.3\nGameVersion = 7.3\n\n[FpsUnlock]\nName = 解锁帧率\nType = bool\nValue = 1\n\n[TargetFps]\nName = 目标帧率\nType = int\nValue = 120\n\n[Hotkey]\nName = 快捷键\nType = key\nValue = 45\n\n[Note]\nName = 文本\nType = string\nValue = 你好\n";
        let manifest = manifest_from_ini("demo", "demo", text, "demo");
        assert_eq!(manifest.name, "测试插件");
        assert_eq!(manifest.author, "作者");
        assert_eq!(manifest.items.len(), 4);
        assert_eq!(manifest.items[0].kind, ItemKind::Bool);
        assert_eq!(manifest.items[0].ini_section.as_deref(), Some("FpsUnlock"));
        assert_eq!(manifest.items[1].kind, ItemKind::Number);
        assert_eq!(manifest.items[2].kind, ItemKind::Hotkey);
        assert_eq!(manifest.items[3].kind, ItemKind::Text);
        let PluginBind::ExternalIni { dll, dir, .. } = &manifest.bind else {
            panic!("bind should be external ini");
        };
        assert_eq!(dll, "Demo.dll");
        assert_eq!(dir.as_deref(), Some("demo"));
    }

    #[test]
    fn patches_values_preserving_other_keys() {
        let root = temp_root("patch");
        let ini = root.join("config.ini");
        fs::write(
            &ini,
            "[General]\nName = Demo\nFile = Demo.dll\n\n[Show]\nName = 显示\nType = bool\nValue = 1\nhelp = Assets/a.gif\n",
        )
        .unwrap();
        let manifest = manifest_from_ini("demo", "demo", &fs::read_to_string(&ini).unwrap(), "demo");
        let mut plugins = PluginMap::new();
        plugins.insert(
            "demo".to_owned(),
            crate::config::PluginConfig {
                enabled: true,
                values: serde_json::json!({ "Show": false })
                    .as_object()
                    .cloned()
                    .unwrap(),
            },
        );
        patch_ini_values(&manifest, &plugins, &ini).unwrap();
        let updated = fs::read_to_string(&ini).unwrap();
        assert!(updated.contains("Value = 0"));
        assert!(updated.contains("help = Assets/a.gif"));
        assert!(updated.contains("File = Demo.dll"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn imports_zip_plugin() {
        let root = temp_root("zip");
        let zip_path = root.join("demo.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            writer.start_file("Demo/config.ini", options).unwrap();
            writer
                .write_all(b"[General]\nName = Demo\nFile = Demo.dll\n\n[Show]\nName = Show\nType = bool\nValue = 1\n")
                .unwrap();
            writer.start_file("Demo/Demo.dll", options).unwrap();
            writer.write_all(b"MZ").unwrap();
            writer.finish().unwrap();
        }
        let data = root.join("data");
        let id = import_plugin(&data, &zip_path).unwrap();
        let dir = data.join("plugins").join(&id);
        assert!(dir.join("plugin.json").is_file());
        assert!(dir.join("config.ini").is_file());
        assert!(dir.join("Demo.dll").is_file());
        let manifest: PluginManifest =
            serde_json::from_str(&fs::read_to_string(dir.join("plugin.json")).unwrap()).unwrap();
        assert_eq!(manifest.id, id);
        assert_eq!(manifest.name, "Demo");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn imports_json_plugin_folder_and_writes_config() {
        use crate::plugins::{write_external_json, PluginMap};
        let root = temp_root("json");
        let source = root.join("JsonPlugin");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("JsonDemo.dll"), b"MZ").unwrap();
        fs::write(
            source.join("plugin.json"),
            r#"{
                "id": "whatever",
                "name": "JSON 插件",
                "author": "Tester",
                "description": "示例 JSON 插件",
                "bind": { "kind": "external_json", "dll": "JsonDemo.dll", "config_file": "config.json" },
                "groups": [{ "id": "main", "title": "设置" }],
                "items": [
                    { "key": "enabled_flag", "label": "开关", "type": "bool", "default": true, "group": "main" },
                    { "key": "speed", "label": "速度", "type": "number", "default": 5, "group": "main" }
                ]
            }"#,
        )
        .unwrap();
        let data = root.join("data");
        let id = import_plugin(&data, &source).unwrap();
        let dir = data.join("plugins").join(&id);
        let manifest: PluginManifest =
            serde_json::from_str(&fs::read_to_string(dir.join("plugin.json")).unwrap()).unwrap();
        assert_eq!(manifest.id, id);
        assert_eq!(manifest.name, "JSON 插件");
        let PluginBind::ExternalJson { dll, dir: bind_dir, .. } = &manifest.bind else {
            panic!("bind should be external_json");
        };
        assert_eq!(dll, "JsonDemo.dll");
        assert_eq!(bind_dir.as_deref(), Some(id.as_str()));

        let mut plugins = PluginMap::new();
        plugins.insert(
            id.clone(),
            crate::config::PluginConfig {
                enabled: true,
                values: serde_json::json!({ "enabled_flag": false, "speed": 9 })
                    .as_object()
                    .cloned()
                    .unwrap(),
            },
        );
        write_external_json(&manifest, &plugins, &dir).unwrap();
        let written: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(dir.join("config.json")).unwrap()).unwrap();
        assert_eq!(written["values"]["enabled_flag"], serde_json::json!(false));
        assert_eq!(written["values"]["speed"], serde_json::json!(9));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn imports_json_plugin_zip_and_preserves_existing_keys() {
        use crate::plugins::{write_external_json, PluginMap};
        let root = temp_root("jsonzip");
        let zip_path = root.join("json-plugin.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            writer
                .start_file(
                    "Nested/plugin.json",
                    options,
                )
                .unwrap();
            writer
                .write_all(
                    r#"{
                        "id": "jsonzip",
                        "name": "压缩包 JSON 插件",
                        "bind": { "kind": "external_json", "dll": "Demo.dll" },
                        "items": [{ "key": "flag", "label": "Flag", "type": "bool", "default": false }]
                    }"#
                        .as_bytes(),
                )
                .unwrap();
            writer.start_file("Nested/Demo.dll", options).unwrap();
            writer.write_all(b"MZ").unwrap();
            writer.start_file("Nested/config.json", options).unwrap();
            writer
                .write_all(br#"{ "values": { "keep_me": "yes" }, "extra": 1 }"#)
                .unwrap();
            writer.finish().unwrap();
        }
        let data = root.join("data");
        let id = import_plugin(&data, &zip_path).unwrap();
        let dir = data.join("plugins").join(&id);
        assert!(dir.join("plugin.json").is_file());
        assert!(dir.join("Demo.dll").is_file());
        let manifest: PluginManifest =
            serde_json::from_str(&fs::read_to_string(dir.join("plugin.json")).unwrap()).unwrap();
        let mut plugins = PluginMap::new();
        plugins.insert(
            id.clone(),
            crate::config::PluginConfig {
                enabled: true,
                values: serde_json::json!({ "flag": true })
                    .as_object()
                    .cloned()
                    .unwrap(),
            },
        );
        write_external_json(&manifest, &plugins, &dir).unwrap();
        let written: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(dir.join("config.json")).unwrap()).unwrap();
        assert_eq!(written["values"]["flag"], serde_json::json!(true));
        assert_eq!(written["values"]["keep_me"], serde_json::json!("yes"));
        assert_eq!(written["extra"], serde_json::json!(1));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn imports_single_dll_with_json_manifest() {
        let root = temp_root("dlljson");
        let source = root.join("src");
        fs::create_dir_all(&source).unwrap();
        let dll = source.join("SoloJson.dll");
        fs::write(&dll, b"MZ").unwrap();
        fs::write(
            source.join("plugin.json"),
            r#"{ "id": "solojson", "name": "Solo JSON", "bind": { "kind": "external_json", "dll": "SoloJson.dll" }, "items": [] }"#,
        )
        .unwrap();
        let data = root.join("data");
        let id = import_plugin(&data, &dll).unwrap();
        let dir = data.join("plugins").join(&id);
        assert!(dir.join("SoloJson.dll").is_file());
        assert!(dir.join("plugin.json").is_file());
        assert!(!dir.join("config.ini").is_file());
        let manifest: PluginManifest =
            serde_json::from_str(&fs::read_to_string(dir.join("plugin.json")).unwrap()).unwrap();
        assert!(matches!(manifest.bind, PluginBind::ExternalJson { .. }));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn imports_single_dll() {
        let root = temp_root("dll");
        let dll = root.join("Solo.dll");
        fs::write(&dll, b"MZ").unwrap();
        let data = root.join("data");
        let id = import_plugin(&data, &dll).unwrap();
        let dir = data.join("plugins").join(&id);
        assert!(dir.join("Solo.dll").is_file());
        let ini = fs::read_to_string(dir.join("config.ini")).unwrap();
        assert!(ini.contains("File = Solo.dll"));
        let _ = fs::remove_dir_all(&root);
    }
}
