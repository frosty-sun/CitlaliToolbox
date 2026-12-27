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
                                    if let Err(error) = system::shell_open(&download, "", "") {
                                        view_download.update(cx, |this, cx| {
                                            this.notice = format!("打开下载页面失败: {error}");
                                            cx.notify();
                                        });
                                    }
                                }),
                        )
                        .child(
                            Button::new("settings-update-release")
                                .label("查看发布页")
                                .icon(IconName::ExternalLink)
                                .ghost()
                                .on_click(move |_, _, cx| {
                                    if let Err(error) = system::shell_open(&page, "", "") {
                                        view_page.update(cx, |this, cx| {
                                            this.notice = format!("打开发布页失败: {error}");
                                            cx.notify();
                                        });
                                    }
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
