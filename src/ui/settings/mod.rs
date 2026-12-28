use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex, Theme, ThemeMode};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::paths;
use crate::win::system;

use super::theme::{gradient, Palette};
use super::widgets::*;
use super::AppView;

pub(super) mod update;

impl AppView {
    fn select_data_dir(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_spawn(async { rfd::FileDialog::new().pick_folder() })
                .await;
            if let Some(path) = picked {
                let _ = this.update(cx, |this, cx| {
                    this.config.data_dir = path.to_string_lossy().into_owned();
                    this.save_config();
                    if let Err(error) = paths::ensure_data_dir(&path) {
                        this.notice = format!("创建数据目录失败: {error}");
                    } else {
                        this.gacha.selected_uid = None;
                        this.reload_gacha();
                        this.notice = format!("数据目录已切换为: {}", path.display());
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn reset_data_dir(&mut self) {
        self.config.data_dir.clear();
        self.save_config();
        self.gacha.selected_uid = None;
        let data_dir = self.data_dir();
        let _ = paths::ensure_data_dir(&data_dir);
        self.reload_gacha();
        self.notice = format!("数据目录已恢复默认: {}", data_dir.display());
    }

    pub(super) fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dark = self.config.theme != "light";
        self.config.theme = if dark {
            "light".to_owned()
        } else {
            "dark".to_owned()
        };
        self.save_config();
        Theme::change(
            if dark {
                ThemeMode::Light
            } else {
                ThemeMode::Dark
            },
            Some(window),
            cx,
        );
        cx.notify();
    }

    pub(super) fn render_settings(
        &self,
        view: &Entity<AppView>,
        p: Palette,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let data_dir = self.data_dir();
        let db_path = paths::database_path(&data_dir);
        let dark = self.config.theme != "light";
        let elevated = self.elevated;
        let view_theme = view.clone();
        let view_pick = view.clone();
        let view_reset = view.clone();
        let view_restart = view.clone();
        let dir_for_open = data_dir.clone();

        v_flex()
            .id("settings-scroll")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .p(px(24.))
            .gap(px(16.))
            .child(page_header(
                "偏好设置",
                "设置",
                "外观、权限、数据目录与应用信息",
                p,
                None,
            ))
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(860.))
                    .gap(px(16.))
                    .child(
                        card(p)
                            .child(title("外观", p))
                            .child(
                                setting_row(p)
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap(px(10.))
                                            .flex_1()
                                            .min_w(px(0.))
                                            .child(icon_tile(IconName::Palette, p.accent_soft, p.accent_bright, 32.))
                                            .child(
                                                v_flex()
                                                    .gap(px(2.))
                                                    .child(div().text_size(px(14.)).text_color(p.text).child("主题"))
                                                    .child(muted_text("深色 / 浅色主题", p)),
                                            ),
                                    )
                                    .child(
                                        Button::new("settings-theme")
                                            .label(if dark { "切换到浅色" } else { "切换到深色" })
                                            .icon(if dark { IconName::Sun } else { IconName::Moon })
                                            .outline()
                                            .on_click(move |_, window, cx| {
                                                view_theme.update(cx, |this, cx| this.toggle_theme(window, cx));
                                            }),
                                    ),
                            )
                            .child(
                                setting_row(p)
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap(px(10.))
                                            .flex_1()
                                            .min_w(px(0.))
                                            .child(icon_tile(IconName::Languages, p.accent_soft, p.accent_bright, 32.))
                                            .child(
                                                v_flex()
                                                    .gap(px(2.))
                                                    .child(div().text_size(px(14.)).text_color(p.text).child("语言"))
                                                    .child(muted_text("界面显示语言", p)),
                                            ),
                                    )
                                    .child(chip("简体中文", p.chip_bg, p.muted)),
                            ),
                    )
                    .child(
                        card(p)
                            .child(title("系统托盘", p))
                            .child(config_switch(
                                "settings-minimize-to-tray",
                                "关闭窗口时收进托盘",
                                "托盘右键菜单提供启动游戏、显示主页面、设置与退出",
                                self.config.minimize_to_tray,
                                view,
                                |config| &mut config.minimize_to_tray,
                                p,
                            )),
                    )
                    .child(
                        card(p)
                            .child(title("米游社签到", p))
                            .child(config_switch(
                                "settings-auto-sign-in",
                                "打开程序时自动签到",
                                "登录米游社账号后，打开程序会自动为所有已登录账号的国服角色签到",
                                self.config.auto_sign_in,
                                view,
                                |config| &mut config.auto_sign_in,
                                p,
                            )),
                    )
                    .child(
                        card(p)
                            .child(title("数据目录", p))
                            .child(
                                v_flex()
                                    .w_full()
                                    .gap(px(4.))
                                    .p(px(12.))
                                    .rounded(px(12.))
                                    .bg(p.input_bg)
                                    .border_1()
                                    .border_color(p.border)
                                    .child(div().text_size(px(11.)).text_color(p.faint).child("当前数据目录"))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .text_color(p.text)
                                            .child(data_dir.to_string_lossy().into_owned()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(p.muted)
                                            .child(format!("数据库: {}", db_path.display())),
                                    ),
                            )
                            .child(muted_text(
                                "若「文档\\CitlaliToolbox」存在则优先使用，否则使用 %LOCALAPPDATA%\\CitlaliToolbox。",
                                p,
                            ))
                            .child(
                                h_flex()
                                    .gap(px(8.))
                                    .flex_wrap()
                                    .child(
                                        Button::new("settings-pick-dir")
                                            .label("选择数据目录")
                                            .icon(IconName::FolderOpen)
                                            .outline()
                                            .on_click(move |_, _, cx| {
                                                view_pick.update(cx, |this, cx| this.select_data_dir(cx));
                                            }),
                                    )
                                    .child(
                                        Button::new("settings-open-dir")
                                            .label("打开数据目录")
                                            .icon(IconName::ExternalLink)
                                            .ghost()
                                            .on_click(move |_, _, _| {
                                                let dir = dir_for_open.to_string_lossy().into_owned();
                                                let _ = system::shell_open(&dir, "", "");
                                            }),
                                    )
                                    .child(
                                        Button::new("settings-reset-dir")
                                            .label("恢复默认目录")
                                            .icon(IconName::RotateCcw)
                                            .ghost()
                                            .on_click(move |_, _, cx| {
                                                view_reset.update(cx, |this, cx| {
                                                    this.reset_data_dir();
                                                    cx.notify();
                                                });
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        card(p)
                            .child(title("运行权限", p))
                            .child(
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
                                        IconName::Shield,
                                        if elevated { p.accent_soft } else { p.orange_soft },
                                        if elevated { p.accent_bright } else { p.orange },
                                        34.,
                                    ))
                                    .child(
                                        v_flex()
                                            .gap(px(2.))
                                            .flex_1()
                                            .min_w(px(0.))
                                            .child(
                                                h_flex()
                                                    .items_center()
                                                    .gap(px(8.))
                                                    .child(
                                                        div()
                                                            .text_size(px(14.))
                                                            .text_color(p.text)
                                                            .child("管理员权限"),
                                                    )
                                                    .child(chip(
                                                        if elevated { "已开启" } else { "未开启" },
                                                        if elevated { p.accent_soft } else { p.orange_soft },
                                                        if elevated { p.accent_bright } else { p.orange },
                                                    )),
                                            )
                                            .child(muted_text(
                                                if elevated {
                                                    "当前已以管理员身份运行，可直接启动游戏与使用增强功能。"
                                                } else {
                                                    "启动游戏和增强功能需要管理员权限。"
                                                },
                                                p,
                                            )),
                                    )
                                    .when(!elevated, |el| {
                                        el.child(
                                            Button::new("settings-restart-admin")
                                                .label("以管理员权限重启")
                                                .icon(IconName::RotateCcw)
                                                .primary()
                                                .on_click(move |_, _, cx| {
                                                    view_restart.update(cx, |this, cx| {
                                                        match system::restart_as_admin() {
                                                            Ok(()) => cx.quit(),
                                                            Err(error) => {
                                                                this.notice =
                                                                    format!("重启失败: {error}");
                                                                cx.notify();
                                                            }
                                                        }
                                                    });
                                                }),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        card(p)
                            .child(title("关于", p))
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .gap(px(12.))
                                    .p(px(12.))
                                    .rounded(px(12.))
                                    .bg(p.card_alt)
                                    .border_1()
                                    .border_color(p.border)
                                    .child(
                                        h_flex()
                                            .size(px(46.))
                                            .flex_shrink_0()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(14.))
                                            .bg(gradient(135., p.accent, p.pink))
                                            .child(icon(IconName::Sparkles, 23., p.on_accent)),
                                    )
                                    .child(
                                        v_flex()
                                            .gap(px(3.))
                                            .flex_1()
                                            .child(
                                                div()
                                                    .text_size(px(15.))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(p.text)
                                                    .child("茜特拉莉工具箱"),
                                            )
                                            .child(muted_text(
                                                "支持启动游戏、游戏增强与祈愿记录；数据保存在本地。",
                                                p,
                                            )),
                                    )
                                    .child(chip(
                                        format!("v{}", env!("CARGO_PKG_VERSION")),
                                        p.chip_bg,
                                        p.accent2,
                                    )),
                            )
                            .child(self.render_update_card(view, p)),
                    ),
            )
            .into_any_element()
    }
}
