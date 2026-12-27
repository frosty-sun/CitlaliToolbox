use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex, Disableable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::paths;
use crate::update;
use crate::win::system;

use super::super::theme::Palette;
use super::super::widgets::*;
use super::super::AppView;

#[derive(Clone)]
pub(crate) enum UpdateState {
    Idle,
    Checking,
    UpToDate { latest: String },
    Available(update::ReleaseInfo),
    Failed(String),
}

impl Default for UpdateState {
    fn default() -> Self {
        Self::Idle
    }
}

impl AppView {
    pub(crate) fn check_update(&mut self, silent: bool, cx: &mut Context<Self>) {
        if matches!(self.update, UpdateState::Checking) {
            return;
        }
        self.update = UpdateState::Checking;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async { update::check(paths::APP_VERSION) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.update = match result {
                    Ok(update::CheckOutcome::UpToDate { latest }) => {
                        UpdateState::UpToDate { latest }
                    }
                    Ok(update::CheckOutcome::Available(info)) => {
                        this.notice =
                            format!("发现新版本 v{}，可在「设置」中下载更新", info.version);
                        this.update_prompt = true;
                        UpdateState::Available(info)
                    }
                    Err(_) if silent => UpdateState::Idle,
                    Err(error) => UpdateState::Failed(format!("{error}")),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// 在后台线程打开链接，避免 ShellExecuteEx 阻塞界面线程导致卡死。
    fn open_link_async(
        &mut self,
        url: String,
        failure: &'static str,
        dismiss_prompt: bool,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { system::shell_open(&url, "", "") })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        if dismiss_prompt {
                            this.update_prompt = false;
                        }
                    }
                    Err(error) => {
                        this.notice = format!("{failure}: {error}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn render_update_dialog(
        &self,
        view: &Entity<AppView>,
        p: Palette,
    ) -> AnyElement {
        let UpdateState::Available(info) = &self.update else {
            return div().into_any_element();
        };
        let download = info
            .download_url
            .clone()
            .unwrap_or_else(|| info.page_url.clone());
        let page = info.page_url.clone();
        let version = info.version.clone();

        let view_later = view.clone();
        let view_download = view.clone();
        let view_page = view.clone();

        h_flex()
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .size_full()
            .occlude()
            .items_center()
            .justify_center()
            .bg(rgba(0x0A0714A6))
            .child(
                v_flex()
                    .w(px(430.))
                    .p(px(22.))
                    .gap(px(14.))
                    .rounded(px(18.))
                    .bg(p.card)
                    .border_1()
                    .border_color(p.border_strong)
                    .shadow(vec![
                        BoxShadow::new(px(0.), px(18.), p.shadow.into())
                            .blur_radius(px(40.))
                    ])
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(12.))
                            .child(icon_tile(
                                IconName::Sparkles,
                                p.accent_soft,
                                p.accent_bright,
                                44.,
                            ))
                            .child(
                                v_flex()
                                    .gap(px(3.))
                                    .flex_1()
                                    .min_w(px(0.))
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .child(
                                                div()
                                                    .text_size(px(16.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(p.text)
                                                    .child("发现新版本"),
                                            )
                                            .child(chip(
                                                format!("v{version}"),
                                                p.orange_soft,
                                                p.orange,
                                            )),
                                    )
                                    .child(muted_text("新版本已发布，可立即前往下载更新。", p)),
                            ),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .gap(px(4.))
                            .p(px(12.))
                            .rounded(px(12.))
                            .bg(p.card_alt)
                            .border_1()
                            .border_color(p.border)
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(p.text)
                                    .child(format!(
                                        "当前版本 v{}  →  最新版本 v{version}",
                                        env!("CARGO_PKG_VERSION")
                                    )),
                            )
                            .child(muted_text(
                                "下载安装包后运行即可完成更新，本地数据不会丢失。",
                                p,
                            )),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("update-dialog-later")
                                    .label("稍后再说")
                                    .ghost()
                                    .on_click(move |_, _, cx| {
                                        view_later.update(cx, |this, cx| {
                                            this.update_prompt = false;
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                Button::new("update-dialog-page")
                                    .label("查看发布页")
                                    .icon(IconName::ExternalLink)
                                    .outline()
                                    .on_click(move |_, _, cx| {
                                        let page = page.clone();
                                        view_page.update(cx, |this, cx| {
                                            this.open_link_async(
                                                page,
                                                "打开发布页失败",
                                                true,
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .child(
                                Button::new("update-dialog-download")
                                    .label("前往下载")
                                    .icon(IconName::Download)
                                    .primary()
                                    .on_click(move |_, _, cx| {
                                        let download = download.clone();
                                        view_download.update(cx, |this, cx| {
                                            this.open_link_async(
                                                download,
                                                "打开下载页面失败",
                                                true,
                                                cx,
                                            );
                                        });
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_update_card(&self, view: &Entity<AppView>, p: Palette) -> AnyElement {
        let view_check = view.clone();
        h_flex()
            .w_full()
            .items_center()
            .gap(px(12.))
            .p(px(12.))
            .rounded(px(12.))
            .bg(p.card_alt)
            .border_1()
            .border_color(p.border)
            .child(icon_tile(
                IconName::RefreshCw,
                p.accent_soft,
                p.accent_bright,
                34.,
            ))
            .child({
                let (heading, detail) = match &self.update {
                    UpdateState::Idle => (
                        "更新检查".to_owned(),
                        "自动检测 GitHub 上的最新版本".to_owned(),
                    ),
                    UpdateState::Checking => (
                        "正在检查更新".to_owned(),
                        "正在获取最新版本信息…".to_owned(),
                    ),
                    UpdateState::UpToDate { latest } => (
                        "已是最新版本".to_owned(),
                        format!(
                            "当前版本 v{}，GitHub 最新版本 v{}",
                            env!("CARGO_PKG_VERSION"),
                            latest
                        ),
                    ),
                    UpdateState::Available(info) => (
                        format!("发现新版本 v{}", info.version),
                        format!(
                            "当前版本 v{}，可下载新版本安装包",
                            env!("CARGO_PKG_VERSION")
                        ),
                    ),
                    UpdateState::Failed(error) => ("检查更新失败".to_owned(), error.clone()),
                };
                v_flex()
                    .gap(px(2.))
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().text_size(px(14.)).text_color(p.text).child(heading))
                            .when(matches!(self.update, UpdateState::Available(_)), |el| {
                                el.child(chip("有新版本", p.orange_soft, p.orange))
                            }),
                    )
                    .child(muted_text(detail, p))
            })
            .child(match &self.update {
                UpdateState::Checking => h_flex()
                    .child(
                        Button::new("settings-update-checking")
                            .label("检查中…")
                            .icon(IconName::RefreshCw)
                            .outline()
                            .disabled(true),
                    )
                    .into_any_element(),
                UpdateState::Available(info) => {
                    let download = info
                        .download_url
                        .clone()
                        .unwrap_or_else(|| info.page_url.clone());
                    let page = info.page_url.clone();
                    let view_download = view.clone();
                    let view_page = view.clone();
                    h_flex()
                        .gap(px(8.))
                        .flex_wrap()
                        .child(
                            Button::new("settings-update-download")
                                .label("前往下载")
                                .icon(IconName::Download)
                                .primary()
                                .on_click(move |_, _, cx| {
                                    let download = download.clone();
                                    view_download.update(cx, |this, cx| {
                                        this.open_link_async(
                                            download,
                                            "打开下载页面失败",
                                            false,
                                            cx,
                                        );
                                    });
                                }),
                        )
                        .child(
                            Button::new("settings-update-release")
                                .label("查看发布页")
                                .icon(IconName::ExternalLink)
                                .ghost()
                                .on_click(move |_, _, cx| {
                                    let page = page.clone();
                                    view_page.update(cx, |this, cx| {
                                        this.open_link_async(
                                            page,
                                            "打开发布页失败",
                                            false,
                                            cx,
                                        );
                                    });
                                }),
                        )
                        .into_any_element()
                }
                _ => {
                    let label = match &self.update {
                        UpdateState::Failed(_) => "重试",
                        _ => "检查更新",
                    };
                    let view = view_check.clone();
                    h_flex()
                        .child(
                            Button::new("settings-update-check")
                                .label(label)
                                .icon(IconName::RefreshCw)
                                .outline()
                                .on_click(move |_, _, cx| {
                                    view.update(cx, |this, cx| {
                                        this.check_update(false, cx);
                                    });
                                }),
                        )
                        .into_any_element()
                }
            })
            .into_any_element()
    }
}
