//! 现代 Windows 通用文件对话框（IFileOpenDialog）。
//!
//! 单个对话框同时支持：
//! - 选择插件压缩包（ZIP / 7z / RAR）、单个 DLL 或配置文件（config.ini / plugin.json）；
//! - 通过底部自定义按钮「选择当前文件夹」直接选中当前浏览的文件夹。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use windows::core::{implement, w, Interface, Ref, HRESULT, PCWSTR};
use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::SystemServices::SFGAO_FOLDER;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, FDE_OVERWRITE_RESPONSE, FDE_SHAREVIOLATION_RESPONSE, FDEOR_DEFAULT,
    FDESVR_DEFAULT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, IFileDialog,
    IFileDialogControlEvents, IFileDialogControlEvents_Impl, IFileDialogCustomize,
    IFileDialogEvents, IFileDialogEvents_Impl, IShellItem, SIGDN_FILESYSPATH,
};

const CONTROL_CHOOSE_FOLDER: u32 = 1001;

/// 事件处理器：当用户点击「选择当前文件夹」时记录文件夹并关闭对话框。
#[implement(IFileDialogEvents, IFileDialogControlEvents)]
struct DialogEvents {
    folder: Rc<RefCell<Option<PathBuf>>>,
}

fn shell_item_path(item: &IShellItem) -> Option<PathBuf> {
    unsafe {
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let text = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as *const core::ffi::c_void));
        text.filter(|value| !value.is_empty()).map(PathBuf::from)
    }
}

#[allow(non_snake_case)]
impl IFileDialogEvents_Impl for DialogEvents_Impl {
    fn OnFileOk(&self, _pfd: Ref<IFileDialog>) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnFolderChanging(
        &self,
        _pfd: Ref<IFileDialog>,
        _psifolder: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnFolderChange(&self, _pfd: Ref<IFileDialog>) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnSelectionChange(&self, _pfd: Ref<IFileDialog>) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnShareViolation(
        &self,
        _pfd: Ref<IFileDialog>,
        _psi: Ref<IShellItem>,
    ) -> windows::core::Result<FDE_SHAREVIOLATION_RESPONSE> {
        Ok(FDESVR_DEFAULT)
    }

    fn OnTypeChange(&self, _pfd: Ref<IFileDialog>) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnOverwrite(
        &self,
        _pfd: Ref<IFileDialog>,
        _psi: Ref<IShellItem>,
    ) -> windows::core::Result<FDE_OVERWRITE_RESPONSE> {
        Ok(FDEOR_DEFAULT)
    }
}

#[allow(non_snake_case)]
impl IFileDialogControlEvents_Impl for DialogEvents_Impl {
    fn OnItemSelected(
        &self,
        _pfdc: Ref<IFileDialogCustomize>,
        _dwidctl: u32,
        _dwiditem: u32,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnButtonClicked(
        &self,
        pfdc: Ref<IFileDialogCustomize>,
        dwidctl: u32,
    ) -> windows::core::Result<()> {
        if dwidctl == CONTROL_CHOOSE_FOLDER {
            if let Some(customize) = pfdc.as_ref() {
                if let Ok(dialog) = customize.cast::<IFileDialog>() {
                    // 优先取当前选中的文件夹；否则取当前正在浏览的文件夹。
                    let folder = unsafe {
                        dialog
                            .GetCurrentSelection()
                            .ok()
                            .filter(|item| {
                                item.GetAttributes(SFGAO_FOLDER)
                                    .map(|flags| flags.0 & SFGAO_FOLDER.0 != 0)
                                    .unwrap_or(false)
                            })
                            .or_else(|| dialog.GetFolder().ok())
                    };
                    if let Some(folder) = folder {
                        if let Some(path) = shell_item_path(&folder) {
                            *self.folder.borrow_mut() = Some(path);
                        }
                    }
                    // Show 会以该 HRESULT 返回；结果已记录在 folder 中，GetResult 不再可用。
                    let _ = unsafe { dialog.Close(HRESULT(0)) };
                }
            }
        }
        Ok(())
    }

    fn OnCheckButtonToggled(
        &self,
        _pfdc: Ref<IFileDialogCustomize>,
        _dwidctl: u32,
        _bchecked: windows::core::BOOL,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnControlActivating(
        &self,
        _pfdc: Ref<IFileDialogCustomize>,
        _dwidctl: u32,
    ) -> windows::core::Result<()> {
        Ok(())
    }
}

fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn pick_inner(title: &str, owner_hwnd: isize) -> Option<PathBuf> {
    let dialog: IFileDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;

    let title_w = to_wide(title);
    let _ = dialog.SetTitle(PCWSTR(title_w.as_ptr()));

    let filters = [
        COMDLG_FILTERSPEC {
            pszName: w!("支持的插件 (*.zip;*.7z;*.rar;*.dll)"),
            pszSpec: w!("*.zip;*.7z;*.rar;*.dll"),
        },
        COMDLG_FILTERSPEC {
            pszName: w!("插件压缩包 (*.zip;*.7z;*.rar)"),
            pszSpec: w!("*.zip;*.7z;*.rar"),
        },
        COMDLG_FILTERSPEC {
            pszName: w!("插件 DLL (*.dll)"),
            pszSpec: w!("*.dll"),
        },
        COMDLG_FILTERSPEC {
            pszName: w!("插件配置文件 (*.ini;*.json)"),
            pszSpec: w!("*.ini;*.json"),
        },
        COMDLG_FILTERSPEC {
            pszName: w!("所有文件 (*.*)"),
            pszSpec: w!("*.*"),
        },
    ];
    dialog.SetFileTypes(&filters).ok()?;
    let _ = dialog.SetFileTypeIndex(1);

    if let Ok(options) = dialog.GetOptions() {
        let _ = dialog.SetOptions(options | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST);
    }

    let customize: IFileDialogCustomize = dialog.cast().ok()?;
    let _ = customize.AddPushButton(CONTROL_CHOOSE_FOLDER, w!("选择当前文件夹"));

    let folder: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));
    let handler: IFileDialogEvents = DialogEvents {
        folder: folder.clone(),
    }
    .into();
    let cookie = dialog.Advise(&handler).ok()?;

    let owner = if owner_hwnd == 0 {
        None
    } else {
        Some(HWND(owner_hwnd as *mut core::ffi::c_void))
    };
    let show = dialog.Show(owner);
    let _ = dialog.Unadvise(cookie);

    if let Some(path) = folder.borrow_mut().take() {
        return Some(path);
    }

    if let Err(error) = show {
        if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
            return None;
        }
        return None;
    }

    let item = dialog.GetResult().ok()?;
    shell_item_path(&item)
}

/// 打开系统颜色选择对话框，返回 `0xRRGGBB` 格式的颜色；取消时返回 None。
/// `owner_hwnd` 为父窗口句柄（0 表示无父窗口）。
pub fn pick_color(initial_rgb: u32, owner_hwnd: isize) -> Option<u32> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        ChooseColorW, CC_ANYCOLOR, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW,
    };

    // COLORREF 为 0x00BBGGRR，与 0xRRGGBB 字节序相反。
    let rgb_to_colorref = |rgb: u32| -> u32 {
        ((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF)
    };
    let mut custom_colors = [0u32; 16];
    let mut dialog = CHOOSECOLORW {
        lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: owner_hwnd as _,
        hInstance: std::ptr::null_mut(),
        rgbResult: rgb_to_colorref(initial_rgb),
        lpCustColors: custom_colors.as_mut_ptr(),
        Flags: CC_RGBINIT | CC_FULLOPEN | CC_ANYCOLOR,
        lCustData: 0,
        lpfnHook: None,
        lpTemplateName: std::ptr::null(),
    };
    let picked = unsafe { ChooseColorW(&mut dialog) };
    if picked == 0 {
        return None;
    }
    Some(rgb_to_colorref(dialog.rgbResult))
}

/// 打开现代文件选择对话框：选择插件文件，或点击「选择当前文件夹」选择插件文件夹。
/// `owner_hwnd` 为父窗口句柄（0 表示无父窗口）。
pub fn pick_plugin_source(title: &str, owner_hwnd: isize) -> Option<PathBuf> {
    let com = unsafe {
        CoInitializeEx(
            None,
            COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
        )
    };
    let result = unsafe { pick_inner(title, owner_hwnd) };
    if com.is_ok() {
        unsafe { CoUninitialize() };
    }
    result
}
