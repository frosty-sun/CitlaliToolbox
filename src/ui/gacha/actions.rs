use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::{h_flex, v_flex, Disableable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::gacha::api;
use crate::gacha::db::Database;
use crate::gacha::query;
use crate::gacha::uigf;
use crate::hoyolab;
use crate::paths;

use super::super::theme::Palette;
use super::super::widgets::*;
use super::super::AppView;

impl AppView {
    pub(super) fn refresh_stoken(&mut self, cx: &mut Context<Self>) {
        if self.gacha.refreshing {
            return;
        }
        let Some(user) = self.config.selected_user().cloned() else {
            self.notice = "请先登录米游社账号".to_owned();
            cx.notify();
            return;
        };
        let Some(role) = self.config.selected_role().cloned() else {
            self.notice = "所选米游社账号下没有可用的原神角色".to_owned();
            cx.notify();
            return;
        };
        if role.is_oversea() {
            self.notice =
                "国际服账号暂不支持通过米游社账号刷新，请使用游戏内刷新或手动链接".to_owned();
            cx.notify();
            return;
        }
        let data_dir = self.data_dir();
        let metadata = self.metadata.clone();
        let lazy = !self.gacha.aggressive;
        self.gacha.refreshing = true;
        self.gacha.status = "正在通过米游社账号刷新祈愿记录…".to_owned();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let query = hoyolab::gacha_query_for_role(&user, &role)?;
                    let mut db = Database::open(&paths::database_path(&data_dir))?;
                    let outcome = api::refresh_gacha(&mut db, &metadata, &query, lazy, |_| {});
                    Ok::<api::RefreshOutcome, anyhow::Error>(outcome)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.gacha.refreshing = false;
                match result {
                    Ok(outcome) => {
                        this.gacha.status = outcome.message.clone();
                        this.notice = outcome.message;
                        this.reload_gacha();
                    }
                    Err(error) => {
                        this.gacha.status = format!("刷新失败: {error}");
                        this.notice = this.gacha.status.clone();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn refresh_webcache(&mut self, cx: &mut Context<Self>) {
        if self.gacha.refreshing {
            return;
        }
        let Some(info) = self.launch.game_info.clone() else {
            self.notice = "请先设置有效的游戏路径".to_owned();
            return;
        };
        let data_dir = self.data_dir();
        let metadata = self.metadata.clone();
        let lazy = !self.gacha.aggressive;
        self.gacha.refreshing = true;
        self.gacha.status = "正在读取游戏记录并刷新祈愿记录…".to_owned();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let query = query::webcache_query(&info.exe_path)?;
                    let mut db = Database::open(&paths::database_path(&data_dir))?;
                    let outcome = api::refresh_gacha(&mut db, &metadata, &query, lazy, |_| {});
                    Ok::<api::RefreshOutcome, anyhow::Error>(outcome)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.gacha.refreshing = false;
                match result {
                    Ok(outcome) => {
                        this.gacha.status = outcome.message.clone();
                        this.notice = outcome.message;
                        this.reload_gacha();
                    }
                    Err(error) => {
                        this.gacha.status = format!("刷新失败: {error}");
                        this.notice = this.gacha.status.clone();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn refresh_manual(&mut self, url: String, cx: &mut Context<Self>) {
        if self.gacha.refreshing {
            return;
        }
        if url.trim().is_empty() {
            self.notice = "请先粘贴祈愿历史记录页面的链接".to_owned();
            return;
        }
        let data_dir = self.data_dir();
        let metadata = self.metadata.clone();
        let lazy = !self.gacha.aggressive;
        self.gacha.refreshing = true;
        self.gacha.status = "正在使用链接刷新祈愿记录…".to_owned();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let query = query::manual_query(&url)?;
                    let mut db = Database::open(&paths::database_path(&data_dir))?;
                    let outcome = api::refresh_gacha(&mut db, &metadata, &query, lazy, |_| {});
                    Ok::<api::RefreshOutcome, anyhow::Error>(outcome)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.gacha.refreshing = false;
                match result {
                    Ok(outcome) => {
                        this.gacha.status = outcome.message.clone();
                        this.notice = outcome.message;
                        this.reload_gacha();
                    }
                    Err(error) => {
                        this.gacha.status = format!("刷新失败: {error}");
                        this.notice = this.gacha.status.clone();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn import_uigf(&mut self, cx: &mut Context<Self>) {
        if self.gacha.refreshing {
            return;
        }
        let data_dir = self.data_dir();
        self.gacha.refreshing = true;
        self.gacha.status = "正在导入记录文件…".to_owned();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let Some(path) = rfd::FileDialog::new()
                        .add_filter("记录文件", &["json"])
                        .pick_file()
                    else {
                        return Ok(None);
                    };
                    let text = std::fs::read_to_string(&path)?;
                    let mut db = Database::open(&paths::database_path(&data_dir))?;
                    let summary = uigf::import_uigf(&mut db, &text)?;
                    Ok::<Option<uigf::ImportSummary>, anyhow::Error>(Some(summary))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.gacha.refreshing = false;
                match result {
                    Ok(Some(summary)) => {
                        this.gacha.status = summary.message.clone();
                        this.notice = summary.message;
                        this.reload_gacha();
                    }
                    Ok(None) => {
                        this.gacha.status.clear();
                    }
                    Err(error) => {
                        this.gacha.status = format!("导入失败: {error}");
                        this.notice = this.gacha.status.clone();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn export_uigf(&mut self, cx: &mut Context<Self>) {
        if self.gacha.refreshing {
            return;
        }
        if self.gacha.archives.is_empty() {
            self.notice = "没有可导出的祈愿档案，请先刷新或导入记录".to_owned();
            return;
        }
        let data_dir = self.data_dir();
        let metadata = self.metadata.clone();
        let uids: Vec<String> = self
            .gacha
            .archives
            .iter()
            .map(|archive| archive.uid.clone())
            .collect();
        self.gacha.refreshing = true;
        self.gacha.status = "正在导出记录文件…".to_owned();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let default_name = format!(
                        "祈愿记录_{}.json",
                        chrono::Local::now().format("%Y%m%d_%H%M%S")
                    );
                    let Some(path) = rfd::FileDialog::new()
                        .set_file_name(default_name)
                        .add_filter("记录文件", &["json"])
                        .save_file()
                    else {
                        return Ok(None);
                    };
                    let db = Database::open(&paths::database_path(&data_dir))?;
                    let json = uigf::export_uigf_v4(&db, &metadata, &uids)?;
                    std::fs::write(&path, json)?;
                    Ok::<Option<PathBuf>, anyhow::Error>(Some(path))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.gacha.refreshing = false;
                match result {
                    Ok(Some(path)) => {
                        this.gacha.status = format!("已导出到 {}", path.display());
                        this.notice = this.gacha.status.clone();
                    }
                    Ok(None) => {
                        this.gacha.status.clear();
                    }
                    Err(error) => {
                        this.gacha.status = format!("导出失败: {error}");
                        this.notice = this.gacha.status.clone();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_gacha_controls(&self, view: &Entity<AppView>, p: Palette) -> AnyElement {
        let view_manual_toggle = view.clone();
        let view_manual_refresh = view.clone();
        let view_webcache = view.clone();
        let view_stoken = view.clone();
        let view_import = view.clone();
        let view_export = view.clone();
        let view_agg = view.clone();
        let stoken_ready = self
            .config
            .selected_role()
            .map(|role| !role.is_oversea())
            .unwrap_or(false);

        card(p)
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(12.))
                .child(icon_tile(IconName::RefreshCw, p.accent_soft, p.accent_bright, 36.))
                .child(
                    v_flex()
                        .gap(px(2.))
                        .flex_1()
                        .min_w(px(0.))
                        .child(title("刷新与数据来源", p))
                        .child(muted_text(
                            "请先在游戏内打开一次「祈愿历史记录」页面；链接失效后重新打开一次即可。",
                            p,
                        )),
                ),
        )
        .child(
            h_flex()
                .gap(px(8.))
                .flex_wrap()
                .items_center()
                .child(
                    Button::new("gacha-webcache")
                        .label("从游戏内刷新")
                        .icon(IconName::RefreshCw)
                        .primary()
                        .disabled(self.gacha.refreshing || self.launch.game_info.is_none())
                        .on_click(move |_, _, cx| {
                            view_webcache.update(cx, |this, cx| this.refresh_webcache(cx));
                        }),
                )
                .child(
                    Button::new("gacha-stoken")
                        .label("使用米游社账号刷新")
                        .icon(IconName::UserRound)
                        .outline()
                        .disabled(self.gacha.refreshing || !stoken_ready)
                        .on_click(move |_, _, cx| {
                            view_stoken.update(cx, |this, cx| this.refresh_stoken(cx));
                        }),
                )
                .child(
                    Button::new("gacha-manual-toggle")
                        .label(if self.gacha.show_manual { "收起链接输入" } else { "手动填写链接" })
                        .icon(IconName::Link)
                        .outline()
                        .on_click(move |_, _, cx| {
                            view_manual_toggle.update(cx, |this, cx| {
                                this.gacha.show_manual = !this.gacha.show_manual;
                                cx.notify();
                            });
                        }),
                )
                .child(div().w(px(1.)).h(px(22.)).bg(p.border))
                .child(
                    Button::new("gacha-import-bottom")
                        .label("导入记录")
                        .icon(IconName::Download)
                        .outline()
                        .disabled(self.gacha.refreshing)
                        .on_click(move |_, _, cx| {
                            view_import.update(cx, |this, cx| this.import_uigf(cx));
                        }),
                )
                .child(
                    Button::new("gacha-export-bottom")
                        .label("导出记录")
                        .icon(IconName::Upload)
                        .outline()
                        .disabled(self.gacha.refreshing || self.gacha.archives.is_empty())
                        .on_click(move |_, _, cx| {
                            view_export.update(cx, |this, cx| this.export_uigf(cx));
                        }),
                )
                .child(div().w(px(1.)).h(px(22.)).bg(p.border))
                .child(
                    Button::new("gacha-agg")
                        .label(if self.gacha.aggressive { "刷新方式：完整刷新（较慢）" } else { "刷新方式：仅新增记录" })
                        .icon(IconName::SlidersHorizontal)
                        .ghost()
                        .on_click(move |_, _, cx| {
                            view_agg.update(cx, |this, cx| {
                                this.gacha.aggressive = !this.gacha.aggressive;
                                cx.notify();
                            });
                        }),
                ),
        )
        .when(self.gacha.show_manual, |el| {
            el.child(
                h_flex()
                    .w_full()
                    .gap(px(8.))
                    .items_center()
                    .p(px(8.))
                    .rounded(px(12.))
                    .bg(p.card_alt)
                    .border_1()
                    .border_color(p.border)
                    .child(div().flex_1().min_w(px(0.)).child(Input::new(&self.gacha.manual_input).w_full()))
                    .child(
                        Button::new("gacha-manual-refresh")
                            .label("开始刷新")
                            .primary()
                            .disabled(self.gacha.refreshing)
                            .on_click(move |_, _, cx| {
                                let url = view_manual_refresh.read(cx).gacha.manual_input.read(cx).value().to_string();
                                view_manual_refresh.update(cx, |this, cx| this.refresh_manual(url, cx));
                            }),
                    ),
            )
        })
        .when(!self.gacha.status.is_empty(), |el| {
            el.child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .bg(p.accent_soft)
                    .child(icon(IconName::Info, 13., p.accent_bright))
                    .child(div().text_size(px(12.)).text_color(p.accent_bright).child(self.gacha.status.clone())),
            )
        })
        .into_any_element()
    }
}
