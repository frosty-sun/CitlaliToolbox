use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::gacha::stats::WishSummary;

use super::super::theme::{gradient, Palette};
use super::super::widgets::*;
use super::super::AppView;

impl AppView {
    pub(super) fn render_gacha_overview(&self, p: Palette) -> AnyElement {
        let stats = &self.gacha.statistics;
        let mut root = v_flex().w_full().gap(px(16.));

        // 汇总条
        root = root.child(
            h_flex()
                .w_full()
                .gap(px(12.))
                .flex_wrap()
                .child(stat_tile(
                    IconName::Sparkles,
                    "总抽数",
                    format!("{}", stats.total_pulls),
                    p.accent_bright,
                    p,
                ))
                .child(stat_tile(
                    IconName::Star,
                    "五星",
                    format!("{}", stats.total_orange),
                    p.orange,
                    p,
                ))
                .child(stat_tile(
                    IconName::Star,
                    "四星",
                    format!("{}", stats.total_purple),
                    p.purple,
                    p,
                ))
                .child(stat_tile(
                    IconName::Gem,
                    "三星",
                    format!("{}", stats.total_blue),
                    p.blue,
                    p,
                )),
        );

        let cards = [
            &stats.avatar,
            &stats.weapon,
            &stats.standard,
            &stats.chronicled,
            &stats.novice,
        ];

        for summary in cards {
            if !summary.has_data() {
                continue;
            }
            root = root.child(self.render_wish_card(summary, p));
        }

        if !stats.avatar.has_data()
            && !stats.weapon.has_data()
            && !stats.standard.has_data()
            && !stats.chronicled.has_data()
            && !stats.novice.has_data()
        {
            root = root.child(card(p).child(muted_text(
                "该 UID 还没有可统计的祈愿物品（元数据可能无法匹配）。",
                p,
            )));
        }

        root.into_any_element()
    }

    fn render_wish_card(&self, summary: &WishSummary, p: Palette) -> AnyElement {
        let avg = if summary.avg_orange > 0.0 {
            format!("{:.1}", summary.avg_orange)
        } else {
            "—".to_owned()
        };
        let avg_up = if summary.avg_up_orange > 0.0 {
            format!("{:.1}", summary.avg_up_orange)
        } else {
            "—".to_owned()
        };

        let mut summaries = v_flex().w_full().gap(px(6.));
        for item in summary.summaries.iter().take(10) {
            summaries = summaries.child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(10.))
                    .bg(p.card_alt)
                    .border_1()
                    .border_color(p.border)
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().size(px(7.)).rounded(px(999.)).bg(if item.is_up {
                                p.orange
                            } else {
                                p.faint
                            }))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(p.text)
                                    .child(item.name.clone()),
                            )
                            .when(item.is_up, |el| {
                                el.child(chip("UP", p.orange_soft, p.orange))
                            }),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(10.))
                            .child(chip(
                                format!("第 {} 抽", item.last_pull),
                                if item.last_pull >= summary.guarantee_orange - 10 {
                                    p.orange_soft
                                } else {
                                    p.chip_bg
                                },
                                if item.last_pull >= summary.guarantee_orange - 10 {
                                    p.orange
                                } else {
                                    p.accent2
                                },
                            ))
                            .when(item.is_up && item.total_cycle_pull > 0, |el| {
                                el.child(muted_text(format!("周期 {}", item.total_cycle_pull), p))
                            })
                            .child(muted_text(local_time(item.time, "%Y-%m-%d %H:%M"), p)),
                    ),
            );
        }

        card(p)
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .child(title(summary.label.clone(), p))
                    .child(chip(summary.period(), p.card_alt, p.muted)),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap(px(22.))
                    .flex_wrap()
                    .p(px(12.))
                    .rounded(px(12.))
                    .bg(p.card_alt)
                    .border_1()
                    .border_color(p.border)
                    .child(stat_badge(
                        "总抽数",
                        format!("{}", summary.total),
                        p.text,
                        p,
                    ))
                    .child(stat_badge(
                        "五星",
                        format!(
                            "{} ({:.1}%)",
                            summary.orange,
                            summary.orange_percent * 100.0
                        ),
                        p.orange,
                        p,
                    ))
                    .child(stat_badge(
                        "四星",
                        format!(
                            "{} ({:.1}%)",
                            summary.purple,
                            summary.purple_percent * 100.0
                        ),
                        p.purple,
                        p,
                    ))
                    .child(stat_badge("平均五星", avg, p.accent2, p))
                    .child(stat_badge("平均 UP", avg_up, p.green, p))
                    .child(stat_badge(
                        "当前垫抽",
                        format!(
                            "{} / {} 保底",
                            summary.last_orange, summary.guarantee_orange
                        ),
                        if summary.last_orange >= summary.guarantee_orange - 10 {
                            p.orange
                        } else {
                            p.muted
                        },
                        p,
                    ))
                    .child(stat_badge(
                        "最小 / 最大五星",
                        format!("{} / {}", summary.min_orange, summary.max_orange),
                        p.muted,
                        p,
                    )),
            )
            .when(!summary.summaries.is_empty(), |el| {
                el.child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .pt(px(4.))
                        .child(
                            h_flex()
                                .items_center()
                                .gap(px(7.))
                                .child(icon(IconName::Star, 14., p.orange))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.text)
                                        .child("五星记录"),
                                ),
                        )
                        .child(chip(
                            format!("共 {} 条 · 最新在前", summary.summaries.len()),
                            p.chip_bg,
                            p.muted,
                        )),
                )
                .child(summaries)
            })
            .into_any_element()
    }
}

fn stat_badge(
    label: impl Into<SharedString>,
    value: String,
    color: Rgba,
    p: Palette,
) -> AnyElement {
    v_flex()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(11.))
                .text_color(p.faint)
                .child(label.into()),
        )
        .child(
            div()
                .text_size(px(17.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color)
                .child(value),
        )
        .into_any_element()
}

fn stat_tile(
    icon_name: IconName,
    label: &'static str,
    value: String,
    color: Rgba,
    p: Palette,
) -> AnyElement {
    h_flex()
        .flex_1()
        .min_w(px(170.))
        .items_center()
        .gap(px(12.))
        .p(px(16.))
        .rounded(px(16.))
        .bg(gradient(135., p.card, p.card_alt))
        .border_1()
        .border_color(p.border)
        .shadow(vec![
            BoxShadow::new(px(0.), px(6.), p.shadow.into()).blur_radius(px(18.))
        ])
        .child(icon_tile(icon_name, p.chip_bg, color, 38.))
        .child(
            v_flex()
                .gap(px(1.))
                .child(div().text_size(px(11.)).text_color(p.muted).child(label))
                .child(
                    div()
                        .text_size(px(22.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(color)
                        .child(value),
                ),
        )
        .into_any_element()
}
