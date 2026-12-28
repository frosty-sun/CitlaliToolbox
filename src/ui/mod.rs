//! GPUI 界面：壳层与页面分发。各功能模块位于子模块中。

mod account;
mod daily_note;
mod gacha;
mod home;
mod launch;
mod settings;
mod shell;
mod sign;
mod theme;
mod widgets;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::{h_flex, v_flex, Theme, ThemeMode, TitleBar};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::config::AppConfig;
use crate::win::game;
use crate::win::game_update;
use crate::win::system;

use self::account::AccountState;
use self::daily_note::DailyNoteState;
use self::gacha::GachaState;
use self::home::HomeState;
use self::launch::{LaunchState, PluginUpdateState};
use self::settings::update::UpdateState;
use self::sign::SignState;
use self::theme::{gradient, palette, sync_component_theme, ui_font, with_alpha, Palette};

mod tray;

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Home,
    Launch,
    Gacha,
    DailyNote,
    Settings,
}

pub struct AppView {
    config: AppConfig,
    page: Page,
    notice: String,
    elevated: bool,
    metadata: crate::gacha::metadata::Metadata,
    launch: LaunchState,
    account: AccountState,
    gacha: GachaState,
    daily_note: DailyNoteState,
    home: HomeState,
    /// 非主页页面自定义背景图（已解码），主页仍使用官方轮播背景
    custom_background: Option<Arc<RenderImage>>,
    sign: SignState,
    update: UpdateState,
    update_prompt: bool,
    /// 插件版本更新检查状态
    plugin_update: PluginUpdateState,
    /// 当前生效的内置插件版本（含已下载更新的版本）
    plugin_installed: String,
    /// 系统托盘与窗口控制
    tray: Option<tray::TrayHandle>,
    window_hwnd: isize,
    quitting: bool,
}

impl AppView {
    pub fn new(config: AppConfig, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let dark = config.theme != "light";
        Theme::change(
            if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            None,
            cx,
        );
        sync_component_theme(cx, dark, &config.theme_color);

        let launch = LaunchState::new(&config, window, cx);
        let account = AccountState::new(window, cx);
        let gacha = GachaState::new(window, cx);

        let mut metadata_notice = String::new();
        let metadata = match crate::gacha::metadata::Metadata::load_bundled() {
            Ok(metadata) => metadata,
            Err(error) => {
                metadata_notice = format!("加载内置元数据失败: {error}");
                crate::gacha::metadata::Metadata::default()
            }
        };
        let cached_home = crate::home::load_cached(&config.resolved_data_dir());
        let cached_covers: Vec<Option<std::sync::Arc<RenderImage>>> = cached_home
            .as_ref()
            .map(|data| {
                data.backgrounds
                    .iter()
                    .map(|background| {
                        if background.cover_image.is_empty() {
                            None
                        } else {
                            crate::home::load_background_image(std::path::Path::new(
                                &background.cover_image,
                            ))
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        let plugin_installed =
            crate::plugins::update::installed_island_version(&config.resolved_data_dir());
        let custom_background = crate::background::load(&config.custom_background_image);
        let mut this = Self {
            config,
            page: Page::Home,
            notice: metadata_notice,
            elevated: system::is_elevated(),
            metadata,
            launch,
            account,
            gacha,
            daily_note: DailyNoteState::default(),
            home: HomeState {
                data: cached_home,
                covers: cached_covers,
                window_active: window.is_window_active(),
                ..Default::default()
            },
            custom_background,
            sign: SignState::default(),
            update: UpdateState::default(),
            update_prompt: false,
            plugin_update: PluginUpdateState::default(),
            plugin_installed,
            tray: None,
            window_hwnd: hwnd_of(window).unwrap_or(0),
            quitting: false,
        };

        this.bind_launch_inputs(window, cx);
        this.setup_tray_and_close(window, cx);
        cx.observe_window_activation(window, |this, window, cx| {
            this.home.window_active = window.is_window_active();
            if this.home.window_active {
                if this.home.slide_playing {
                    this.home.slide_changed_at = Some(Instant::now());
                }
            } else {
                this.home.slide_changed_at = None;
            }
            this.home.apply_video_playing();
            cx.notify();
        })
        .detach();

        if this.notice.is_empty() {
            if !this.elevated {
                this.notice = "尚未获得管理员权限，请前往「设置」以管理员权限重启".to_owned();
            } else if let Err(error) = crate::paths::ensure_data_dir(&this.data_dir()) {
                this.notice = format!("准备数据目录失败: {error}");
            }
        }
        this.init_game_info();
        if let Some(info) = this.launch.game_info.clone() {
            this.home.game_update =
                game_update::load_cached_check(&this.data_dir(), &info);
        }
        this.reload_gacha();
        this.launch.game_status = game::status();
        this.start_home_video(cx);
        this.load_home_content(cx);
        this.auto_sign_in(cx);
        this.check_update(true, cx);
        this.check_plugin_update(true, cx);
        this.check_game_update(false, cx);

        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.handle_tray_events(cx);
                this.tick_home_carousel(cx);
                let mut changed = this.launch.sync_game_status();
                if this.sync_game_update_progress() {
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
                if this.page == Page::DailyNote && this.daily_note_auto_refresh_due() {
                    this.load_daily_note(cx);
                }
            });
        })
        .detach();

        this
    }

    fn setup_tray_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            let minimize = weak
                .read_with(cx, |this, _| this.config.minimize_to_tray && !this.quitting)
                .unwrap_or(false);
            if minimize {
                hide_window(window);
                let _ = weak.update(cx, |this, _cx| {
                    this.home.window_visible = false;
                    this.home.slide_changed_at = None;
                    this.home.apply_video_playing();
                });
                false
            } else {
                true
            }
        });
        self.tray = tray::spawn(crate::assets::APP_ICON_ICO, crate::paths::APP_NAME);
        if let Some(tray) = &self.tray {
            let _ = tray;
        }
    }

    fn handle_tray_events(&mut self, cx: &mut Context<Self>) {
        let Some(tray) = &self.tray else { return };
        let mut events = Vec::new();
        while let Some(event) = tray.try_recv() {
            events.push(event);
        }
        if events.is_empty() {
            return;
        }
        let hwnd = self.window_hwnd;
        for event in events {
            match event {
                tray::TrayEvent::Show => {
                    show_hwnd(hwnd);
                    self.show_home_window(cx);
                }
                tray::TrayEvent::Settings => {
                    show_hwnd(hwnd);
                    self.show_home_window(cx);
                    self.page = Page::Settings;
                    cx.notify();
                }
                tray::TrayEvent::Launch => {
                    show_hwnd(hwnd);
                    self.show_home_window(cx);
                    self.do_launch(cx);
                    cx.notify();
                }
                tray::TrayEvent::Quit => {
                    self.quitting = true;
                    // 同步移除托盘图标并结束托盘线程，不依赖托盘线程后续处理消息。
                    self.tray = None;
                    // 直接在主线程投递 WM_QUIT，不依赖 GPUI 前景任务调度。
                    unsafe {
                        windows_sys::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
                    }
                    // 兜底：若 GPUI 退出/析构流程被阻塞，超时后强制结束进程并关闭窗口。
                    let _ = std::thread::Builder::new()
                        .name("citlali-quit-watchdog".to_owned())
                        .spawn(|| {
                            std::thread::sleep(Duration::from_secs(2));
                            std::process::exit(0);
                        });
                    return;
                }
            }
        }
    }

    fn data_dir(&self) -> PathBuf {
        self.config.resolved_data_dir()
    }

    fn palette(&self) -> Palette {
        palette(self.config.theme != "light", &self.config.theme_color)
    }

    /// 非主页页面的自定义背景图：铺满窗口并叠加随主题色与深浅模式变化的半透明遮罩。
    fn render_custom_page_background(&self, image: Arc<RenderImage>, p: Palette) -> AnyElement {
        let overlay = self.config.custom_background_overlay.min(crate::background::MAX_OVERLAY)
            as f32
            / 100.0;
        let veil = p.bg;
        div()
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .size_full()
            .overflow_hidden()
            .child(
                img(ImageSource::Render(image))
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            )
            .child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .size_full()
                    .bg(with_alpha(veil, overlay)),
            )
            .into_any_element()
    }

    fn save_config(&mut self) {
        game::set_live_settings(&self.config);
        if let Err(error) = self.config.save() {
            self.notice = format!("保存配置失败: {error}");
        }
    }
}

fn hwnd_of(window: &Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}

fn hide_window(window: &Window) {
    if let Some(hwnd) = hwnd_of(window) {
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                hwnd as _,
                windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE,
            );
        }
    }
}

fn show_hwnd(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
        };
        ShowWindow(hwnd as _, SW_SHOW);
        ShowWindow(hwnd as _, SW_RESTORE);
        SetForegroundWindow(hwnd as _);
    }
}

impl Render for AppView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(path) = self.launch.bgi_path_sync.take() {
            self.launch.bgi_path_input.update(cx, |input, cx| {
                input.set_value(path, _window, cx);
            });
        }
        let p = self.palette();
        let view = cx.entity();
        let is_home = self.page == Page::Home;

        let content = match self.page {
            Page::Home => self.render_home(&view, p),
            Page::Launch => self.render_launch(&view, p, cx),
            Page::Gacha => self.render_gacha(&view, p, cx),
            Page::DailyNote => self.render_daily_note(&view, p),
            Page::Settings => self.render_settings(&view, p, cx),
        };

        let custom_page_background = !is_home && self.custom_background.is_some();
        let titlebar = TitleBar::new()
            .when(is_home, |el| {
                el.bg(rgba(0x00000000))
                    .border_color(rgba(0x00000000))
                    .text_color(rgb(0xFFFFFF))
            })
            .when(custom_page_background, |el| {
                el.bg(rgba(0x00000000))
                    .border_color(rgba(0x00000000))
            });

        let mut root = v_flex()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(if is_home {
                gradient(135., rgb(0x0A1324), rgb(0x182A4A))
            } else {
                gradient(155., p.bg, p.bg2)
            })
            .text_color(if is_home { rgb(0xFFFFFF) } else { p.text })
            .font(ui_font());

        let custom_background = if is_home {
            None
        } else {
            self.custom_background.clone()
        };
        if is_home {
            root = root.child(self.render_home_background());
        } else if let Some(image) = custom_background {
            root = root.child(self.render_custom_page_background(image, p));
        }

        if !is_home {
            root = root
                .child(
                    div()
                        .absolute()
                        .top(px(-280.))
                        .right(px(-180.))
                        .size(px(640.))
                        .rounded(px(999.))
                        .bg(gradient(150., p.glow, with_alpha(p.glow, 0.0)))
                        .child(div()),
                )
                .child(
                    div()
                        .absolute()
                        .bottom(px(-320.))
                        .left(px(-220.))
                        .size(px(560.))
                        .rounded(px(999.))
                        .bg(gradient(30., with_alpha(p.glow, 0.0), p.glow))
                        .child(div()),
                );
        }

        let content_column = v_flex()
            .flex_1()
            .h_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .child(titlebar)
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .min_h(px(0.))
                    .child(content),
            )
            .when(!is_home, |el| el.child(self.render_status_bar(p)));

        let mut root = root.child(
            h_flex()
                .flex_1()
                .min_h(px(0.))
                .child(self.render_sidebar(&view, p))
                .child(content_column),
        );
        if self.update_prompt {
            root = root.child(self.render_update_dialog(&view, p));
        }
        root.into_any_element()
    }
}
