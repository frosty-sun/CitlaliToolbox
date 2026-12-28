use std::collections::HashMap;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::config::AppConfig;
use crate::hoyolab;
use crate::plugins;
use crate::win::game::{self, GameInfo};

use super::theme::{gradient, Palette};
use super::widgets::*;
use super::AppView;

mod advanced;
mod install;
mod island;
mod options;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum LaunchTab {
    Options,
    Advanced,
    Island,
}

#[derive(Clone)]
pub(super) enum PluginUpdateState {
    Idle,
    Checking,
    UpToDate { latest: String },
    Available(crate::plugins::update::ReleaseInfo),
    Downloading { version: String },
    Installed { version: String },
    Failed(String),
}

impl Default for PluginUpdateState {
    fn default() -> Self {
        Self::Idle
    }
}

pub(super) struct LaunchState {
    pub(super) tab: LaunchTab,
    pub(super) game_info: Option<GameInfo>,
    pub(super) game_error: Option<String>,
    pub(super) game_status: game::GameStatus,
    pub(super) launching: bool,
    pub(super) bgi_path_input: Entity<InputState>,
    pub(super) bgi_path_sync: Option<String>,
    /// 插件文本配置项输入框，键为 `plugins::input_key(plugin_id, item_key)`
    pub(super) plugin_inputs: HashMap<String, Entity<InputState>>,
    pub(super) hotkey_focus: FocusHandle,
    /// 正在录制的快捷键：(插件 ID, 配置项 key)
    pub(super) recording_plugin_key: Option<(String, String)>,
    subscriptions: Vec<Subscription>,
}

impl LaunchState {
    pub(super) fn new(config: &AppConfig, window: &mut Window, cx: &mut Context<AppView>) -> Self {
        let bgi_path_input: Entity<InputState> = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("BetterGI 程序路径（留空则通过 bettergi:// 启动）")
                .default_value(config.launch.bettergi_path.clone())
        });

        // 按插件清单为所有文本类型配置项创建输入框
        let mut plugin_inputs: HashMap<String, Entity<InputState>> = HashMap::new();
        for manifest in plugins::registry().manifests() {
            for item in &manifest.items {
                if item.kind != plugins::ItemKind::Text {
                    continue;
                }
                let current = plugins::str_of(&config.plugins, &manifest.id, &item.key);
                let placeholder = if item.placeholder.is_empty() {
                    item.label.clone()
                } else {
                    item.placeholder.clone()
                };
                let entity: Entity<InputState> = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .default_value(current)
                });
                plugin_inputs.insert(plugins::input_key(&manifest.id, &item.key), entity);
            }
        }

        let hotkey_focus = cx.focus_handle();

        Self {
            tab: LaunchTab::Options,
            game_info: None,
            game_error: None,
            game_status: game::GameStatus::default(),
            launching: false,
            bgi_path_input,
            bgi_path_sync: None,
            plugin_inputs,
            hotkey_focus,
            recording_plugin_key: None,
            subscriptions: Vec::new(),
        }
    }

    /// 用后台状态更新游戏运行信息，返回界面是否需要刷新。
    pub(super) fn sync_game_status(&mut self) -> bool {
        let current = game::status();
        if self.game_status.running != current.running
            || self.game_status.pid != current.pid
            || self.game_status.island_state != current.island_state
            || self.game_status.message != current.message
        {
            self.game_status = current;
            true
        } else {
            false
        }
    }
}

impl AppView {
    pub(super) fn bind_launch_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let bgi_subscription = cx.subscribe_in(
            &self.launch.bgi_path_input,
            window,
            |this: &mut Self, input, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => {
                    let text = input.read(cx).value().to_string();
                    if this.config.launch.bettergi_path != text {
                        this.config.launch.bettergi_path = text;
                    }
                }
                InputEvent::Blur | InputEvent::PressEnter { .. } => {
                    let text = input.read(cx).value().to_string();
                    this.config.launch.bettergi_path = text;
                    this.save_config();
                }
                _ => {}
            },
        );
        self.launch.subscriptions.push(bgi_subscription);

        self.bind_plugin_text_inputs(window, cx);

        let hotkey_blur = cx.on_blur(
            &self.launch.hotkey_focus,
            window,
            |this: &mut Self, _window, cx| {
                if let Some((plugin_id, key)) = this.launch.recording_plugin_key.take() {
                    let label = plugins::item_label_text(&plugin_id, &key);
                    this.notice = format!("已取消{label}设置");
                    cx.notify();
                }
            },
        );
        self.launch.subscriptions.push(hotkey_blur);
    }
}

impl AppView {
    /// 为当前插件清单中的文本配置项创建输入框并绑定保存逻辑。
    fn bind_plugin_text_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut text_fields: Vec<(String, String)> = Vec::new();
        for manifest in plugins::registry().manifests() {
            for item in &manifest.items {
                if item.kind == plugins::ItemKind::Text {
                    text_fields.push((manifest.id.clone(), item.key.clone()));
                }
            }
        }
        for (plugin_id, key) in text_fields {
            let Some(input) = self
                .launch
                .plugin_inputs
                .get(&plugins::input_key(&plugin_id, &key))
                .cloned()
            else {
                continue;
            };
            let id_change = plugin_id.clone();
            let key_change = key.clone();
            let id_blur = plugin_id;
            let key_blur = key;
            let subscription = cx.subscribe_in(
                &input,
                window,
                move |this: &mut Self, input, event: &InputEvent, _window, cx| match event {
                    InputEvent::Change => {
                        let text = input.read(cx).value().to_string();
                        this.config
                            .set_plugin_value(&id_change, &key_change, serde_json::Value::String(text));
                    }
                    InputEvent::Blur | InputEvent::PressEnter { .. } => {
                        let text = input.read(cx).value().to_string();
                        this.config
                            .set_plugin_value(&id_blur, &key_blur, serde_json::Value::String(text));
                        this.save_config();
                        cx.notify();
                    }
                    _ => {}
                },
            );
            self.launch.subscriptions.push(subscription);
        }
    }

    /// 导入或移除外部插件后，重新加载清单并重建文本输入框。
    pub(super) fn refresh_plugin_registry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let data_dir = self.data_dir();
        plugins::reload_registry(&data_dir);
        let mut plugin_inputs = HashMap::new();
        for manifest in plugins::registry().manifests() {
            for item in &manifest.items {
                if item.kind != plugins::ItemKind::Text {
                    continue;
                }
                let current = plugins::str_of(&self.config.plugins, &manifest.id, &item.key);
                let placeholder = if item.placeholder.is_empty() {
                    item.label.clone()
                } else {
                    item.placeholder.clone()
                };
                let entity: Entity<InputState> = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .default_value(current)
                });
                plugin_inputs.insert(plugins::input_key(&manifest.id, &item.key), entity);
            }
        }
        self.launch.plugin_inputs = plugin_inputs;
        self.bind_plugin_text_inputs(window, cx);
        cx.notify();
    }

    pub(super) fn init_game_info(&mut self) {
        if self.config.game_path.trim().is_empty() {
            if let Some(path) = game::auto_locate_game() {
                self.config.game_path = path.to_string_lossy().into_owned();
                let _ = self.config.save();
            }
        }
        self.refresh_game_info();
    }

    pub(super) fn refresh_game_info(&mut self) {
        if self.config.game_path.trim().is_empty() {
            self.launch.game_info = None;
            self.launch.game_error = None;
            return;
        }
        match GameInfo::read(std::path::Path::new(self.config.game_path.trim())) {
            Ok(info) => {
                self.launch.game_info = Some(info);
                self.launch.game_error = None;
            }
            Err(error) => {
                self.launch.game_info = None;
                self.launch.game_error = Some(error.to_string());
            }
        }
    }

    fn pick_game_path(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_spawn(async {
                    rfd::FileDialog::new()
                        .add_filter("游戏可执行文件", &["exe"])
                        .pick_file()
                })
                .await;
            if let Some(path) = picked {
                let _ = this.update(cx, |this, cx| {
                    this.config.game_path = path.to_string_lossy().into_owned();
                    this.save_config();
                    this.refresh_game_info();
                    this.home.game_update = None;
                    this.notice = match &this.launch.game_error {
                        Some(error) => format!("无效的游戏路径: {error}"),
                        None => format!("已设置游戏路径: {}", path.display()),
                    };
                    this.check_game_update(false, cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn auto_locate(&mut self, cx: &mut Context<Self>) {
        match game::auto_locate_game() {
            Some(path) => {
                self.config.game_path = path.to_string_lossy().into_owned();
                self.save_config();
                self.refresh_game_info();
                self.home.game_update = None;
                self.notice = format!("已自动找到游戏: {}", path.display());
                self.check_game_update(false, cx);
            }
            None => {
                self.notice =
                    "未能从游戏日志自动定位游戏，请手动选择 YuanShen.exe 或 GenshinImpact.exe"
                        .to_owned();
            }
        }
    }

    pub(super) fn do_launch(&mut self, cx: &mut Context<Self>) {
        if self.launch.launching {
            return;
        }
        if !self.elevated {
            self.notice = "请先在「设置」中以管理员权限重启程序".to_owned();
            return;
        }
        if self.launch.game_status.running {
            self.notice = "游戏已经在运行中".to_owned();
            return;
        }
        let Some(info) = self.launch.game_info.clone() else {
            self.notice = match &self.launch.game_error {
                Some(error) => format!("游戏路径无效: {error}"),
                None => "请先设置游戏路径".to_owned(),
            };
            return;
        };

        let settings = self.config.launch.clone();
        let scheme = game::scheme_by_id(settings.scheme.trim());
        let game_dir = info.game_dir.clone();

        let target_oversea = scheme.map(|s| s.is_oversea).unwrap_or(info.is_oversea);
        let target_bilibili = scheme
            .map(|s| s.channel == 14)
            .unwrap_or(info.channel == 14);
        let account = if settings.use_hoyolab_account && !target_bilibili {
            let Some(user) = self.config.selected_user().cloned() else {
                self.notice = "请先登录米游社账号，或关闭「使用米游社账号登录游戏」".to_owned();
                return;
            };
            let Some(role) = self.config.selected_role().cloned() else {
                self.notice = "所选米游社账号下没有可用的原神角色".to_owned();
                return;
            };
            if role.is_oversea() != target_oversea {
                self.notice = "所选米游社角色与当前区服不匹配，请切换角色或区服".to_owned();
                return;
            }
            Some((user, role))
        } else {
            None
        };

        let data_dir = self.data_dir();
        let advanced_enabled = self.config.advanced_start_enabled;
        let advanced_program = self.config.advanced_start_program.clone();
        let delayed = if self.config.delayed_on_game_launch {
            self.config.delayed_programs.clone()
        } else {
            Vec::new()
        };
        let enabled_names = plugins::enabled_short_names(&self.config.plugins);
        self.save_config();
        let config_for_launch = self.config.clone();

        let with_account = account.is_some();
        self.launch.launching = true;
        self.notice = if with_account {
            "正在启动游戏并登录米游社账号…".to_owned()
        } else if !enabled_names.is_empty() {
            format!("正在启动游戏并启用{}…", enabled_names.join(" + "))
        } else {
            "正在启动游戏…".to_owned()
        };

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let ticket = match account {
                        Some((user, role)) => Some(hoyolab::create_auth_ticket(&user, &role)?),
                        None => None,
                    };
                    game::launch_game(
                        &data_dir,
                        &config_for_launch,
                        &info.exe_path,
                        advanced_enabled,
                        &advanced_program,
                        &delayed,
                        ticket.as_deref(),
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.launch.launching = false;
                if let Some(scheme) = scheme {
                    let candidate = game::target_exe_path(&game_dir, scheme);
                    if candidate.is_file() {
                        let candidate = candidate.to_string_lossy().into_owned();
                        if this.config.game_path != candidate {
                            this.config.game_path = candidate;
                            this.save_config();
                        }
                    }
                }
                this.refresh_game_info();
                this.launch.game_status = game::status();
                match result {
                    Ok(_pid) => {
                        this.notice = "游戏已启动".to_owned();
                    }
                    Err(error) => {
                        this.notice = format!("启动失败: {error}");
                    }
                }
                this.home.game_update = None;
                this.check_game_update(false, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn kill_game(&mut self) {
        game::kill_game();
        self.launch.game_status = game::status();
        self.notice = "已请求结束游戏进程".to_owned();
    }

    pub(super) fn render_launch(
        &self,
        view: &Entity<AppView>,
        p: Palette,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let tab = |label: &'static str,
                   target: LaunchTab,
                   active: bool,
                   id: &'static str,
                   icon_name: IconName|
         -> AnyElement {
            let view = view.clone();
            h_flex()
                .id(id)
                .flex_1()
                .justify_center()
                .items_center()
                .gap(px(8.))
                .px(px(14.))
                .py(px(9.))
                .rounded(px(11.))
                .cursor_pointer()
                .when(active, |el| {
                    el.bg(gradient(135., p.accent, p.accent_bright))
                        .text_color(p.on_accent)
                        .shadow(vec![
                            BoxShadow::new(px(0.), px(5.), p.shadow.into()).blur_radius(px(14.))
                        ])
                })
                .when(!active, |el| el.text_color(p.muted))
                .hover(move |style| {
                    if active {
                        style
                    } else {
                        style.text_color(p.text).bg(p.card_hover)
                    }
                })
                .child(icon(
                    icon_name,
                    16.,
                    if active { p.on_accent } else { p.muted },
                ))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                )
                .on_click(move |_, _, cx| {
                    view.update(cx, |this, cx| {
                        this.launch.tab = target;
                        cx.notify();
                    });
                })
                .into_any_element()
        };

        let tab_bar = h_flex()
            .w_full()
            .gap(px(4.))
            .p(px(5.))
            .rounded(px(16.))
            .bg(p.card)
            .border_1()
            .border_color(p.border)
            .shadow(vec![
                BoxShadow::new(px(0.), px(4.), p.shadow.into()).blur_radius(px(14.))
            ])
            .child(tab(
                "启动选项",
                LaunchTab::Options,
                self.launch.tab == LaunchTab::Options,
                "launch-tab-options",
                IconName::SlidersHorizontal,
            ))
            .child(tab(
                "高级启动",
                LaunchTab::Advanced,
                self.launch.tab == LaunchTab::Advanced,
                "launch-tab-advanced",
                IconName::Rocket,
            ))
            .child(tab(
                "插件与增强",
                LaunchTab::Island,
                self.launch.tab == LaunchTab::Island,
                "launch-tab-island",
                IconName::Zap,
            ));

        let content = match self.launch.tab {
            LaunchTab::Options => self.render_launch_options(view, p),
            LaunchTab::Advanced => self.render_launch_advanced(view, p),
            LaunchTab::Island => self.render_launch_island(view, p),
        };

        v_flex()
            .id("launch-scroll")
            .w_full()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .px(px(24.))
            .pt(px(16.))
            .pb(px(16.))
            .gap(px(12.))
            .child(page_header(
                "启动中心",
                "启动游戏",
                "配置启动参数、高级启动与插件增强",
                p,
                Some(
                    h_flex()
                        .gap(px(8.))
                        .child(
                            Button::new("pick-game")
                                .label("选择游戏")
                                .icon(IconName::FolderOpen)
                                .outline()
                                .on_click({
                                    let view = view.clone();
                                    move |_, _, cx| {
                                        view.update(cx, |this, cx| this.pick_game_path(cx));
                                    }
                                }),
                        )
                        .child(
                            Button::new("auto-game")
                                .label("自动查找")
                                .icon(IconName::Search)
                                .on_click({
                                    let view = view.clone();
                                    move |_, _, cx| {
                                        view.update(cx, |this, cx| {
                                            this.auto_locate(cx);
                                            cx.notify();
                                        });
                                    }
                                }),
                        )
                        .child(
                            Button::new("check-game-update")
                                .label("检查游戏更新")
                                .icon(IconName::RefreshCw)
                                .outline()
                                .on_click({
                                    let view = view.clone();
                                    move |_, _, cx| {
                                        view.update(cx, |this, cx| {
                                            this.check_game_update(true, cx);
                                        });
                                    }
                                }),
                        )
                        .into_any_element(),
                ),
            ))
            .child(self.render_game_card(view, p))
            .child(tab_bar)
            .child(content)
            .into_any_element()
    }

    pub(super) fn render_game_card(&self, view: &Entity<AppView>, p: Palette) -> AnyElement {
        let game_path_text = if self.config.game_path.trim().is_empty() {
            "尚未设置游戏路径".to_owned()
        } else {
            self.config.game_path.clone()
        };
        let (scheme, version) = match &self.launch.game_info {
            Some(info) => (info.scheme_label(), info.version_label()),
            None => ("—".to_owned(), "—".to_owned()),
        };

        let status = &self.launch.game_status;
        let running = status.running;
        let status_color = if running {
            p.green
        } else if self.launch.launching {
            p.orange
        } else {
            p.faint
        };
        let enabled_names = plugins::enabled_short_names(&self.config.plugins);
        let plugin_enabled = !enabled_names.is_empty();
        let joined = enabled_names.join(" + ");
        let island_enabled = self.config.plugin_enabled("island");
        let island_text = if !plugin_enabled {
            "增强功能未启用".to_owned()
        } else if !island_enabled && !status.running {
            format!("{joined}已开启")
        } else if !status.running {
            "等待启动".to_owned()
        } else {
            match status.island_state {
                2 => format!("{joined}已生效"),
                1 => "增强功能启动失败".to_owned(),
                3 => "增强功能已停止".to_owned(),
                _ => "增强功能正在初始化".to_owned(),
            }
        };
        let running_text = if status.running {
            "游戏运行中".to_owned()
        } else if self.launch.launching {
            "正在启动…".to_owned()
        } else {
            "游戏未运行".to_owned()
        };
        let has_game = !self.config.game_path.trim().is_empty() && self.launch.game_error.is_none();

        card(p)
            .p(px(16.))
            .gap(px(10.))
            .bg(gradient(135., p.card, p.card_alt))
            .border_color(p.border_strong)
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(14.))
                            .min_w(px(0.))
                            .flex_1()
                            .child(
                                h_flex()
                                    .size(px(54.))
                                    .flex_shrink_0()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(16.))
                                    .bg(gradient(135., p.accent_soft, p.chip_bg))
                                    .border_1()
                                    .border_color(p.border_strong)
                                    .child(icon(IconName::Gamepad2, 26., p.accent_bright)),
                            )
                            .child(
                                v_flex()
                                    .gap(px(5.))
                                    .min_w(px(0.))
                                    .flex_1()
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .flex_wrap()
                                            .child(
                                                div()
                                                    .text_size(px(15.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(p.text)
                                                    .child("当前游戏"),
                                            )
                                            .when(has_game, |el| {
                                                el.child(chip(
                                                    format!("渠道 {scheme}"),
                                                    p.accent_soft,
                                                    p.accent_bright,
                                                ))
                                                .child(chip(
                                                    format!("版本 {version}"),
                                                    p.chip_bg,
                                                    p.muted,
                                                ))
                                                .when_some(
                                                    self.home
                                                        .game_update
                                                        .as_ref()
                                                        .filter(|check| check.update_available)
                                                        .and_then(|check| check.release_version.clone()),
                                                    |el, release| {
                                                        el.child(chip(
                                                            format!("可更新 {release}"),
                                                            p.orange_soft,
                                                            p.orange,
                                                        ))
                                                    },
                                                )
                                                .when_some(
                                                    self.home
                                                        .game_update
                                                        .as_ref()
                                                        .and_then(|check| check.preview_target.clone()),
                                                    |el, preview| {
                                                        el.child(chip(
                                                            format!("预下载 {preview}"),
                                                            p.accent_soft,
                                                            p.accent_bright,
                                                        ))
                                                    },
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(if has_game { p.text } else { p.muted })
                                            .child(game_path_text),
                                    )
                                    .when_some(self.launch.game_error.clone(), |el, error| {
                                        el.child(
                                            h_flex()
                                                .items_center()
                                                .gap(px(5.))
                                                .child(icon(IconName::CircleAlert, 13., p.danger))
                                                .child(
                                                    div()
                                                        .text_size(px(12.))
                                                        .text_color(p.danger)
                                                        .child(format!("路径无效: {error}")),
                                                ),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        v_flex()
                            .items_end()
                            .flex_shrink_0()
                            .gap(px(6.))
                            .child(soft_pill(
                                running_text,
                                status_color,
                                if running { p.card } else { p.card_alt },
                                if running {
                                    p.green
                                } else if self.launch.launching {
                                    p.orange
                                } else {
                                    p.muted
                                },
                            ))
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(div().size(px(5.)).rounded(px(999.)).bg(
                                        if plugin_enabled {
                                            p.accent_bright
                                        } else {
                                            p.faint
                                        },
                                    ))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(p.muted)
                                            .child(island_text),
                                    ),
                            ),
                    ),
            )
            .when(!status.message.is_empty(), |el| {
                el.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(7.))
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(10.))
                        .bg(p.accent_soft)
                        .child(icon(IconName::Info, 13., p.accent_bright))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(p.accent_bright)
                                .child(status.message.clone()),
                        ),
                )
            })
            .child(div().h(px(1.)).w_full().bg(p.border))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .flex_wrap()
                    .child(
                        h_flex()
                            .gap(px(10.))
                            .child(
                                Button::new("launch-game")
                                    .label(if plugin_enabled {
                                        format!("启动游戏（{joined}）")
                                    } else {
                                        "启动游戏".to_owned()
                                    })
                                    .icon(IconName::Play)
                                    .primary()
                                    .large()
                                    .disabled(self.launch.launching || status.running)
                                    .on_click({
                                        let view = view.clone();
                                        move |_, _, cx| {
                                            view.update(cx, |this, cx| this.do_launch(cx));
                                        }
                                    }),
                            )
                            .child(
                                Button::new("kill-game")
                                    .label("结束游戏")
                                    .icon(IconName::Square)
                                    .danger()
                                    .disabled(!status.running)
                                    .on_click({
                                        let view = view.clone();
                                        move |_, _, cx| {
                                            view.update(cx, |this, cx| {
                                                this.kill_game();
                                                cx.notify();
                                            });
                                        }
                                    }),
                            ),
                    )
                    .child(h_flex().items_center().gap(px(8.)).child(chip(
                        if plugin_enabled {
                            joined.clone()
                        } else {
                            "普通模式".to_owned()
                        },
                        if plugin_enabled {
                            p.accent_soft
                        } else {
                            p.chip_bg
                        },
                        if plugin_enabled {
                            p.accent_bright
                        } else {
                            p.muted
                        },
                    ))),
            )
            .into_any_element()
    }
}
