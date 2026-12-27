//! GPUI 界面：壳层与页面分发。各功能模块位于子模块中。

mod account;
mod gacha;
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
use gpui_kit::*;

use crate::config::AppConfig;
use crate::win::game;
use crate::win::system;

use self::account::AccountState;
use self::gacha::GachaState;
use self::launch::LaunchState;
use self::settings::update::UpdateState;
use self::sign::SignState;
use self::theme::{gradient, palette, ui_font, Palette};
use self::widgets::icon_tile;

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Launch,
    Gacha,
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
    sign: SignState,
    update: UpdateState,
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

        let mut this = Self {
            config,
            page: Page::Launch,
            notice: metadata_notice,
            elevated: system::is_elevated(),
            metadata,
            launch,
            account,
            gacha,
            sign: SignState::default(),
            update: UpdateState::default(),
        };

        this.bind_launch_inputs(window, cx);

        if this.notice.is_empty() {
            if !this.elevated {
                this.notice = "尚未获得管理员权限，请前往「设置」以管理员权限重启".to_owned();
            } else if let Err(error) = crate::paths::ensure_data_dir(&this.data_dir()) {
                this.notice = format!("准备数据目录失败: {error}");
            }
        }
        this.init_game_info();
        this.reload_gacha();
        this.launch.game_status = game::status();
        this.auto_sign_in(cx);
        this.check_update(true, cx);

        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.launch.sync_game_status() {
                    cx.notify();
                }
            });
        })
        .detach();

        this
    }

    fn data_dir(&self) -> PathBuf {
        self.config.resolved_data_dir()
    }

    fn palette(&self) -> Palette {
        palette(self.config.theme != "light")
    }

    fn save_config(&mut self) {
        game::set_live_settings(&self.config.launch);
        if let Err(error) = self.config.save() {
            self.notice = format!("保存配置失败: {error}");
        }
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

        let content = match self.page {
            Page::Launch => self.render_launch(&view, p, cx),
            Page::Gacha => self.render_gacha(&view, p, cx),
            Page::Settings => self.render_settings(&view, p, cx),
        };

        v_flex()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(gradient(155., p.bg, p.bg2))
            .text_color(p.text)
            .font(ui_font())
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
            )
            .child(
                TitleBar::new().child(
                    h_flex()
                        .items_center()
                        .gap(px(8.))
                        .child(icon_tile(
                            IconName::Sparkles,
                            p.accent_soft,
                            p.accent_bright,
                            22.,
                        ))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text)
                                .child("茜特拉莉工具箱"),
                        ),
                ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h(px(0.))
                    .child(self.render_sidebar(&view, p))
                    .child(
                        v_flex()
                            .flex_1()
                            .h_full()
                            .min_w(px(0.))
                            .min_h(px(0.))
                            .child(content)
                            .child(self.render_status_bar(p)),
                    ),
            )
            .into_any_element()
    }
}
