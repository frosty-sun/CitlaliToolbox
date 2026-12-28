//! 系统托盘：独立消息线程创建通知区域图标与原生右键菜单。
//!
//! 菜单项顺序固定为：启动游戏、显示主页面、设置、退出。

use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::OnceLock;
use std::thread;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow, TrackPopupMenu,
    TranslateMessage, MSG, WNDCLASSW, WS_EX_TOOLWINDOW, WS_OVERLAPPED, WM_APP, WM_CLOSE,
    WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP,
    MF_STRING, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, TPM_RETURNCMD,
};

const WM_TRAY: u32 = WM_APP + 1;
const TRAY_ICON_ID: u32 = 1;

const CMD_LAUNCH: usize = 1;
const CMD_SHOW: usize = 2;
const CMD_SETTINGS: usize = 3;
const CMD_EXIT: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    Launch,
    Show,
    Settings,
    Quit,
}

pub struct TrayHandle {
    hwnd: HWND,
    receiver: Receiver<TrayEvent>,
}

// HWND 只在托盘线程创建/销毁，跨线程仅用于 PostMessageW。
unsafe impl Send for TrayHandle {}

impl TrayHandle {
    pub fn try_recv(&self) -> Option<TrayEvent> {
        self.receiver.try_recv().ok()
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        unsafe {
            let data = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: TRAY_ICON_ID,
                ..Default::default()
            };
            Shell_NotifyIconW(NIM_DELETE, &data);
            PostMessageW(self.hwnd, WM_CLOSE, 0, 0);
        }
    }
}

static SENDER: OnceLock<Sender<TrayEvent>> = OnceLock::new();

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 从 ICO 数据中挑一个适合托盘显示的 PNG 图标条目，返回 PNG 字节。
fn pick_icon_png(ico: &[u8]) -> Option<&[u8]> {
    if ico.len() < 6 {
        return None;
    }
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    let mut best: Option<(usize, &[u8])> = None;
    for index in 0..count {
        let offset = 6 + index * 16;
        if offset + 16 > ico.len() {
            break;
        }
        let width = if ico[offset] == 0 { 256 } else { ico[offset] as usize };
        let size = u32::from_le_bytes(ico[offset + 8..offset + 12].try_into().ok()?) as usize;
        let start = u32::from_le_bytes(ico[offset + 12..offset + 16].try_into().ok()?) as usize;
        let end = start.checked_add(size)?;
        if end > ico.len() {
            continue;
        }
        let bytes = &ico[start..end];
        if bytes.len() < 8 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
            continue;
        }
        // 32x32 最接近托盘默认尺寸。
        let score = if width == 32 {
            0
        } else if width == 48 {
            1
        } else if width == 16 {
            2usize
        } else {
            3 + width.abs_diff(32)
        };
        if best.map(|(current, _)| score < current).unwrap_or(true) {
            best = Some((score, bytes));
        }
    }
    best.map(|(_, bytes)| bytes)
}

unsafe extern "system" fn tray_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_TRAY => {
            let event = (lparam & 0xFFFF) as u32;
            if event == WM_LBUTTONUP {
                if let Some(sender) = SENDER.get() {
                    let _ = sender.send(TrayEvent::Show);
                }
            } else if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                show_menu(hwnd);
            }
            0
        }
        WM_COMMAND => {
            let command = wparam & 0xFFFF;
            let event = match command {
                CMD_LAUNCH => Some(TrayEvent::Launch),
                CMD_SHOW => Some(TrayEvent::Show),
                CMD_SETTINGS => Some(TrayEvent::Settings),
                CMD_EXIT => Some(TrayEvent::Quit),
                _ => None,
            };
            if let (Some(event), Some(sender)) = (event, SENDER.get()) {
                let _ = sender.send(event);
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            let data = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: TRAY_ICON_ID,
                ..Default::default()
            };
            Shell_NotifyIconW(NIM_DELETE, &data);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

fn show_menu(hwnd: HWND) {
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }
    let launch = wide("启动游戏");
    let show = wide("显示主页面");
    let settings = wide("设置");
    let exit = wide("退出");
    unsafe {
        // TrackPopupMenu 的 TPM_RETURNCMD 让菜单返回命令 ID，无需额外的 WM_COMMAND。
        AppendMenuW(menu, MF_STRING, CMD_LAUNCH, launch.as_ptr());
        AppendMenuW(menu, MF_STRING, CMD_SHOW, show.as_ptr());
        AppendMenuW(menu, MF_STRING, CMD_SETTINGS, settings.as_ptr());
        AppendMenuW(menu, MF_STRING, CMD_EXIT, exit.as_ptr());
        let mut point = POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&mut point);
        let _ = SetForegroundWindow(hwnd);
        let command = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            point.x,
            point.y,
            0,
            hwnd,
            null(),
        );
        let _ = PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        let event = match command as usize {
            CMD_LAUNCH => Some(TrayEvent::Launch),
            CMD_SHOW => Some(TrayEvent::Show),
            CMD_SETTINGS => Some(TrayEvent::Settings),
            CMD_EXIT => Some(TrayEvent::Quit),
            _ => None,
        };
        if let (Some(event), Some(sender)) = (event, SENDER.get()) {
            let _ = sender.send(event);
        }
    }
}

pub fn spawn(icon_ico: &'static [u8], tooltip: &'static str) -> Option<TrayHandle> {
    let (sender, receiver) = mpsc::channel();
    let _ = SENDER.set(sender);
    let (ready_tx, ready_rx) = mpsc::channel::<Option<isize>>();
    let thread_icon = pick_icon_png(icon_ico).map(|png| png.to_vec());
    let tooltip = tooltip.to_owned();

    thread::Builder::new()
        .name("citlali-tray".to_owned())
        .spawn(move || unsafe {
            let class_name = wide("CitlaliToolboxTrayWindow");
            let hinstance = GetModuleHandleW(null());
            let class = WNDCLASSW {
                lpfnWndProc: Some(tray_window_proc),
                hInstance: hinstance,
                lpszClassName: class_name.as_ptr(),
                ..Default::default()
            };
            let _ = RegisterClassW(&class);
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class_name.as_ptr(),
                class_name.as_ptr(),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                hinstance,
                null(),
            );
            if hwnd.is_null() {
                let _ = ready_tx.send(None);
                return;
            }

            let hicon = match thread_icon.as_deref() {
                Some(png) => CreateIconFromResourceEx(
                    png.as_ptr(),
                    png.len() as u32,
                    1,
                    0x0003_0000,
                    32,
                    32,
                    0,
                ),
                None => null_mut(),
            };

            let mut data = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: TRAY_ICON_ID,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                uCallbackMessage: WM_TRAY,
                hIcon: hicon,
                ..Default::default()
            };
            let tip = wide(&tooltip);
            let count = tip.len().min(data.szTip.len());
            data.szTip[..count].copy_from_slice(&tip[..count]);
            let added = Shell_NotifyIconW(NIM_ADD, &data);
            if added == 0 {
                let _ = ready_tx.send(None);
                DestroyWindow(hwnd);
                return;
            }
            let _ = ready_tx.send(Some(hwnd as isize));

            let mut message: MSG = std::mem::zeroed();
            while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        })
        .ok()?;

    match ready_rx.recv_timeout(std::time::Duration::from_secs(3)).ok()? {
        Some(hwnd) => Some(TrayHandle { hwnd: hwnd as HWND, receiver }),
        None => None,
    }
}
