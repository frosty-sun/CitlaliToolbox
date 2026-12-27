use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use crate::gacha::stats::CountItem;

use super::super::theme::Palette;
use super::super::widgets::*;
use super::super::AppView;

impl AppView {
    pub(super) fn render_gacha_items(&self, p: Palette) -> AnyElement {
        let stats = &self.gacha.statistics;
        let mut root = v_flex().w_full().gap(px(14.));
        root = root
            .child(render_counts_card(
                "五星角色",
                IconName::Star,
                &stats.orange_avatars,
                p,
                p.orange,
            ))
            .child(render_counts_card(
                "四星角色",
                IconName::Star,
                &stats.purple_avatars,
                p,
                p.purple,
            ))
            .child(render_counts_card(
                "五星武器",
                IconName::Swords,
                &stats.orange_weapons,
                p,
                p.orange,
            ))
            .child(render_counts_card(
                "四星武器",
                IconName::Swords,
                &stats.purple_weapons,
                p,
                p.purple,
            ))
            .child(render_counts_card(
                "三星武器",
                IconName::Swords,
                &stats.blue_weapons,
                p,
                p.blue,
            ));
        root.into_any_element()
    }
}

fn render_counts_card(
    title_text: &str,
    icon_name: IconName,
    items: &[CountItem],
    p: Palette,
    color: Rgba,
) -> AnyElement {
    let mut row = h_flex().gap(px(8.)).flex_wrap();
    if items.is_empty() {
        row = row.child(muted_text("暂无记录", p));
    }
    for item in items {
        row = row.child(
            h_flex()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .py(px(5.))
                .rounded(px(999.))
                .bg(p.card_alt)
                .border_1()
                .border_color(p.border)
                .child(div().size(px(5.)).rounded(px(999.)).bg(color))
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
                        .text_color(color)
                        .child(format!("×{}", item.count)),
                ),
        );
    }
    card(p)
        .child(
            h_flex()
                .items_center()
                .gap(px(8.))
                .child(icon_tile(icon_name, p.chip_bg, color, 28.))
                .child(title(title_text, p))
                .child(div().flex_1())
                .child(chip(format!("{} 种", items.len()), p.chip_bg, p.muted)),
        )
        .child(row)
        .into_any_element()
}
