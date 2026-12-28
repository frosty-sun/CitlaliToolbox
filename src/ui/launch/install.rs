use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex, Disableable as _};
use gpui_kit::*;

use crate::win::game;
use crate::win::game_install;
use crate::win::game_update::ProgressSnapshot;

use super::super::theme::{gradient, Palette};
use super::super::widgets::*;
use super::super::AppView;

const LANGUAGES: [(&str, &str); 4] = [
    ("zh-cn", "中文"),
    ("en-us", "英语"),
    ("ja-jp", "日语"),
    ("ko-kr", "韩语"),
];

impl AppView {
    /// 首次安装游戏卡片：选择空目录、区服与语音后开始下载官方客户端。
    pub(super) fn render_install_game_card(
        &self,
        view: &Entity<AppView>,
        p: Palette,
    ) -> AnyElement {
        let busy = self.home.install_action || game_install::is_busy();
        let progress = &self.home.install_progress;
        let schemes = game::SCHEMES;
        let scheme_labels: Vec<String> = schemes.iter().map(|s| s.label.to_owned()).collect();
        let scheme_index = schemes
            .iter()
            .position(|s| s.id == self.config.install_scheme)
            .unwrap_or(0);
        let language_index = LANGUAGES
            .iter()
            .position(|(id, _)| *id == self.config.install_language)
            .unwrap_or(0);
        let language_labels: Vec<&str> = LANGUAGES.iter().map(|(_, label)| *label).collect();
        let dir = self.config.install_dir.clone();
        let view_dir = view.clone();
        let view_scheme = view.clone();
        let view_language = view.clone();
        let view_start = view.clone();

        let mut card_el = card(p)
            .child(title("安装游戏", p))
            .child(muted_text(
                "将官方完整客户端下载到指定的空目录，可复用上次中断的安装目录。",
                p,
            ))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .px(px(12.))
                            .py(px(8.))
                            .rounded(px(10.))
                            .bg(p.input_bg)
                            .border_1()
                            .border_color(p.border)
                            .text_size(px(12.5))
                            .text_color(if dir.is_empty() { p.faint } else { p.text })
                            .child(if dir.is_empty() {
                                "尚未选择安装目录".to_owned()
                            } else {
                                dir.clone()
                            }),
                    )
                    .child(
                        Button::new("install-pick-dir")
                            .label("选择目录")
                            .icon(IconName::FolderOpen)
                            .outline()
                            .compact()
                            .disabled(busy)
                            .on_click(move |_, _window, cx| {
                                view_dir.update(cx, |this, cx| this.pick_install_dir(cx));
                            }),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap(px(10.))
                    .flex_wrap()
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().text_size(px(12.)).text_color(p.muted).child("目标渠道"))
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(
                                        Button::new("install-scheme-prev")
                                            .label("‹")
                                            .compact()
                                            .outline()
                                            .disabled(busy)
                                            .on_click({
                                                let view = view_scheme.clone();
                                                move |_, _, cx| {
                                                    view.update(cx, |this, cx| {
                                                        let count = game::SCHEMES.len();
                                                        let current = game::SCHEMES
                                                            .iter()
                                                            .position(|s| s.id == this.config.install_scheme)
                                                            .unwrap_or(0);
                                                        let next = (current + count - 1) % count;
                                                        this.config.install_scheme =
                                                            game::SCHEMES[next].id.to_owned();
                                                        this.save_config();
                                                        cx.notify();
                                                    });
                                                }
                                            }),
                                    )
                                    .child(chip(
                                        scheme_labels.get(scheme_index).cloned().unwrap_or_default(),
                                        p.chip_bg,
                                        p.accent2,
                                    ))
                                    .child(
                                        Button::new("install-scheme-next")
                                            .label("›")
                                            .compact()
                                            .outline()
                                            .disabled(busy)
                                            .on_click({
                                                let view = view_scheme.clone();
                                                move |_, _, cx| {
                                                    view.update(cx, |this, cx| {
                                                        let count = game::SCHEMES.len();
                                                        let current = game::SCHEMES
                                                            .iter()
                                                            .position(|s| s.id == this.config.install_scheme)
                                                            .unwrap_or(0);
                                                        let next = (current + 1) % count;
                                                        this.config.install_scheme =
                                                            game::SCHEMES[next].id.to_owned();
                                                        this.save_config();
                                                        cx.notify();
                                                    });
                                                }
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().text_size(px(12.)).text_color(p.muted).child("语音"))
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(
                                        Button::new("install-language-prev")
                                            .label("‹")
                                            .compact()
                                            .outline()
                                            .disabled(busy)
                                            .on_click({
                                                let view = view_language.clone();
                                                move |_, _, cx| {
                                                    view.update(cx, |this, cx| {
                                                        let count = LANGUAGES.len();
                                                        let current = LANGUAGES
                                                            .iter()
                                                            .position(|(id, _)| *id == this.config.install_language)
                                                            .unwrap_or(0);
                                                        let next = (current + count - 1) % count;
                                                        this.config.install_language =
                                                            LANGUAGES[next].0.to_owned();
                                                        this.save_config();
                                                        cx.notify();
                                                    });
                                                }
                                            }),
                                    )
                                    .child(chip(
                                        language_labels
                                            .get(language_index)
                                            .copied()
                                            .unwrap_or("中文"),
                                        p.chip_bg,
                                        p.accent2,
                                    ))
                                    .child(
                                        Button::new("install-language-next")
                                            .label("›")
                                            .compact()
                                            .outline()
                                            .disabled(busy)
                                            .on_click({
                                                let view = view_language.clone();
                                                move |_, _, cx| {
                                                    view.update(cx, |this, cx| {
                                                        let count = LANGUAGES.len();
                                                        let current = LANGUAGES
                                                            .iter()
                                                            .position(|(id, _)| *id == this.config.install_language)
                                                            .unwrap_or(0);
                                                        let next = (current + 1) % count;
                                                        this.config.install_language =
                                                            LANGUAGES[next].0.to_owned();
                                                        this.save_config();
                                                        cx.notify();
                                                    });
                                                }
                                            }),
                                    ),
                            ),
                    ),
            );

        if progress.busy || self.home.install_action {
            let percent = progress.percent.unwrap_or(0);
            let bar_width = (640.0 * percent as f32 / 100.0).max(2.0);
            let stage = if progress.stage.is_empty() {
                "正在安装…".to_owned()
            } else {
                progress.stage.clone()
            };
            let message = if progress.message.is_empty() {
                "正在准备…".to_owned()
            } else {
                progress.message.clone()
            };
            card_el = card_el.child(
                v_flex()
                    .w_full()
                    .gap(px(6.))
                    .p(px(10.))
                    .rounded(px(12.))
                    .bg(p.card_alt)
                    .border_1()
                    .border_color(p.border)
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child(stage),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(p.muted)
                                    .child(format!("{percent}%")),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.muted)
                            .child(message),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(6.))
                            .rounded(px(999.))
                            .bg(p.chip_bg)
                            .child(
                                div()
                                    .w(px(bar_width))
                                    .h(px(6.))
                                    .rounded(px(999.))
                                    .bg(gradient(90., p.accent, p.accent_bright)),
                            ),
                    ),
            );
        } else {
            card_el = card_el.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(muted_text(
                        "下载量约 100GB 以上，请确保磁盘空间与网络稳定。",
                        p,
                    ))
                    .child(
                        Button::new("install-start")
                            .label("开始安装")
                            .icon(IconName::Download)
                            .primary()
                            .disabled(!self.elevated || dir.trim().is_empty())
                            .on_click(move |_, _, cx| {
                                view_start.update(cx, |this, cx| this.start_install_game(cx));
                            }),
                    ),
            );
        }
        card_el.into_any_element()
    }

    fn pick_install_dir(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_spawn(async {
                    rfd::FileDialog::new()
                        .set_title("选择游戏安装目录")
                        .pick_folder()
                })
                .await;
            if let Some(path) = picked {
                let _ = this.update(cx, |this, cx| {
                    this.config.install_dir = path.to_string_lossy().into_owned();
                    this.save_config();
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn start_install_game(&mut self, cx: &mut Context<Self>) {
        if self.home.install_action || game_install::is_busy() {
            self.notice = "已有游戏安装任务正在进行中".to_owned();
            cx.notify();
            return;
        }
        if !self.elevated {
            self.notice = "需要管理员权限才能安装游戏".to_owned();
            cx.notify();
            return;
        }
        let dir = std::path::PathBuf::from(self.config.install_dir.trim());
        if dir.as_os_str().is_empty() {
            self.notice = "请先选择安装目录".to_owned();
            cx.notify();
            return;
        }
        let scheme = game::scheme_by_id(&self.config.install_scheme).unwrap_or(&game::SCHEMES[0]);
        let language = self.config.install_language.clone();
        self.home.install_action = true;
        self.home.install_progress = ProgressSnapshot {
            busy: true,
            stage: "安装游戏".to_owned(),
            message: "正在准备…".to_owned(),
            ..Default::default()
        };
        self.notice = "正在安装游戏…".to_owned();
        cx.notify();

        let install_dir = dir.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { game_install::install_game(&dir, scheme, &language) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.home.install_action = false;
                this.home.install_progress = game_install::progress();
                match result {
                    Ok(version) => {
                        this.notice = format!("游戏安装完成（v{version}）");
                        let scheme = game::scheme_by_id(&this.config.install_scheme)
                            .unwrap_or(&game::SCHEMES[0]);
                        let exe = game::target_exe_path(&install_dir, scheme);
                        if exe.is_file() {
                            this.config.game_path = exe.to_string_lossy().into_owned();
                            this.save_config();
                            this.refresh_game_info();
                        }
                    }
                    Err(error) => {
                        this.notice = format!("安装失败: {error}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
