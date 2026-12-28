use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::gacha::metadata::Metadata;
use crate::home::HomeData;
use crate::win::game;
use crate::win::game_install;
use crate::win::game_update::{self, GameUpdateCheck, ProgressSnapshot};
use crate::win::system;

use super::theme::{gradient, Palette};
use super::widgets::*;
use super::{AppView, Page};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HomeNewsTab {
    Activity,
    Announce,
    Info,
}

impl Default for HomeNewsTab {
    fn default() -> Self {
        Self::Activity
    }
}

impl HomeNewsTab {
    fn kind(self) -> &'static str {
        match self {
            Self::Activity => "activity",
            Self::Announce => "announce",
            Self::Info => "info",
        }
    }
}

#[derive(Default)]
pub(super) struct HomeState {
    pub(super) data: Option<HomeData>,
    pub(super) loading: bool,
    pub(super) error: String,
    pub(super) banner_index: usize,
    pub(super) news_tab: HomeNewsTab,
    /// 最近一次游戏更新检查结果
    pub(super) game_update: Option<GameUpdateCheck>,
    pub(super) game_update_checking: bool,
    /// 是否正在执行预下载 / 更新 / 合并任务（界面侧立即置位，避免重复点击）
    pub(super) game_update_action: bool,
    pub(super) game_update_progress: ProgressSnapshot,
    /// 安装游戏状态与进度
    pub(super) install_action: bool,
    pub(super) install_progress: ProgressSnapshot,
}

struct HeroInfo {
    version: String,
    title: String,
    subtitle: String,
}

fn hero_info(metadata: &Metadata) -> HeroInfo {
    let Some(latest) = metadata.gacha_events.iter().max_by_key(|event| event.from) else {
        return HeroInfo {
            version: "—".to_owned(),
            title: "原神".to_owned(),
            subtitle: "欢迎使用茜特拉莉工具箱".to_owned(),
        };
    };
    let version = latest.version.clone();
    let mut events: Vec<_> = metadata
        .gacha_events
        .iter()
        .filter(|event| {
            event.version == version && matches!(event.gacha_type, 301 | 400)
        })
        .collect();
    events.sort_by_key(|event| (event.gacha_type != 301, event.from));
    let title = events
        .iter()
        .find(|event| event.gacha_type == 301)
        .or_else(|| events.first())
        .map(|event| event.name.clone())
        .unwrap_or_else(|| "原神".to_owned());
    let mut names: Vec<String> = Vec::new();
    for event in &events {
        for item_id in &event.up_orange {
            if let Some(info) = metadata.item(*item_id) {
                if info.is_avatar && !names.iter().any(|name| name == &info.name) {
                    names.push(info.name.clone());
                }
            }
        }
    }
    let subtitle = if names.is_empty() {
        format!("版本 {version} 现已开启")
    } else {
        format!("{} 祈愿限时开启", names.join(" + "))
    };
    HeroInfo {
        version,
        title,
        subtitle,
    }
}

impl AppView {
    pub(super) fn enter_home(&mut self, cx: &mut Context<Self>) {
        self.page = Page::Home;
        if self.home.data.is_none() && !self.home.loading {
            self.load_home_content(cx);
        }
    }

    pub(super) fn load_home_content(&mut self, cx: &mut Context<Self>) {
        if self.home.loading {
            return;
        }
        let data_dir = self.data_dir();
        self.home.loading = true;
        self.home.error.clear();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { crate::home::fetch(&data_dir) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.home.loading = false;
                match result {
                    Ok(data) => {
                        let banner_count = data.banners.len();
                        this.home.data = Some(data);
                        if banner_count == 0 {
                            this.home.banner_index = 0;
                        } else if this.home.banner_index >= banner_count {
                            this.home.banner_index = 0;
                        }
                        this.home.error.clear();
                    }
                    Err(error) => {
                        this.home.error = format!("{error}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 检查官方正式版与预下载版本；`manual` 为真时会通过状态栏反馈检查结果。
    pub(super) fn check_game_update(&mut self, manual: bool, cx: &mut Context<Self>) {
        if self.home.game_update_checking {
            if manual {
                self.notice = "正在检查游戏更新…".to_owned();
                cx.notify();
            }
            return;
        }
        if self.home.game_update_action || game_update::is_busy() {
            if manual {
                self.notice = "游戏更新任务进行中，请稍候".to_owned();
                cx.notify();
            }
            return;
        }
        let Some(info) = self.launch.game_info.clone() else {
            if manual {
                self.notice = "请先设置有效的游戏路径".to_owned();
                cx.notify();
            }
            return;
        };
        let data_dir = self.data_dir();
        if self.home.game_update.is_none() {
            self.home.game_update = game_update::load_cached_check(&data_dir, &info);
        }
        self.home.game_update_checking = true;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { game_update::check(&data_dir, &info) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.home.game_update_checking = false;
                match result {
                    Ok(check) => {
                        let has_offer = check.update_available
                            || check.preview_target.is_some()
                            || (check.cache_ready && check.cached_target.is_some());
                        if manual && !has_offer {
                            this.notice =
                                format!("游戏当前已是最新版本（{}）", check.local_version);
                        }
                        this.home.game_update = Some(check);
                    }
                    Err(error) => {
                        if manual {
                            this.notice = format!("检查游戏更新失败: {error}");
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 将可用的预下载版本下载到游戏目录的区块缓存。
    pub(super) fn start_predownload(&mut self, cx: &mut Context<Self>) {
        let Some(info) = self.launch.game_info.clone() else {
            self.notice = "请先设置有效的游戏路径".to_owned();
            cx.notify();
            return;
        };
        if self.home.game_update_action || game_update::is_busy() {
            self.notice = "已有游戏更新任务正在进行中".to_owned();
            cx.notify();
            return;
        }
        let data_dir = self.data_dir();
        self.home.game_update_action = true;
        self.home.game_update_progress = ProgressSnapshot {
            busy: true,
            stage: "预下载".to_owned(),
            message: "正在准备…".to_owned(),
            ..Default::default()
        };
        self.notice = "正在预下载游戏更新…".to_owned();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { game_update::predownload(&data_dir, &info) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.home.game_update_action = false;
                this.home.game_update_progress = game_update::progress();
                match result {
                    Ok(Some(version)) => {
                        this.notice = format!("预下载 v{version} 已完成，可在主页合并安装");
                    }
                    Ok(None) => {
                        this.notice = "当前没有可用的预下载".to_owned();
                    }
                    Err(error) => {
                        this.notice = format!("预下载失败: {error}");
                    }
                }
                this.check_game_update(false, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 安装正式版更新；`allow_preview` 为真时允许提前合并已缓存的预下载版本。
    pub(super) fn start_install_game_update(
        &mut self,
        allow_preview: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.elevated {
            self.notice = "请先在「设置」中以管理员权限重启程序".to_owned();
            cx.notify();
            return;
        }
        let Some(info) = self.launch.game_info.clone() else {
            self.notice = "请先设置有效的游戏路径".to_owned();
            cx.notify();
            return;
        };
        if self.launch.game_status.running || game_update::game_process_running(&info) {
            self.notice = "检测到游戏正在运行，请先关闭游戏后再更新".to_owned();
            cx.notify();
            return;
        }
        if self.home.game_update_action || game_update::is_busy() {
            self.notice = "已有游戏更新任务正在进行中".to_owned();
            cx.notify();
            return;
        }
        let data_dir = self.data_dir();
        self.home.game_update_action = true;
        self.home.game_update_progress = ProgressSnapshot {
            busy: true,
            stage: if allow_preview {
                "合并预下载".to_owned()
            } else {
                "更新游戏".to_owned()
            },
            message: "正在准备…".to_owned(),
            ..Default::default()
        };
        self.notice = if allow_preview {
            "正在合并预下载…".to_owned()
        } else {
            "正在更新游戏…".to_owned()
        };
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    game_update::install(&data_dir, &info, allow_preview)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.home.game_update_action = false;
                this.home.game_update_progress = game_update::progress();
                this.refresh_game_info();
                this.launch.game_status = game::status();
                match result {
                    Ok(Some(version)) => {
                        this.notice = if allow_preview {
                            format!("预下载已合并，游戏版本已更新为 {version}")
                        } else {
                            format!("游戏已更新到版本 {version}")
                        };
                    }
                    Ok(None) => {
                        this.notice = "当前没有可安装的更新".to_owned();
                    }
                    Err(error) => {
                        this.notice = format!("更新失败: {error}");
                    }
                }
                this.check_game_update(false, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 定时轮询后台更新进度，返回界面是否需要刷新。
    pub(super) fn sync_game_update_progress(&mut self) -> bool {
        let mut changed = false;
        let snapshot = game_update::progress();
        if snapshot != self.home.game_update_progress {
            self.home.game_update_progress = snapshot;
            changed = true;
        }
        let install = game_install::progress();
        if install != self.home.install_progress {
            self.home.install_progress = install;
            changed = true;
        }
        changed
    }

    fn open_external_link(&mut self, url: &str) {
        let url = url.trim();
        if url.is_empty() {
            return;
        }
        if let Err(error) = system::shell_open(url, "", "") {
            self.notice = format!("打开链接失败: {error}");
        }
    }

    fn open_screenshot_folder(&mut self) {
        let game_path = self.config.game_path.trim();
        if !game_path.is_empty() {
            if let Some(dir) = Path::new(game_path).parent() {
                let screenshot_dir = dir.join("ScreenShot");
                if screenshot_dir.is_dir() {
                    if let Err(error) = system::shell_open(
                        &screenshot_dir.to_string_lossy(),
                        "",
                        "",
                    ) {
                        self.notice = format!("打开截图文件夹失败: {error}");
                    }
                    return;
                }
            }
        }
        self.notice = "未找到游戏截图文件夹，请确认游戏路径设置正确".to_owned();
    }

    pub(super) fn home_background_path(&self) -> Option<PathBuf> {
        let data = self.home.data.as_ref()?;
        if data.background_image.is_empty() {
            return None;
        }
        let path = PathBuf::from(&data.background_image);
        path.is_file().then_some(path)
    }

    pub(super) fn render_home(&self, view: &Entity<AppView>, p: Palette) -> AnyElement {
        let hero = hero_info(&self.metadata);
        let mut root = v_flex().relative().size_full().overflow_hidden();
        let has_background = self
            .home
            .data
            .as_ref()
            .map(|data| !data.background_image.is_empty() && Path::new(&data.background_image).is_file())
            .unwrap_or(false);
        if !has_background {
            root = root.child(
                v_flex()
                    .absolute()
                    .top(px(28.))
                    .left(px(28.))
                    .gap(px(4.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(10.))
                            .child(
                                div()
                                    .text_size(px(30.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(0xFFFFFF))
                                    .child("原神"),
                            )
                            .child(
                                div()
                                    .px(px(7.))
                                    .py(px(2.))
                                    .rounded(px(6.))
                                    .bg(rgba(0xFFFFFF1F))
                                    .text_size(px(10.))
                                    .text_color(rgba(0xFFFFFFB8))
                                    .child("茜特拉莉工具箱"),
                            ),
                    )
                    .child(
                        div()
                            .pt(px(12.))
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgba(0xFFFFFFB8))
                            .child(format!("VERSION {}", hero.version)),
                    )
                    .child(
                        div()
                            .text_size(px(42.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0xFFFFFF))
                            .child(hero.title.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(17.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(0xFFE3AE))
                            .child(hero.subtitle.clone()),
                    ),
            );
        }

        let mut left = v_flex()
            .id("home-left-scroll")
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .bottom(px(0.))
            .w(px(416.))
            .p(px(26.))
            .gap(px(12.))
            .justify_end()
            .overflow_y_scroll();
        if let Some(card) = self.render_home_game_update_card(view) {
            left = left.child(card);
        }
        left = left.child(self.render_home_info_card(view));
        left = left.child(self.render_home_sign_card(view, p));
        root = root.child(left);

        // 右侧悬浮快捷栏
        let mut rail = v_flex()
            .absolute()
            .right(px(22.))
            .top(px(120.))
            .gap(px(4.))
            .p(px(6.))
            .rounded(px(999.))
            .bg(rgba(0x0D1628B8))
            .border_1()
            .border_color(rgba(0xFFFFFF2E))
            .shadow(vec![
                BoxShadow::new(px(0.), px(8.), rgba(0x00000066).into()).blur_radius(px(20.))
            ]);
        {
            let view_check = view.clone();
            rail = rail.child(home_rail_button(
                "home-rail-game-update",
                IconName::Download,
                move |cx| {
                    view_check.update(cx, |this, cx| {
                        this.check_game_update(true, cx);
                    });
                },
            ));
        }
        {
            let view_refresh = view.clone();
            rail = rail.child(home_rail_button(
                "home-rail-refresh",
                IconName::Bell,
                move |cx| {
                    view_refresh.update(cx, |this, cx| this.load_home_content(cx));
                },
            ));
        }
        {
            let view_note = view.clone();
            rail = rail.child(home_rail_button(
                "home-rail-note",
                IconName::Clock,
                move |cx| {
                    view_note.update(cx, |this, cx| {
                        this.enter_daily_note(cx);
                        cx.notify();
                    });
                },
            ));
        }
        {
            let view_folder = view.clone();
            rail = rail.child(home_rail_button(
                "home-rail-screenshot",
                IconName::FolderOpen,
                move |cx| {
                    view_folder.update(cx, |this, cx| {
                        this.open_screenshot_folder();
                        cx.notify();
                    });
                },
            ));
        }
        {
            let view_settings = view.clone();
            rail = rail.child(home_rail_button(
                "home-rail-settings",
                IconName::Settings,
                move |cx| {
                    view_settings.update(cx, |this, cx| {
                        this.page = Page::Settings;
                        cx.notify();
                    });
                },
            ));
        }
        root = root.child(rail);

        // 右下角启动按钮
        let running = self.launch.game_status.running;
        let launching = self.launch.launching;
        let view_launch = view.clone();
        let launch_label = if launching {
            "正在启动…"
        } else if running {
            "游戏运行中"
        } else {
            "点击启动游戏"
        };
        let launch_button = h_flex()
            .id("home-launch")
            .items_center()
            .justify_center()
            .gap(px(10.))
            .px(px(34.))
            .py(px(16.))
            .rounded(px(999.))
            .bg(gradient(135., rgb(0x2D7FD4), rgb(0x45A4EF)))
            .border_1()
            .border_color(rgba(0xFFFFFF4D))
            .shadow(vec![
                BoxShadow::new(px(0.), px(10.), rgba(0x00000080).into()).blur_radius(px(24.))
            ])
            .when(!launching && !running, |el| {
                el.cursor_pointer()
                    .hover(|style| style.opacity(0.92))
            })
            .child(icon(IconName::Play, 18., rgb(0xFFFFFF)))
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xFFFFFF))
                    .child(launch_label),
            )
            .on_click(move |_, _, cx| {
                view_launch.update(cx, |this, cx| {
                    if !this.launch.launching && !this.launch.game_status.running {
                        this.do_launch(cx);
                        cx.notify();
                    }
                });
            });

        let mut launch_area = v_flex()
            .absolute()
            .right(px(34.))
            .bottom(px(30.))
            .items_end()
            .gap(px(8.));
        if running {
            let view_kill = view.clone();
            launch_area = launch_area.child(
                h_flex()
                    .id("home-kill")
                    .items_center()
                    .gap(px(6.))
                    .px(px(14.))
                    .py(px(7.))
                    .rounded(px(999.))
                    .bg(rgba(0x0D1628CC))
                    .border_1()
                    .border_color(rgba(0xFFFFFF40))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgba(0xFFFFFF22)))
                    .on_click(move |_, _, cx| {
                        view_kill.update(cx, |this, cx| {
                            this.kill_game();
                            cx.notify();
                        });
                    })
                    .child(icon(IconName::Square, 12., rgb(0xFFFFFF)))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(0xFFFFFF))
                            .child("结束游戏"),
                    ),
            );
        }
        launch_area = launch_area.child(launch_button);
        root = root.child(launch_area);

        root.into_any_element()
    }

    /// 主页左上角的游戏更新 / 预下载卡片，仅在有可操作内容或任务进行中时显示。
    fn render_home_game_update_card(&self, view: &Entity<AppView>) -> Option<AnyElement> {
        let progress = &self.home.game_update_progress;
        let check = self.home.game_update.as_ref();
        let busy = self.home.game_update_action || progress.busy;
        let update_available = check.map(|item| item.update_available).unwrap_or(false);
        let preview_target = check.and_then(|item| item.preview_target.clone());
        let cache_ready = check.map(|item| item.cache_ready).unwrap_or(false);
        let cached_target = check.and_then(|item| item.cached_target.clone());
        let cache_hint = cache_ready && cached_target.is_some();
        let has_merge_target = update_available
            && cache_ready
            && cached_target.as_deref() == check.and_then(|item| item.release_version.as_deref());
        let has_preview_merge = preview_target.is_some()
            && cache_ready
            && cached_target.as_deref() == preview_target.as_deref();

        if !(busy || update_available || preview_target.is_some() || cache_hint) {
            return None;
        }

        let local_version = check
            .map(|item| item.local_version.clone())
            .unwrap_or_default();
        let game_running = self.launch.game_status.running;
        let can_apply = self.elevated && !game_running && !busy;
        let can_download = self.elevated && !busy;

        let mut card = v_flex()
            .w_full()
            .rounded(px(16.))
            .bg(rgba(0x0D1628D9))
            .border_1()
            .border_color(rgba(0xFFFFFF2E))
            .p(px(14.))
            .gap(px(10.))
            .shadow(vec![
                BoxShadow::new(px(0.), px(12.), rgba(0x00000080).into()).blur_radius(px(28.))
            ]);

        // 标题行
        card = card.child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(8.))
                .child(icon_tile(
                    IconName::Download,
                    rgba(0xFFFFFF22),
                    rgb(0xFFE3AE),
                    30.,
                ))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(0xFFFFFF))
                        .child("游戏更新"),
                )
                .when(!local_version.is_empty(), |el| {
                    el.child(chip(
                        format!("当前 {local_version}"),
                        rgba(0xFFFFFF1F),
                        rgba(0xFFFFFFB8),
                    ))
                }),
        );

        if busy {
            let percent = progress.percent.unwrap_or(0);
            let bar_width = (336.0 * percent as f32 / 100.0).max(2.0);
            let heading = if progress.stage.is_empty() {
                "正在处理…".to_owned()
            } else {
                progress.stage.clone()
            };
            let message = if progress.message.is_empty() {
                "正在准备…".to_owned()
            } else {
                progress.message.clone()
            };
            card = card.child(
                v_flex()
                    .w_full()
                    .gap(px(6.))
                    .p(px(10.))
                    .rounded(px(12.))
                    .bg(rgba(0xFFFFFF0F))
                    .border_1()
                    .border_color(rgba(0xFFFFFF1F))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgba(0xFFFFFFE6))
                                    .child(heading),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgba(0xFFFFFFB3))
                                    .child(format!("{percent}%")),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgba(0xFFFFFFB3))
                            .child(message),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(6.))
                            .rounded(px(999.))
                            .bg(rgba(0xFFFFFF26))
                            .child(
                                div()
                                    .w(px(bar_width))
                                    .h(px(6.))
                                    .rounded(px(999.))
                                    .bg(gradient(90., rgb(0x45A4EF), rgb(0x9BD4FF))),
                            ),
                    )
                    .when(progress.total_bytes > 0, |el| {
                        el.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgba(0xFFFFFF99))
                                .child(format!(
                                    "{:.1} MB / {:.1} MB",
                                    progress.done_bytes as f64 / 1_048_576.0,
                                    progress.total_bytes as f64 / 1_048_576.0
                                )),
                        )
                    }),
            );
        } else {
            if update_available {
                let target = check
                    .and_then(|item| item.release_version.clone())
                    .unwrap_or_default();
                let subtitle = if has_merge_target {
                    format!("当前 {local_version} → {target}，已有预下载缓存，更新将替换游戏文件，请先关闭游戏")
                } else {
                    format!("当前 {local_version} → {target}，更新将替换游戏文件，请先关闭游戏")
                };
                card = card.child(
                    v_flex()
                        .w_full()
                        .gap(px(6.))
                        .p(px(10.))
                        .rounded(px(12.))
                        .bg(rgba(0xFFFFFF0F))
                        .border_1()
                        .border_color(rgba(0xFFFFFF1F))
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(px(10.))
                                .child(
                                    v_flex()
                                        .gap(px(2.))
                                        .flex_1()
                                        .min_w(px(0.))
                                        .child(
                                            h_flex()
                                                .items_center()
                                                .gap(px(6.))
                                                .child(
                                                    div()
                                                        .text_size(px(13.))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(rgb(0xFFFFFF))
                                                        .child(format!("发现新版本 v{target}")),
                                                )
                                                .when(has_merge_target, |el| {
                                                    el.child(chip(
                                                        "缓存已就绪",
                                                        rgba(0x3FA36B38),
                                                        rgb(0xB6F5D0),
                                                    ))
                                                }),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(rgba(0xFFFFFFB3))
                                                .child(subtitle),
                                        ),
                                )
                                .child(home_update_pill(
                                    "home-game-update-install",
                                    "更新游戏".to_owned(),
                                    IconName::Download,
                                    true,
                                    can_apply,
                                    view,
                                    |this, cx| this.start_install_game_update(false, cx),
                                )),
                        ),
                );
            }

            if let Some(preview) = preview_target.clone() {
                let ready_for_preview = has_preview_merge;
                let (title, subtitle, label, icon, is_merge) = if ready_for_preview {
                    (
                        format!("预下载 v{preview} 缓存齐全"),
                        "合并将替换游戏文件，请先关闭游戏；提前合并可能导致暂时无法进入游戏".to_owned(),
                        "合并预下载".to_owned(),
                        IconName::CircleCheck,
                        true,
                    )
                } else {
                    (
                        format!("预下载 v{preview} 可用"),
                        "边玩边下，只写入游戏目录的 chunk 缓存，不影响当前游戏".to_owned(),
                        "开始预下载".to_owned(),
                        IconName::Download,
                        false,
                    )
                };
                let id = if ready_for_preview {
                    "home-game-update-merge"
                } else {
                    "home-game-update-predownload"
                };
                let primary = !ready_for_preview;
                let enabled = if is_merge { can_apply } else { can_download };
                card = card.child(
                    v_flex()
                        .w_full()
                        .gap(px(6.))
                        .p(px(10.))
                        .rounded(px(12.))
                        .bg(rgba(0xFFFFFF0F))
                        .border_1()
                        .border_color(rgba(0xFFFFFF1F))
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(px(10.))
                                .child(
                                    v_flex()
                                        .gap(px(2.))
                                        .flex_1()
                                        .min_w(px(0.))
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(0xFFFFFF))
                                                .child(title),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(rgba(0xFFFFFFB3))
                                                .child(subtitle),
                                        ),
                                )
                                .child(home_update_pill(
                                    id,
                                    label,
                                    icon,
                                    primary,
                                    enabled,
                                    view,
                                    move |this, cx| {
                                        if is_merge {
                                            this.start_install_game_update(true, cx);
                                        } else {
                                            this.start_predownload(cx);
                                        }
                                    },
                                )),
                        ),
                );
            }

            if !self.elevated {
                card = card.child(
                    h_flex()
                        .items_center()
                        .gap(px(6.))
                        .child(icon(IconName::TriangleAlert, 12., rgb(0xFFC98A)))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(0xFFC98A))
                                .child("需要管理员权限才能下载或安装更新"),
                        ),
                );
            } else if game_running && (update_available || has_preview_merge) {
                card = card.child(
                    h_flex()
                        .items_center()
                        .gap(px(6.))
                        .child(icon(IconName::TriangleAlert, 12., rgb(0xFFC98A)))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(0xFFC98A))
                                .child("游戏运行中，更新或合并前请先关闭游戏"),
                        ),
                );
            }
        }

        Some(card.into_any_element())
    }

    fn render_home_info_card(&self, view: &Entity<AppView>) -> AnyElement {
        let data = self.home.data.as_ref();
        let banners = data.map(|data| data.banners.as_slice()).unwrap_or(&[]);
        let banner = if banners.is_empty() {
            None
        } else {
            banners
                .get(self.home.banner_index)
                .or_else(|| banners.first())
        };

        let mut image_area = div()
            .relative()
            .w_full()
            .h(px(140.))
            .overflow_hidden()
            .bg(gradient(135., rgb(0x203A5E), rgb(0x2D507E)));
        if let Some(banner) = banner {
            let path = PathBuf::from(&banner.image);
            if path.is_file() {
                image_area = image_area.child(
                    img(path)
                        .absolute()
                        .top(px(0.))
                        .left(px(0.))
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                );
            }
            let link = banner.link.clone();
            let view_click = view.clone();
            image_area = image_area.child(
                div()
                    .id("home-banner-click")
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .size_full()
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        let link = link.clone();
                        view_click.update(cx, |this, cx| {
                            this.open_external_link(&link);
                            cx.notify();
                        });
                    }),
            );
            if banners.len() > 1 {
                let count = banners.len();
                let current = self.home.banner_index.min(count - 1);
                let view_prev = view.clone();
                image_area = image_area.child(
                    h_flex()
                        .id("home-banner-prev")
                        .absolute()
                        .left(px(8.))
                        .top(px(54.))
                        .size(px(30.))
                        .items_center()
                        .justify_center()
                        .rounded(px(999.))
                        .bg(rgba(0x000000A6))
                        .cursor_pointer()
                        .hover(|style| style.bg(rgba(0x000000D9)))
                        .on_click(move |_, _, cx| {
                            view_prev.update(cx, |this, cx| {
                                let count = this.home.data.as_ref().map(|data| data.banners.len()).unwrap_or(0);
                                if count > 0 {
                                    this.home.banner_index =
                                        (this.home.banner_index + count - 1) % count;
                                }
                                cx.notify();
                            });
                        })
                        .child(icon(IconName::ChevronLeft, 16., rgb(0xFFFFFF))),
                );
                let view_next = view.clone();
                image_area = image_area.child(
                    h_flex()
                        .id("home-banner-next")
                        .absolute()
                        .right(px(8.))
                        .top(px(54.))
                        .size(px(30.))
                        .items_center()
                        .justify_center()
                        .rounded(px(999.))
                        .bg(rgba(0x000000A6))
                        .cursor_pointer()
                        .hover(|style| style.bg(rgba(0x000000D9)))
                        .on_click(move |_, _, cx| {
                            view_next.update(cx, |this, cx| {
                                let count = this.home.data.as_ref().map(|data| data.banners.len()).unwrap_or(0);
                                if count > 0 {
                                    this.home.banner_index =
                                        (current + 1) % count;
                                }
                                cx.notify();
                            });
                        })
                        .child(icon(IconName::ChevronRight, 16., rgb(0xFFFFFF))),
                );
            }
        } else {
            image_area = image_area.child(
                h_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgba(0xFFFFFFB3))
                            .child(if self.home.loading {
                                "正在获取官方资讯…"
                            } else {
                                "暂无轮播图"
                            }),
                    ),
            );
        }

        let tab_button = |label: &'static str,
                          target: HomeNewsTab,
                          active: bool,
                          index: usize|
         -> AnyElement {
            let view = view.clone();
            v_flex()
                .id(("home-news-tab", index))
                .px(px(2.))
                .gap(px(4.))
                .cursor_pointer()
                .child(
                    div()
                        .text_size(px(13.))
                        .when(active, |el| {
                            el.font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(0xFFFFFF))
                        })
                        .when(!active, |el| el.text_color(rgba(0xFFFFFF99)))
                        .child(label),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(2.))
                        .rounded(px(2.))
                        .bg(if active {
                            rgb(0x9BD4FF)
                        } else {
                            rgba(0xFFFFFF00)
                        }),
                )
                .on_click(move |_, _, cx| {
                    view.update(cx, |this, cx| {
                        this.home.news_tab = target;
                        cx.notify();
                    });
                })
                .into_any_element()
        };

        let tabs = h_flex()
            .w_full()
            .items_center()
            .gap(px(18.))
            .px(px(14.))
            .pt(px(10.))
            .pb(px(2.))
            .child(tab_button(
                "活动",
                HomeNewsTab::Activity,
                self.home.news_tab == HomeNewsTab::Activity,
                0,
            ))
            .child(tab_button(
                "公告",
                HomeNewsTab::Announce,
                self.home.news_tab == HomeNewsTab::Announce,
                1,
            ))
            .child(tab_button(
                "资讯",
                HomeNewsTab::Info,
                self.home.news_tab == HomeNewsTab::Info,
                2,
            ));

        let mut posts_el = v_flex().w_full().gap(px(1.)).px(px(8.)).pb(px(8.));
        let posts = data
            .map(|data| data.posts_by_kind(self.home.news_tab.kind()))
            .unwrap_or_default();
        if posts.is_empty() {
            posts_el = posts_el.child(
                h_flex()
                    .w_full()
                    .justify_center()
                    .py(px(22.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgba(0xFFFFFF80))
                            .child(if self.home.loading {
                                "正在加载…"
                            } else {
                                "( ˘•ω•˘ )"
                            }),
                    ),
            );
        } else {
            for (index, post) in posts.into_iter().take(5).enumerate() {
                let link = post.link.clone();
                let view_post = view.clone();
                posts_el = posts_el.child(
                    h_flex()
                        .id(("home-post", index))
                        .w_full()
                        .items_center()
                        .gap(px(8.))
                        .px(px(6.))
                        .py(px(6.))
                        .rounded(px(8.))
                        .cursor_pointer()
                        .hover(|style| style.bg(rgba(0xFFFFFF14)))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_size(px(12.5))
                                .text_color(rgba(0xFFFFFFE6))
                                .truncate()
                                .child(post.title.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.))
                                .text_color(rgba(0xFFFFFF80))
                                .child(post.date.clone()),
                        )
                        .on_click(move |_, _, cx| {
                            let link = link.clone();
                            view_post.update(cx, |this, cx| {
                                this.open_external_link(&link);
                                cx.notify();
                            });
                        }),
                );
            }
        }

        let mut card_el = v_flex()
            .w_full()
            .rounded(px(16.))
            .bg(rgba(0x0D1628D9))
            .border_1()
            .border_color(rgba(0xFFFFFF2E))
            .overflow_hidden()
            .shadow(vec![
                BoxShadow::new(px(0.), px(12.), rgba(0x00000080).into()).blur_radius(px(28.))
            ])
            .child(image_area)
            .child(tabs)
            .child(posts_el);
        if !self.home.error.is_empty() && data.is_none() {
            card_el = card_el.child(
                div()
                    .px(px(14.))
                    .pb(px(10.))
                    .text_size(px(11.))
                    .text_color(rgba(0xFFB4B4))
                    .child(format!("资讯加载失败：{}", self.home.error)),
            );
        }
        card_el.into_any_element()
    }
}

fn home_update_pill(
    id: &'static str,
    label: String,
    icon_name: IconName,
    primary: bool,
    enabled: bool,
    view: &Entity<AppView>,
    action: impl Fn(&mut AppView, &mut Context<AppView>) + 'static,
) -> AnyElement {
    let view = view.clone();
    let el = h_flex()
        .id(id)
        .items_center()
        .gap(px(6.))
        .px(px(14.))
        .py(px(7.))
        .rounded(px(999.))
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(if primary {
            rgb(0xFFFFFF)
        } else {
            rgba(0xFFFFFFE6)
        })
        .when(primary, |el| {
            el.bg(gradient(135., rgb(0x2D7FD4), rgb(0x45A4EF)))
                .border_1()
                .border_color(rgba(0xFFFFFF4D))
        })
        .when(!primary, |el| {
            el.bg(rgba(0xFFFFFF1A))
                .border_1()
                .border_color(rgba(0xFFFFFF33))
        })
        .child(icon(
            icon_name,
            13.,
            if primary {
                rgb(0xFFFFFF)
            } else {
                rgba(0xFFFFFFE6)
            },
        ))
        .child(div().child(label));
    if enabled {
        el.cursor_pointer()
            .hover(move |style| style.opacity(0.88))
            .on_click(move |_, _, cx| {
                view.update(cx, |this, cx| {
                    action(this, cx);
                    cx.notify();
                });
            })
            .into_any_element()
    } else {
        el.opacity(0.45).into_any_element()
    }
}

fn home_rail_button(
    id: &'static str,
    icon_name: IconName,
    on_click: impl Fn(&mut App) + 'static,
) -> AnyElement {
    h_flex()
        .id(id)
        .size(px(36.))
        .items_center()
        .justify_center()
        .rounded(px(999.))
        .cursor_pointer()
        .hover(|style| style.bg(rgba(0xFFFFFF22)))
        .on_click(move |_, _, cx| on_click(cx))
        .child(icon(icon_name, 17., rgba(0xFFFFFFE0)))
        .into_any_element()
}
