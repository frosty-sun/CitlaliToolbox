use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::gacha::stats::HistoryWish;

use super::super::theme::Palette;
use super::super::widgets::*;
use super::super::AppView;

impl AppView {
    pub(super) fn render_gacha_history(&self, p: Palette) -> AnyElement {
        let stats = &self.gacha.statistics;
        let mut root = v_flex().w_full().gap(px(14.));
        if stats.history.is_empty() {
            root = root.child(
                card(p)
                    .items_center()
                    .gap(px(10.))
                    .py(px(26.))
                    .child(icon_tile(
                        IconName::Trophy,
                        p.accent_soft,
                        p.accent_bright,
                        44.,
                    ))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .child("暂无历史卡池记录"),
                    )
                    .child(muted_text("需要该 UID 拥有对应版本的祈愿数据。", p)),
            );
            return root.into_any_element();
        }
        for history in stats.history.iter().take(60) {
            root = root.child(render_history_card(history, p));
        }
        root.into_any_element()
    }
}

fn render_history_card(history: &HistoryWish, p: Palette) -> AnyElement {
    let mut up_row = h_flex().gap(px(8.)).flex_wrap();
    for item in &history.orange_up {
        up_row = up_row.child(
            h_flex()
                .items_center()
                .gap(px(6.))
                .px(px(9.))
                .py(px(4.))
                .rounded(px(999.))
                .bg(p.chip_bg)
                .border_1()
                .border_color(p.border)
                .child(div().size(px(5.)).rounded(px(999.)).bg(if item.count > 0 {
                    p.orange
                } else {
                    p.faint
                }))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(p.text)
                        .child(item.name.clone()),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if item.count > 0 { p.orange } else { p.muted })
                        .child(format!("×{}", item.count)),
                ),
        );
    }

    card(p)
        .child(
            h_flex()
                .w_full()
                .justify_between()
                .items_center()
                .gap(px(10.))
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(8.))
                        .min_w(px(0.))
                        .flex_1()
                        .child(chip(history.version.clone(), p.accent_soft, p.accent2))
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text)
                                .child(history.name.clone()),
                        ),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(8.))
                        .child(chip(
                            format!(
                                "{} ~ {}",
                                local_time(history.from, "%Y-%m-%d"),
                                local_time(history.to, "%Y-%m-%d")
                            ),
                            p.chip_bg,
                            p.muted,
                        ))
                        .child(chip(
                            format!("共 {} 抽", history.total_count),
                            p.chip_bg,
                            p.accent2,
                        )),
                ),
        )
        .when(!history.orange_up.is_empty(), |el| el.child(up_row))
        .into_any_element()
}
