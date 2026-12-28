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
use std::time::Duration;

use gpui_kit::assets::IconName;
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
use self::theme::{gradient, palette, ui_font, Palette};
use self::widgets::icon_tile;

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

        let plugin_installed =
            crate::plugins::update::installed_island_version(&config.resolved_data_dir());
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
                ..Default::default()
            },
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
                }
                tray::TrayEvent::Settings => {
                    show_hwnd(hwnd);
                    self.page = Page::Settings;
                    cx.notify();
                }
                tray::TrayEvent::Launch => {
                    show_hwnd(hwnd);
                    self.do_launch(cx);
                    cx.notify();
                }
                tray::TrayEvent::Quit => {
                    self.quitting = true;
                    cx.quit();
                    return;
                }
            }
        }
    }

    fn data_dir(&self) -> PathBuf {
        self.config.resolved_data_dir()
    }

    fn palette(&self) -> Palette {
        palette(self.config.theme != "light")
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
        let home_background = if is_home {
            self.home_background_path()
        } else {
            None
        };

        let content = match self.page {
            Page::Home => self.render_home(&view, p),
            Page::Launch => self.render_launch(&view, p, cx),
            Page::Gacha => self.render_gacha(&view, p, cx),
            Page::DailyNote => self.render_daily_note(&view, p),
            Page::Settings => self.render_settings(&view, p, cx),
        };

        let titlebar = TitleBar::new()
            .when(is_home, |el| {
                el.bg(rgba(0x00000000))
                    .border_color(rgba(0x00000000))
                    .text_color(rgb(0xFFFFFF))
            })
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon_tile(
                        IconName::Sparkles,
                        if is_home {
                            rgba(0xFFFFFF2E)
                        } else {
                            p.accent_soft
                        },
                        if is_home { rgb(0xFFFFFF) } else { p.accent_bright },
                        22.,
                    ))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if is_home { rgb(0xFFFFFF) } else { p.text })
                            .child("茜特拉莉工具箱"),
                    ),
            );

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

        if let Some(path) = home_background {
            root = root.child(
                img(path)
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            );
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
                        .bg(gradient(150., p.glow, rgba(0x8B5CF600)))
                        .child(div()),
                )
                .child(
                    div()
                        .absolute()
                        .bottom(px(-320.))
                        .left(px(-220.))
                        .size(px(560.))
                        .rounded(px(999.))
                        .bg(gradient(30., rgba(0x8B5CF600), p.glow))
                        .child(div()),
                );
        }

        let content_column = v_flex()
            .flex_1()
            .h_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .child(content)
            .when(!is_home, |el| el.child(self.render_status_bar(p)));

        let mut root = root
            .child(titlebar)
            .child(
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
