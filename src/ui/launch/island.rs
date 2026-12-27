use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::Input;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{h_flex, v_flex, Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::config::LaunchSettings;

use super::super::theme::{gradient, Palette};
use super::super::widgets::*;
use super::super::AppView;
use super::HotkeyTarget;

impl AppView {
    pub(super) fn render_hotkey_control(
        &self,
        view: &Entity<AppView>,
        target: HotkeyTarget,
        value: i32,
        p: Palette,
    ) -> AnyElement {
        let recording = self.launch.recording_hotkey == Some(target);
        let label = vk_display_name(value);
        let view_start = view.clone();
        let view_clear = view.clone();
        let view_capture = view.clone();
        let capture_id = format!("island-{}-key-capture", target.id());
        let key_id = format!("island-{}-key", target.id());
        let clear_id = format!("island-{}-key-clear", target.id());

        let control = if recording {
            h_flex()
                .id(capture_id)
                .track_focus(&self.launch.hotkey_focus)
                .items_center()
                .justify_center()
                .min_w(px(72.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(8.))
                .bg(p.accent_soft)
                .border_1()
                .border_color(p.accent)
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.accent_bright)
                .child("请按键…")
                .on_key_down(move |event: &KeyDownEvent, _window, cx| {
                    let key = event.keystroke.key.clone();
                    let key_char = event.keystroke.key_char.clone();
                    view_capture.update(cx, |this, cx| {
                        if this.launch.recording_hotkey != Some(target) {
                            return;
                        }
                        if key.eq_ignore_ascii_case("escape") {
                            this.launch.recording_hotkey = None;
                            this.notice = format!("已取消{}设置", target.label());
                            cx.notify();
                            return;
                        }
                        if is_modifier_key(&key) {
                            return;
                        }
                        let Some(vk) = vk_from_gpui_key(&key, key_char.as_deref()) else {
                            this.notice = format!("无法识别该按键：{key}");
                            cx.notify();
                            return;
                        };
                        match target {
                            HotkeyTarget::Combine => {
                                this.config.launch.combine_menu_hotkey = vk as i32;
                            }
                            HotkeyTarget::ArtifactLock => {
                                this.config.launch.artifact_lock_hotkey = vk as i32;
                            }
                        }
                        this.launch.recording_hotkey = None;
                        this.save_config();
                        this.notice =
                            format!("{}已设置为 {}", target.label(), vk_display_name(vk as i32));
                        cx.notify();
                    });
                })
                .into_any_element()
        } else {
            h_flex()
                .id(key_id)
                .items_center()
                .justify_center()
                .min_w(px(72.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(8.))
                .bg(p.chip_bg)
                .border_1()
                .border_color(p.border)
                .cursor_pointer()
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if value == 0 { p.faint } else { p.accent2 })
                .hover(move |style| style.bg(p.card_hover).border_color(p.border_strong))
                .child(label)
                .on_click(move |_, window, cx| {
                    view_start.update(cx, |this, cx| {
                        this.launch.recording_hotkey = Some(target);
                        this.notice = "请按下要绑定的按键（Esc 取消）".to_owned();
                        let focus = this.launch.hotkey_focus.clone();
                        window.focus(&focus, cx);
                        cx.notify();
                    });
                })
                .into_any_element()
        };

        h_flex()
            .w_full()
            .justify_between()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(8.))
            .bg(p.card_alt)
            .border_1()
            .border_color(p.border)
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.text)
                    .child(target.label()),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap(px(4.))
                    .child(control)
                    .when(value != 0, |el| {
                        el.child(
                            Button::new(clear_id)
                                .label("×")
                                .outline()
                                .compact()
                                .disabled(recording)
                                .on_click(move |_, _, cx| {
                                    view_clear.update(cx, |this, cx| {
                                        match target {
                                            HotkeyTarget::Combine => {
                                                this.config.launch.combine_menu_hotkey = 0;
                                            }
                                            HotkeyTarget::ArtifactLock => {
                                                this.config.launch.artifact_lock_hotkey = 0;
                                            }
                                        }
                                        if this.launch.recording_hotkey == Some(target) {
                                            this.launch.recording_hotkey = None;
                                        }
                                        this.save_config();
                                        this.notice = format!("已清除{}", target.label());
                                        cx.notify();
                                    });
                                }),
                        )
                    }),
            )
            .into_any_element()
    }

    pub(super) fn render_launch_island(&self, view: &Entity<AppView>, p: Palette) -> AnyElement {
        let s = &self.config.launch;
        let view_enable = view.clone();

        let enable_card = card(p)
            .p(px(12.))
            .gap(px(0.))
            .bg(gradient(135., p.card, p.card_alt))
            .border_color(p.border_strong)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(10.))
                    .child(icon_tile(
                        IconName::Zap,
                        p.accent_soft,
                        p.accent_bright,
                        32.,
                    ))
                    .child(
                        v_flex()
                            .gap(px(1.))
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child("游戏增强"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(p.muted)
                                    .child("启动时启用视野、帧率、界面等增强选项"),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().text_size(px(12.)).text_color(p.muted).child("启用"))
                            .child(
                                Switch::new("island-enabled")
                                    .small()
                                    .checked(s.island_enabled)
                                    .on_click(move |value, _window, cx| {
                                        let value = *value;
                                        view_enable.update(cx, |this, cx| {
                                            this.config.launch.island_enabled = value;
                                            this.save_config();
                                            cx.notify();
                                        });
                                    }),
                            ),
                    ),
            );

        let col1 = v_flex()
            .flex_1()
            .min_w(px(0.))
            .gap(px(10.))
            .child(
                card(p)
                    .p(px(14.))
                    .gap(px(8.))
                    .child(title("渲染", p))
                    .child(
                        v_flex()
                            .w_full()
                            .gap(px(3.))
                            .child(compact_switch(
                                "island-fov",
                                "视野",
                                s.fov_enabled,
                                view,
                                |s| &mut s.fov_enabled,
                                p,
                            ))
                            .child(compact_stepper(
                                "island-fov-value",
                                "调整视野",
                                format!("{:.0}°", s.target_fov),
                                view,
                                step_fov,
                                p,
                            ))
                            .child(compact_switch(
                                "island-perspective",
                                "反角色虚化",
                                s.disable_player_perspective,
                                view,
                                |s| &mut s.disable_player_perspective,
                                p,
                            ))
                            .child(compact_switch(
                                "island-dive",
                                "移除水下马赛克",
                                s.disable_player_dive_mosaic,
                                view,
                                |s| &mut s.disable_player_dive_mosaic,
                                p,
                            ))
                            .child(compact_switch(
                                "island-fog",
                                "移除迷雾",
                                s.disable_fog,
                                view,
                                |s| &mut s.disable_fog,
                                p,
                            ))
                            .child(compact_switch(
                                "island-grass",
                                "隐藏草地",
                                s.hide_grass,
                                view,
                                |s| &mut s.hide_grass,
                                p,
                            ))
                            .child(compact_switch(
                                "island-damage",
                                "移除战斗伤害跳字",
                                s.disable_show_damage_text,
                                view,
                                |s| &mut s.disable_show_damage_text,
                                p,
                            ))
                            .child(compact_switch(
                                "island-camera-move",
                                "移除元素爆发镜头特写",
                                s.disable_event_camera_move,
                                view,
                                |s| &mut s.disable_event_camera_move,
                                p,
                            )),
                    ),
            )
            .child(
                card(p)
                    .p(px(14.))
                    .gap(px(8.))
                    .child(title("帧率", p))
                    .child(
                        v_flex()
                            .w_full()
                            .gap(px(3.))
                            .child(compact_switch(
                                "island-fps",
                                "帧率",
                                s.fps_enabled,
                                view,
                                |s| &mut s.fps_enabled,
                                p,
                            ))
                            .child(compact_stepper(
                                "island-fps-value",
                                "目标帧率",
                                format!("{} FPS", s.target_fps),
                                view,
                                step_fps,
                                p,
                            ))
                            .child(compact_switch(
                                "island-bg-fps",
                                "后台限帧",
                                s.background_fps_enabled,
                                view,
                                |s| &mut s.background_fps_enabled,
                                p,
                            ))
                            .child(compact_stepper(
                                "island-bg-fps-value",
                                "后台目标帧率",
                                format!("{} FPS", s.background_fps),
                                view,
                                step_bg_fps,
                                p,
                            )),
                    ),
            );

        let col2 = v_flex().flex_1().min_w(px(0.)).gap(px(10.)).child(
            card(p)
                .p(px(14.))
                .gap(px(8.))
                .child(title("行为", p))
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(3.))
                        .child(compact_switch(
                            "island-quest",
                            "关闭地图横幅",
                            s.hide_quest_banner,
                            view,
                            |s| &mut s.hide_quest_banner,
                            p,
                        ))
                        .child(compact_switch(
                            "island-paimon",
                            "显示派蒙",
                            s.display_paimon,
                            view,
                            |s| &mut s.display_paimon,
                            p,
                        ))
                        .child(compact_switch(
                            "island-player-info",
                            "隐藏玩家信息",
                            s.hide_player_info,
                            view,
                            |s| &mut s.hide_player_info,
                            p,
                        ))
                        .child(compact_switch(
                            "island-fast-skip",
                            "移除对话跳过冷却",
                            s.fast_skip_talk,
                            view,
                            |s| &mut s.fast_skip_talk,
                            p,
                        ))
                        .child(compact_switch(
                            "island-team-progress",
                            "移除队伍配置进度条",
                            s.remove_open_team_progress,
                            view,
                            |s| &mut s.remove_open_team_progress,
                            p,
                        ))
                        .child(compact_switch(
                            "island-clock-speed",
                            "移除调整时间动画",
                            s.enable_in_level_clock_page_speed_up,
                            view,
                            |s| &mut s.enable_in_level_clock_page_speed_up,
                            p,
                        ))
                        .child(compact_switch(
                            "island-gamepad",
                            "手柄热切换",
                            s.gamepad_hot_switch_enabled,
                            view,
                            |s| &mut s.gamepad_hot_switch_enabled,
                            p,
                        ))
                        .child(compact_switch(
                            "island-combine",
                            "重定向合成",
                            s.redirect_combine_entry,
                            view,
                            |s| &mut s.redirect_combine_entry,
                            p,
                        ))
                        .child(self.render_hotkey_control(
                            view,
                            HotkeyTarget::Combine,
                            s.combine_menu_hotkey,
                            p,
                        ))
                        .child(self.render_hotkey_control(
                            view,
                            HotkeyTarget::ArtifactLock,
                            s.artifact_lock_hotkey,
                            p,
                        ))
                        .child(compact_switch(
                            "island-catherine",
                            "凯瑟琳重定向",
                            s.redirect_catherine,
                            view,
                            |s| &mut s.redirect_catherine,
                            p,
                        ))
                        .child(compact_switch(
                            "island-weakmap",
                            "允许在秘境中打开地图",
                            s.weak_map_check,
                            view,
                            |s| &mut s.weak_map_check,
                            p,
                        ))
                        .child(compact_switch(
                            "island-legacy-paimon",
                            "旧版派蒙菜单",
                            s.legacy_paimon_menu,
                            view,
                            |s| &mut s.legacy_paimon_menu,
                            p,
                        ))
                        .child(compact_switch(
                            "island-debug",
                            "调试模式",
                            s.debug_mode,
                            view,
                            |s| &mut s.debug_mode,
                            p,
                        )),
                ),
        );

        let preset = s.autopickup_preset.clamp(1, 3);
        let preset_input = match preset {
            2 => &self.launch.autopickup_input2,
            3 => &self.launch.autopickup_input3,
            _ => &self.launch.autopickup_input1,
        };
        let preset_tab = |target: i32| -> AnyElement {
            let active = preset == target;
            let view_btn = view.clone();
            h_flex()
                .id(("autopickup-preset", target as usize))
                .px(px(7.))
                .py(px(2.))
                .rounded(px(7.))
                .cursor_pointer()
                .text_size(px(11.))
                .when(active, |el| {
                    el.bg(p.accent_soft)
                        .border_1()
                        .border_color(p.accent)
                        .text_color(p.accent_bright)
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .when(!active, |el| {
                    el.bg(p.card_alt)
                        .border_1()
                        .border_color(p.border)
                        .text_color(p.muted)
                })
                .hover(move |style| style.border_color(p.border_strong).text_color(p.text))
                .child(format!("{target}"))
                .on_click(move |_, _, cx| {
                    view_btn.update(cx, |this, cx| {
                        this.config.launch.autopickup_preset = target;
                        this.save_config();
                        cx.notify();
                    });
                })
                .into_any_element()
        };

        let col3 = v_flex()
            .flex_1()
            .min_w(px(0.))
            .gap(px(10.))
            .child(
                card(p)
                    .p(px(14.))
                    .gap(px(8.))
                    .child(title("副本奖励", p))
                    .child(
                        v_flex()
                            .w_full()
                            .gap(px(3.))
                            .child(compact_switch(
                                "island-resin-original",
                                "使用原粹树脂领取奖励",
                                s.resin_original,
                                view,
                                |s| &mut s.resin_original,
                                p,
                            ))
                            .child(compact_switch(
                                "island-resin-primogem",
                                "使用原石领取奖励",
                                s.resin_primogem,
                                view,
                                |s| &mut s.resin_primogem,
                                p,
                            ))
                            .child(compact_switch(
                                "island-resin-fragile",
                                "使用脆弱树脂领取奖励",
                                s.resin_fragile,
                                view,
                                |s| &mut s.resin_fragile,
                                p,
                            ))
                            .child(compact_switch(
                                "island-resin-transient",
                                "使用须臾树脂领取奖励",
                                s.resin_transient,
                                view,
                                |s| &mut s.resin_transient,
                                p,
                            ))
                            .child(compact_switch(
                                "island-resin-condensed",
                                "使用浓缩树脂领取奖励",
                                s.resin_condensed,
                                view,
                                |s| &mut s.resin_condensed,
                                p,
                            )),
                    ),
            )
            .child(
                card(p)
                    .p(px(14.))
                    .gap(px(7.))
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .gap(px(6.))
                            .flex_wrap()
                            .child(title("自动拾取", p))
                            .child(chip("第三方 · 花生", p.chip_bg, p.muted)),
                    )
                    .child(compact_switch(
                        "autopickup-enabled",
                        "启用自动拾取",
                        s.autopickup_enabled,
                        view,
                        |s| &mut s.autopickup_enabled,
                        p,
                    ))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(4.))
                            .child(div().flex_1().min_w(px(0.)).child(compact_switch(
                                "autopickup-star1",
                                "1星掉落物",
                                s.autopickup_star1,
                                view,
                                |s| &mut s.autopickup_star1,
                                p,
                            )))
                            .child(div().flex_1().min_w(px(0.)).child(compact_switch(
                                "autopickup-star2",
                                "2星掉落物",
                                s.autopickup_star2,
                                view,
                                |s| &mut s.autopickup_star2,
                                p,
                            ))),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(4.))
                            .child(div().flex_1().min_w(px(0.)).child(compact_switch(
                                "autopickup-star3",
                                "3星掉落物",
                                s.autopickup_star3,
                                view,
                                |s| &mut s.autopickup_star3,
                                p,
                            )))
                            .child(div().flex_1().min_w(px(0.)).child(compact_switch(
                                "autopickup-star4",
                                "4星掉落物",
                                s.autopickup_star4,
                                view,
                                |s| &mut s.autopickup_star4,
                                p,
                            ))),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(4.))
                            .child(div().flex_1().min_w(px(0.)).child(compact_switch(
                                "autopickup-artifact",
                                "圣遗物",
                                s.autopickup_artifact,
                                view,
                                |s| &mut s.autopickup_artifact,
                                p,
                            )))
                            .child(div().flex_1().min_w(px(0.)).child(compact_switch(
                                "autopickup-collectible",
                                "采集物品",
                                s.autopickup_collectible,
                                view,
                                |s| &mut s.autopickup_collectible,
                                p,
                            ))),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(p.muted)
                                    .child("黑名单预设"),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(preset_tab(1))
                                    .child(preset_tab(2))
                                    .child(preset_tab(3)),
                            ),
                    )
                    .child(Input::new(preset_input).w_full())
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(p.faint)
                            .child("物品名用空格分隔，留空不拦截；第三方插件，风险自负"),
                    ),
            );

        v_flex()
            .w_full()
            .gap(px(12.))
            .child(enable_card)
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap(px(12.))
                    .child(col1)
                    .child(col2)
                    .child(col3),
            )
            .child({
                let view_cd = view.clone();
                card(p)
                    .p(px(12.))
                    .gap(px(7.))
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .gap(px(8.))
                            .flex_wrap()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(title("显示全队技能CD", p))
                                    .child(chip("第三方 · 风间千雪", p.chip_bg, p.muted)),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div().text_size(px(11.)).text_color(p.muted).child("启用"),
                                    )
                                    .child(
                                        Switch::new("skill-cd-enabled")
                                            .small()
                                            .checked(s.skill_cd_enabled)
                                            .on_click(move |value, _window, cx| {
                                                let value = *value;
                                                view_cd.update(cx, |this, cx| {
                                                    this.config.launch.skill_cd_enabled = value;
                                                    this.save_config();
                                                    cx.notify();
                                                });
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(6.))
                            .flex_wrap()
                            .child(div().min_w(px(150.)).flex_1().child(compact_switch(
                                "skill-cd-skill",
                                "显示元素战技CD",
                                s.skill_cd_skill,
                                view,
                                |s| &mut s.skill_cd_skill,
                                p,
                            )))
                            .child(div().min_w(px(150.)).flex_1().child(compact_switch(
                                "skill-cd-burst",
                                "显示元素爆发CD",
                                s.skill_cd_burst,
                                view,
                                |s| &mut s.skill_cd_burst,
                                p,
                            )))
                            .child(div().min_w(px(150.)).flex_1().child(compact_switch(
                                "skill-cd-charge",
                                "显示战技充能次数",
                                s.skill_cd_charge,
                                view,
                                |s| &mut s.skill_cd_charge,
                                p,
                            )))
                            .child(div().min_w(px(150.)).flex_1().child(compact_switch(
                                "skill-cd-energy",
                                "显示元素爆发充能",
                                s.skill_cd_energy,
                                view,
                                |s| &mut s.skill_cd_energy,
                                p,
                            )))
                            .child(div().min_w(px(150.)).flex_1().child(compact_switch(
                                "skill-cd-always-icon",
                                "始终显示元素爆发图标",
                                s.skill_cd_always_icon,
                                view,
                                |s| &mut s.skill_cd_always_icon,
                                p,
                            ))),
                    )
            })
            .into_any_element()
    }
}

fn is_modifier_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "control"
            | "ctrl"
            | "shift"
            | "alt"
            | "menu"
            | "super"
            | "win"
            | "logo"
            | "command"
            | "cmd"
            | "fn"
    )
}

/// 将 GPUI 的按键名转换为 Windows 虚拟键码（与 `VIRTUAL_KEY` 一致）。
fn vk_from_gpui_key(key: &str, key_char: Option<&str>) -> Option<u16> {
    let lower = key.to_ascii_lowercase();
    if lower.len() == 1 {
        let ch = lower.chars().next()?;
        if ch.is_ascii_alphabetic() {
            return Some(0x41 + (ch as u16 - b'a' as u16));
        }
        if ch.is_ascii_digit() {
            return Some(0x30 + (ch as u16 - b'0' as u16));
        }
    }
    if let Some(rest) = lower.strip_prefix('f') {
        if let Ok(number) = rest.parse::<u16>() {
            if (1..=24).contains(&number) {
                return Some(0x70 + number - 1);
            }
        }
    }
    let vk = match lower.as_str() {
        "space" => 0x20,
        "backspace" => 0x08,
        "tab" => 0x09,
        "enter" => 0x0D,
        "capslock" => 0x14,
        "escape" => 0x1B,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "end" => 0x23,
        "home" => 0x24,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "printscreen" | "print" => 0x2C,
        "insert" => 0x2D,
        "delete" => 0x2E,
        "pause" => 0x13,
        "scrolllock" => 0x91,
        "numlock" => 0x90,
        "numpadadd" | "add" => 0x6B,
        "numpadsubtract" | "subtract" => 0x6D,
        "numpadmultiply" | "multiply" => 0x6A,
        "numpaddivide" | "divide" => 0x6F,
        "numpaddecimal" | "decimal" => 0x6E,
        "numpadenter" => 0x0D,
        "`" | "~" => 0xC0,
        "-" | "_" => 0xBD,
        "=" | "+" => 0xBB,
        "[" | "{" => 0xDB,
        "]" | "}" => 0xDD,
        "\\" | "|" => 0xDC,
        ";" | ":" => 0xBA,
        "'" | "\"" => 0xDE,
        "," | "<" => 0xBC,
        "." | ">" => 0xBE,
        "/" | "?" => 0xBF,
        "!" => 0x31,
        "@" => 0x32,
        "#" => 0x33,
        "$" => 0x34,
        "%" => 0x35,
        "^" => 0x36,
        "&" => 0x37,
        "*" => 0x38,
        "(" => 0x39,
        ")" => 0x30,
        _ => {
            if let Some(rest) = lower.strip_prefix("numpad") {
                if let Ok(number) = rest.parse::<u16>() {
                    if number <= 9 {
                        return Some(0x60 + number);
                    }
                }
            }
            if let Some(ch) = key_char.and_then(|text| text.chars().next()) {
                if ch.is_ascii_alphabetic() || ch.is_ascii_digit() || ch.is_ascii_punctuation() {
                    let mapped = ch.to_ascii_lowercase().to_string();
                    if mapped != lower {
                        return vk_from_gpui_key(&mapped, None);
                    }
                }
            }
            return None;
        }
    };
    Some(vk)
}

fn vk_display_name(vk: i32) -> String {
    match vk {
        0 => "未设置".to_owned(),
        0x08 => "Backspace".to_owned(),
        0x09 => "Tab".to_owned(),
        0x0D => "Enter".to_owned(),
        0x10 => "Shift".to_owned(),
        0x11 => "Ctrl".to_owned(),
        0x12 => "Alt".to_owned(),
        0x13 => "Pause".to_owned(),
        0x14 => "Caps Lock".to_owned(),
        0x1B => "Esc".to_owned(),
        0x20 => "Space".to_owned(),
        0x21 => "Page Up".to_owned(),
        0x22 => "Page Down".to_owned(),
        0x23 => "End".to_owned(),
        0x24 => "Home".to_owned(),
        0x25 => "Left".to_owned(),
        0x26 => "Up".to_owned(),
        0x27 => "Right".to_owned(),
        0x28 => "Down".to_owned(),
        0x2C => "Print Screen".to_owned(),
        0x2D => "Insert".to_owned(),
        0x2E => "Delete".to_owned(),
        0x30..=0x39 => ((b'0' + (vk - 0x30) as u8) as char).to_string(),
        0x41..=0x5A => ((b'A' + (vk - 0x41) as u8) as char).to_string(),
        0x60..=0x69 => format!("Num {}", vk - 0x60),
        0x6A => "Num *".to_owned(),
        0x6B => "Num +".to_owned(),
        0x6D => "Num -".to_owned(),
        0x6E => "Num .".to_owned(),
        0x6F => "Num /".to_owned(),
        0x70..=0x87 => format!("F{}", vk - 0x70 + 1),
        0x90 => "Num Lock".to_owned(),
        0x91 => "Scroll Lock".to_owned(),
        0xBA => ";".to_owned(),
        0xBB => "=".to_owned(),
        0xBC => ",".to_owned(),
        0xBD => "-".to_owned(),
        0xBE => ".".to_owned(),
        0xBF => "/".to_owned(),
        0xC0 => "`".to_owned(),
        0xDB => "[".to_owned(),
        0xDC => "\\".to_owned(),
        0xDD => "]".to_owned(),
        0xDE => "'".to_owned(),
        other => format!("VK 0x{other:02X}"),
    }
}

fn step_fov(settings: &mut LaunchSettings, delta: i32) {
    settings.target_fov = (settings.target_fov + delta as f32 * 5.0).clamp(20.0, 120.0);
}
fn step_fps(settings: &mut LaunchSettings, delta: i32) {
    settings.target_fps = (settings.target_fps + delta * 5).clamp(1, 1000);
}
fn step_bg_fps(settings: &mut LaunchSettings, delta: i32) {
    settings.background_fps = (settings.background_fps + delta).clamp(1, 120);
}
