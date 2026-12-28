//! CitlaliIsland 的共享内存控制块与配置文件下发。
//!
//! 共享内存只保留控制面（状态、UID、偏移表、配置修订号与配置文件路径），
//! 业务配置以 JSON 文件形式写入磁盘，插件检测修订号变化后热加载。
//! 布局与 `CitlaliIsland/src/contract/SharedConfig.h` 中的 `SharedHeader` 保持一致。

use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{fence, Ordering};

use anyhow::{Context, Result};
use serde_json::Value;

use crate::win::system::SharedMapping;

pub const ISLAND_SHM_NAME: &str = "4F3E8543-40F7-4808-82DC-21E48A6037A7";
pub const ISLAND_SHM_SIZE: usize = 4096;
pub const CONFIG_PATH_CHARS: usize = 260;
pub const OFFSET_SLOTS: usize = 45;

#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub struct IslandEnvironmentView {
    pub size: u32,
    pub state: u32,
    pub last_error: u32,
    pub uid: u32,
}

#[derive(Clone, Copy)]
#[repr(C)]
struct FixedU16<const N: usize>([u16; N]);

impl<const N: usize> Default for FixedU16<N> {
    fn default() -> Self {
        Self([0u16; N])
    }
}

/// 共享内存控制块。字段顺序必须与插件侧 `contract::SharedHeader` 一致。
#[derive(Clone, Copy)]
#[repr(C)]
struct SharedHeader {
    bytes: u32,
    state: u32,
    last_error: u32,
    uid: u32,
    is_oversea: i32,
    provide_offsets: i32,
    config_revision: u32,
    reserved: u32,
    config_path: FixedU16<CONFIG_PATH_CHARS>,
    offsets: [u32; OFFSET_SLOTS],
}

impl Default for SharedHeader {
    fn default() -> Self {
        Self {
            bytes: std::mem::size_of::<Self>() as u32,
            state: 0,
            last_error: 0,
            uid: 0,
            is_oversea: 0,
            provide_offsets: 0,
            config_revision: 0,
            reserved: 0,
            config_path: FixedU16::default(),
            offsets: [0; OFFSET_SLOTS],
        }
    }
}

const _: () = assert!(
    std::mem::size_of::<SharedHeader>() == 8 * 4 + CONFIG_PATH_CHARS * 2 + OFFSET_SLOTS * 4
);

fn write_config_path(dest: &mut FixedU16<CONFIG_PATH_CHARS>, path: &Path) {
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .take(CONFIG_PATH_CHARS - 1)
        .collect();
    dest.0.fill(0);
    dest.0[..wide.len()].copy_from_slice(&wide);
}

/// 持有共享内存控制块，并在配置变化时把键值写入 JSON 文件并递增修订号。
pub struct IslandShared {
    mapping: SharedMapping,
    config_path: PathBuf,
    written: Option<String>,
}

unsafe impl Send for IslandShared {}

impl IslandShared {
    /// 创建共享内存控制块，并写入首份配置与初始修订号。
    pub fn create(config_path: &Path, initial_values: &Value, is_oversea: bool) -> Result<Self> {
        let mapping = SharedMapping::create(ISLAND_SHM_NAME, ISLAND_SHM_SIZE)?;
        let mut shared = Self {
            mapping,
            config_path: config_path.to_path_buf(),
            written: None,
        };
        unsafe {
            let header = &mut *shared.mapping.as_mut_ptr::<SharedHeader>();
            *header = SharedHeader::default();
            header.is_oversea = i32::from(is_oversea);
            write_config_path(&mut header.config_path, config_path);
        }
        shared.sync(initial_values)?;
        Ok(shared)
    }

    /// 同步配置值：内容无变化时不重复写盘；写入后更新修订号通知插件重新加载。
    pub fn sync(&mut self, values: &Value) -> Result<()> {
        let text = serde_json::to_string_pretty(&serde_json::json!({ "values": values }))?;
        if self.written.as_deref() == Some(text.as_str()) {
            return Ok(());
        }
        if let Some(parent) = self.config_path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("创建插件配置目录失败: {}", parent.display()))?;
        }
        let tmp = self.config_path.with_extension("json.tmp");
        fs::write(&tmp, &text)
            .with_context(|| format!("写入插件配置失败: {}", tmp.display()))?;
        if self.config_path.exists() {
            let _ = fs::remove_file(&self.config_path);
        }
        fs::rename(&tmp, &self.config_path)
            .with_context(|| format!("替换插件配置失败: {}", self.config_path.display()))?;
        fence(Ordering::Release);
        unsafe {
            let header = &mut *self.mapping.as_mut_ptr::<SharedHeader>();
            header.config_revision = header.config_revision.wrapping_add(1).max(1);
        }
        self.written = Some(text);
        Ok(())
    }

    pub fn view(&self) -> IslandEnvironmentView {
        unsafe {
            let header = &*self.mapping.as_mut_ptr::<SharedHeader>();
            IslandEnvironmentView {
                size: header.bytes,
                state: header.state,
                last_error: header.last_error,
                uid: header.uid,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_header_layout_matches_plugin() {
        // 与 C++ SharedHeader 的 static_assert 保持一致
        assert_eq!(std::mem::size_of::<SharedHeader>(), 732);
    }

    #[test]
    fn writes_config_path_into_header() {
        let mut header = SharedHeader::default();
        write_config_path(&mut header.config_path, Path::new("C:\\data\\island-config.json"));
        let end = header
            .config_path
            .0
            .iter()
            .position(|unit| *unit == 0)
            .unwrap();
        let text = String::from_utf16(&header.config_path.0[..end]).unwrap();
        assert_eq!(text, "C:\\data\\island-config.json");
    }
}
