//! 米游社网页登录：独立 Win32 窗口 + WebView2 浏览器，登录完成后读取 Cookie。

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, GetCookiesCompletedHandler,
};
use windows::core::{w, Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, PeekMessageW,
    PostMessageW, PostQuitMessage, RegisterClassW, ShowWindow, TranslateMessage, MSG, PM_REMOVE,
    SW_SHOW, WINDOW_EX_STYLE, WM_CLOSE, WM_DESTROY, WNDCLASSW, WS_OVERLAPPEDWINDOW,
    WS_VISIBLE,
};

const LOGIN_URL: &str = "https://user.mihoyo.com/login-platform/index.html?app_id=dw9y09jqjpxc&theme=passport&token_type=4&game_biz=plat_cn&ux_mode=popup&iframe_level=1";
const COOKIE_URLS: &[&str] = &[
    "https://mihoyo.com/",
    "https://api-takumi.mihoyo.com/",
    "https://user.mihoyo.com/",
];

struct LoginContext {
    done: AtomicBool,
    closed: AtomicBool,
    hwnd: AtomicIsize,
    cookies: Mutex<HashMap<String, String>>,
}

thread_local! {
    static COM_OBJECTS: RefCell<Option<(ICoreWebView2Controller, ICoreWebView2)>> =
        const { RefCell::new(None) };
    static LAST_CONTEXT: RefCell<Option<Arc<LoginContext>>> = const { RefCell::new(None) };
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn take_pwstr(value: PWSTR) -> String {
    if value.is_null() {
        return String::new();
    }
    unsafe {
        let mut len = 0usize;
        while *value.0.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(value.0, len);
        let text = String::from_utf16_lossy(slice);
        windows::Win32::System::Com::CoTaskMemFree(Some(value.0 as *const _));
        text
    }
}

fn has_login_cookies(cookies: &HashMap<String, String>) -> bool {
    let token = cookies
        .get("cookie_token")
        .or_else(|| cookies.get("cookie_token_v2"))
        .or_else(|| cookies.get("ltoken"))
        .or_else(|| cookies.get("ltoken_v2"))
        .or_else(|| cookies.get("stoken"))
        .or_else(|| cookies.get("stoken_v2"));
    let account = cookies
        .get("account_id")
        .or_else(|| cookies.get("account_id_v2"))
        .or_else(|| cookies.get("ltuid"))
        .or_else(|| cookies.get("ltuid_v2"))
        .or_else(|| cookies.get("stuid"));
    token.map(|value| !value.is_empty()).unwrap_or(false)
        && account.map(|value| !value.is_empty()).unwrap_or(false)
}

fn collect_cookies(webview: &ICoreWebView2) -> HashMap<String, String> {
    let webview = webview.clone();
    let mut result: HashMap<String, String> = HashMap::new();
    for uri in COOKIE_URLS {
        let uri_wide = wide(uri);
        let collected: Arc<Mutex<Option<HashMap<String, String>>>> = Arc::new(Mutex::new(None));
        let slot = collected.clone();
        let owner = webview.clone();
        let outcome = unsafe {
            GetCookiesCompletedHandler::wait_for_async_operation(
                Box::new(move |handler| {
                    let webview2: ICoreWebView2_2 = owner.clone().cast()?;
                    webview2
                        .CookieManager()?
                        .GetCookies(PCWSTR(uri_wide.as_ptr()), &handler)
                        .map_err(webview2_com::Error::WindowsError)
                }),
                Box::new(move |code, list| {
                    code?;
                    let mut map = HashMap::new();
                    if let Some(list) = list {
                        let mut count = 0u32;
                        let _ = list.Count(&mut count);
                        for index in 0..count {
                            if let Ok(cookie) = list.GetValueAtIndex(index) {
                                let mut name = PWSTR::null();
                                let mut value = PWSTR::null();
                                if cookie.Name(&mut name).is_ok()
                                    && cookie.Value(&mut value).is_ok()
                                {
                                    map.insert(take_pwstr(name), take_pwstr(value));
                                }
                            }
                        }
                    }
                    if let Ok(mut guard) = slot.lock() {
                        *guard = Some(map);
                    }
                    Ok(())
                }),
            )
        };
        if outcome.is_err() {
            continue;
        }
        let map = collected.lock().ok().and_then(|guard| guard.clone());
        if let Some(map) = map {
            for (name, value) in map {
                if !value.is_empty() {
                    result.entry(name).or_insert(value);
                }
            }
        }
    }
    result
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            COM_OBJECTS.with(|slot| {
                if let Some((controller, _webview)) = slot.borrow_mut().take() {
                    let _ = controller.Close();
                }
            });
            if let Some(context) = LAST_CONTEXT.with(|slot| slot.borrow().clone()) {
                context.closed.store(true, Ordering::SeqCst);
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

/// 打开米游社网页登录窗口并等待用户完成登录，返回页面 Cookie。
pub fn login(user_data_dir: &std::path::Path, timeout: Duration) -> Result<HashMap<String, String>> {
    let user_data = wide(&user_data_dir.to_string_lossy());
    // 登录页是哈希路由单页应用，必须带 `#/login` 才会渲染登录表单，否则白屏。
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    let login_url = format!("{LOGIN_URL}&t={timestamp}#/login");
    let url = wide(&login_url);
    let title = wide("米游社网页登录");
    let context = Arc::new(LoginContext {
        done: AtomicBool::new(false),
        closed: AtomicBool::new(false),
        hwnd: AtomicIsize::new(0),
        cookies: Mutex::new(HashMap::new()),
    });
    let result = context.clone();
    std::thread::Builder::new()
        .name("citlali-web-login".to_owned())
        .spawn(move || {
            if let Err(error) = run_window(&user_data, &url, &title, result.clone()) {
                let _ = error;
            }
        })
        .context("启动网页登录窗口失败")?;

    let deadline = Instant::now() + timeout;
    loop {
        if context.closed.load(Ordering::SeqCst) && !context.done.load(Ordering::SeqCst) {
            bail!("已取消网页登录");
        }
        if context.done.load(Ordering::SeqCst) {
            let cookies = context
                .cookies
                .lock()
                .map(|guard| guard.clone())
                .map_err(|_| anyhow!("读取登录 Cookie 失败"))?;
            return Ok(cookies);
        }
        if Instant::now() >= deadline {
            let hwnd = context.hwnd.load(Ordering::SeqCst);
            if hwnd != 0 {
                unsafe {
                    let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            bail!("网页登录等待超时，请重试");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn run_window(
    user_data: &[u16],
    url: &[u16],
    title: &[u16],
    context: Arc<LoginContext>,
) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(
            Some(std::ptr::null_mut()),
            COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
        );
    }
    let result = (|| -> Result<()> {
        let hinstance = unsafe { GetModuleHandleW(None).context("获取模块句柄失败")? };
        let class_name = w!("CitlaliToolboxWebLogin");
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: HINSTANCE(hinstance.0),
            lpszClassName: class_name,
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&class);
        }
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                windows::Win32::UI::WindowsAndMessaging::CW_USEDEFAULT,
                windows::Win32::UI::WindowsAndMessaging::CW_USEDEFAULT,
                520,
                700,
                None,
                None,
                Some(HINSTANCE(hinstance.0)),
                None,
            )
        }
        .context("创建网页登录窗口失败")?;
        context.hwnd.store(hwnd.0 as isize, Ordering::SeqCst);
        LAST_CONTEXT.with(|slot| *slot.borrow_mut() = Some(context.clone()));
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }

        let user_data_folder = user_data.to_vec();
        let environment = unsafe {
            let (tx, rx) = std::sync::mpsc::channel();
            CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
                Box::new(move |handler| {
                    CreateCoreWebView2EnvironmentWithOptions(
                        None,
                        PCWSTR(user_data_folder.as_ptr()),
                        None::<&ICoreWebView2EnvironmentOptions>,
                        &handler,
                    )
                    .map_err(webview2_com::Error::WindowsError)
                }),
                Box::new(move |code, environment| {
                    code?;
                    let _ = tx.send(environment);
                    Ok(())
                }),
            )
            .map_err(|error| anyhow!("初始化 WebView2 失败: {error:?}"))?;
            rx.recv()
                .map_err(|_| anyhow!("WebView2 初始化被取消"))?
                .ok_or_else(|| anyhow!("WebView2 运行环境不可用，请确认已安装 WebView2 Runtime"))?
        };

        let controller = unsafe {
            let (tx, rx) = std::sync::mpsc::channel();
            CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
                Box::new(move |handler| {
                    environment
                        .CreateCoreWebView2Controller(hwnd, &handler)
                        .map_err(webview2_com::Error::WindowsError)
                }),
                Box::new(move |code, controller| {
                    code?;
                    let _ = tx.send(controller);
                    Ok(())
                }),
            )
            .map_err(|error| anyhow!("创建 WebView2 控制器失败: {error:?}"))?;
            rx.recv()
                .map_err(|_| anyhow!("WebView2 控制器创建被取消"))?
                .ok_or_else(|| anyhow!("无法创建 WebView2 视图"))?
        };

        unsafe {
            let mut rect = RECT::default();
            let _ = GetClientRect(hwnd, &mut rect);
            let _ = controller.SetBounds(rect);
            let _ = controller.SetIsVisible(true);
        }
        let webview = unsafe { controller.CoreWebView2() }?;
        unsafe {
            if let Ok(settings) = webview.Settings() {
                let _ = settings.SetAreDevToolsEnabled(false);
                let _ = settings.SetAreDefaultContextMenusEnabled(true);
                let _ = settings.SetIsStatusBarEnabled(false);
            }
            let webview2: ICoreWebView2_2 = webview.cast()?;
            let _ = webview2.CookieManager()?.DeleteAllCookies();
            let _ = webview.Navigate(PCWSTR(url.as_ptr()));
        }
        COM_OBJECTS.with(|slot| *slot.borrow_mut() = Some((controller.clone(), webview.clone())));

        let mut last_check = Instant::now();
        let mut message: MSG = unsafe { std::mem::zeroed() };
        loop {
            let r = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) };
            if r.as_bool() {
                if message.message == windows::Win32::UI::WindowsAndMessaging::WM_QUIT {
                    break;
                }
                unsafe {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                continue;
            }
            if last_check.elapsed() >= Duration::from_millis(800) {
                last_check = Instant::now();
                let webview = COM_OBJECTS.with(|slot| slot.borrow().as_ref().map(|(_, webview)| webview.clone()));
                if let Some(webview) = webview {
                    let cookies = collect_cookies(&webview);
                    if has_login_cookies(&cookies) {
                        if let Ok(mut guard) = context.cookies.lock() {
                            *guard = cookies;
                        }
                        context.done.store(true, Ordering::SeqCst);
                        unsafe {
                            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                                Some(hwnd),
                                WM_CLOSE,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(30));
        }

        Ok(())
    })();
    unsafe {
        CoUninitialize();
    }
    result
}

/// 把 Cookie 键值对拼成 "name=value; name=value" 字符串。
pub fn cookie_header(cookies: &HashMap<String, String>) -> String {
    cookies
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ")
}
