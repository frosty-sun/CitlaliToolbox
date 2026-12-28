use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex, Disableable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::config::HostedUser;
use crate::hoyolab;

use super::theme::Palette;
use super::widgets::*;
use super::{AppView, Page};

#[derive(Clone)]
pub(super) struct SignInfoUi {
    key: String,
    is_sign: bool,
    total_sign_day: i32,
    today: String,
    missed: i32,
    reward: Option<String>,
}

fn server_day(region: &str) -> String {
    chrono::Utc::now()
        .with_timezone(&crate::gacha::metadata::region_fixed_offset(region))
        .format("%Y-%m-%d")
        .to_string()
}

fn sign_state_key(mid: &str, role: &crate::config::GameRole) -> String {
    format!("{}:{}:{}", mid, role.game_uid, role.region)
}

fn build_sign_info(
    key: String,
    info: &hoyolab::SignInfo,
    rewards: &[hoyolab::SignRewardItem],
) -> SignInfoUi {
    let day = info
        .today
        .rsplit('-')
        .next()
        .and_then(|part| part.parse::<usize>().ok())
        .unwrap_or(0);
    let reward = if day >= 1 {
        rewards.get(day - 1).map(|item| {
            if item.count > 1 {
                format!("{} ×{}", item.name, item.count)
            } else {
                item.name.clone()
            }
        })
    } else {
        None
    };
    SignInfoUi {
        key,
        is_sign: info.is_sign,
        total_sign_day: info.total_sign_day,
        today: info.today.clone(),
        missed: info.sign_cnt_missed,
        reward,
    }
}

#[derive(Default)]
pub(super) struct SignState {
    pub(super) info: Option<SignInfoUi>,
    pub(super) info_key: String,
    pub(super) status: String,
    pub(super) busy: bool,
}

impl AppView {
    pub(super) fn load_sign_info(&mut self, cx: &mut Context<Self>) {
        let Some(user) = self.config.selected_user().cloned() else {
            self.sign.info = None;
            self.sign.info_key.clear();
            self.sign.status.clear();
            return;
        };
        let Some(role) = self.config.selected_role().cloned() else {
            self.sign.info = None;
            self.sign.info_key.clear();
            self.sign.status = "所选账号下没有原神角色".to_owned();
            return;
        };
        let key = format!("{}:{}", user.mid, role.game_uid);
        self.sign.info_key = key.clone();
        self.sign.info = None;
        if role.is_oversea() {
            self.sign.status = "暂不支持国际服米游社签到".to_owned();
            return;
        }
        self.sign.busy = true;
        self.sign.status = "正在查询签到状态…".to_owned();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let bg_user = user.clone();
            let bg_role = role.clone();
            let result = cx
                .background_spawn(async move {
                    let token = hoyolab::ensure_cookie_token(&bg_user)?;
                    let mut signed_user = bg_user.clone();
                    signed_user.cookie_token = token.clone();
                    let info = hoyolab::sign_in_info(&signed_user, &bg_role)?;
                    let rewards = hoyolab::sign_in_rewards(&signed_user).unwrap_or_default();
                    Ok::<(String, hoyolab::SignInfo, Vec<hoyolab::SignRewardItem>), anyhow::Error>(
                        (token, info, rewards),
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.sign.info_key != key {
                    return;
                }
                this.sign.busy = false;
                match result {
                    Ok((token, info, rewards)) => {
                        if let Some(user) = this
                            .config
                            .users
                            .iter_mut()
                            .find(|item| item.mid == user.mid)
                        {
                            if !token.is_empty() && user.cookie_token != token {
                                user.cookie_token = token;
                                this.save_config();
                            }
                        }
                        let ui_info = build_sign_info(key.clone(), &info, &rewards);
                        this.sign.status = if info.is_sign {
                            format!("今日已签到 · 本月累计 {} 天", info.total_sign_day)
                        } else {
                            format!("今日未签到 · 本月累计 {} 天", info.total_sign_day)
                        };
                        this.sign.info = Some(ui_info);
                        if info.is_sign {
                            let state_key = sign_state_key(&user.mid, &role);
                            let value = format!("{}:{}", role.region, info.today);
                            this.config
                                .sign_in_completed
                                .insert(state_key.clone(), value);
                            this.config.sign_in_last_failure.remove(&state_key);
                            this.save_config();
                        }
                    }
                    Err(error) => {
                        this.sign.status = format!("查询签到状态失败: {error}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn do_sign_in(&mut self, cx: &mut Context<Self>) {
        if self.sign.busy {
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
            self.notice = "暂不支持国际服米游社签到".to_owned();
            cx.notify();
            return;
        }
        let key = format!("{}:{}", user.mid, role.game_uid);
        self.sign.busy = true;
        self.sign.status = "正在签到…".to_owned();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let bg_user = user.clone();
            let bg_role = role.clone();
            let result = cx
                .background_spawn(async move {
                    let token = hoyolab::ensure_cookie_token(&bg_user)?;
                    let mut signed_user = bg_user.clone();
                    signed_user.cookie_token = token.clone();
                    let outcome = hoyolab::sign_in(&signed_user, &bg_role)?;
                    let info = hoyolab::sign_in_info(&signed_user, &bg_role)?;
                    let rewards = hoyolab::sign_in_rewards(&signed_user).unwrap_or_default();
                    Ok::<
                        (
                            String,
                            hoyolab::SignInOutcome,
                            hoyolab::SignInfo,
                            Vec<hoyolab::SignRewardItem>,
                        ),
                        anyhow::Error,
                    >((token, outcome, info, rewards))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.sign.info_key != key {
                    return;
                }
                this.sign.busy = false;
                match result {
                    Ok((token, outcome, info, rewards)) => {
                        if let Some(user) = this
                            .config
                            .users
                            .iter_mut()
                            .find(|item| item.mid == user.mid)
                        {
                            if !token.is_empty() && user.cookie_token != token {
                                user.cookie_token = token;
                            }
                        }
                        let ui_info = build_sign_info(key.clone(), &info, &rewards);
                        let prefix = match outcome {
                            hoyolab::SignInOutcome::Signed => "签到成功",
                            hoyolab::SignInOutcome::AlreadySigned => "今日已签到",
                        };
                        this.sign.status =
                            format!("{prefix} · 本月累计 {} 天", info.total_sign_day);
                        this.notice = this.sign.status.clone();
                        this.sign.info = Some(ui_info);
                        let state_key = sign_state_key(&user.mid, &role);
                        let value = format!("{}:{}", role.region, info.today);
                        this.config
                            .sign_in_completed
                            .insert(state_key.clone(), value);
                        this.config.sign_in_last_failure.remove(&state_key);
                        this.save_config();
                    }
                    Err(error) => {
                        this.sign.status = format!("签到失败: {error}");
                        this.notice = this.sign.status.clone();
                        let state_key = sign_state_key(&user.mid, &role);
                        this.config
                            .sign_in_last_failure
                            .insert(state_key, chrono::Utc::now().timestamp());
                        this.save_config();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 打开程序或登录账号后，自动为所有已登录账号的国服角色签到。
    pub(super) fn auto_sign_in(&mut self, cx: &mut Context<Self>) {
        if !self.config.auto_sign_in || self.config.users.is_empty() {
            return;
        }
        let mut jobs: Vec<(HostedUser, crate::config::GameRole)> = Vec::new();
        for user in &self.config.users {
            for role in &user.roles {
                if role.is_oversea() {
                    continue;
                }
                let state_key = sign_state_key(&user.mid, role);
                let today = server_day(&role.region);
                let completed = self
                    .config
                    .sign_in_completed
                    .get(&state_key)
                    .map(|value| value == &format!("{}:{}", role.region, today))
                    .unwrap_or(false);
                if completed {
                    continue;
                }
                if let Some(timestamp) = self.config.sign_in_last_failure.get(&state_key) {
                    if chrono::Utc::now().timestamp() - *timestamp < 600 {
                        continue;
                    }
                }
                jobs.push((user.clone(), role.clone()));
            }
        }
        if jobs.is_empty() {
            return;
        }

        self.sign.busy = true;
        self.sign.status = format!("正在自动签到（{} 个角色）…", jobs.len());
        cx.notify();

        cx.spawn(async move |this, cx| {
            let results = cx
                .background_spawn(async move {
                    let mut results = Vec::new();
                    for (user, role) in jobs {
                        let outcome = (|| -> anyhow::Result<(String, hoyolab::SignInOutcome)> {
                            let token = hoyolab::ensure_cookie_token(&user)?;
                            let mut signed_user = user.clone();
                            signed_user.cookie_token = token.clone();
                            let outcome = hoyolab::sign_in(&signed_user, &role)?;
                            Ok((token, outcome))
                        })();
                        results.push((user.mid.clone(), role, outcome));
                    }
                    results
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let mut signed = 0usize;
                let mut already = 0usize;
                let mut failed = 0usize;
                let mut last_error = String::new();
                for (mid, role, result) in results {
                    let state_key = sign_state_key(&mid, &role);
                    match result {
                        Ok((token, outcome)) => {
                            if let Some(user) =
                                this.config.users.iter_mut().find(|item| item.mid == mid)
                            {
                                if !token.is_empty() {
                                    user.cookie_token = token;
                                }
                            }
                            let today = server_day(&role.region);
                            this.config
                                .sign_in_completed
                                .insert(state_key.clone(), format!("{}:{}", role.region, today));
                            this.config.sign_in_last_failure.remove(&state_key);
                            match outcome {
                                hoyolab::SignInOutcome::Signed => signed += 1,
                                hoyolab::SignInOutcome::AlreadySigned => already += 1,
                            }
                        }
                        Err(error) => {
                            failed += 1;
                            last_error = format!("{error}");
                            this.config
                                .sign_in_last_failure
                                .insert(state_key, chrono::Utc::now().timestamp());
                        }
                    }
                }
                let mut parts = Vec::new();
                if signed > 0 {
                    parts.push(format!("成功 {signed}"));
                }
                if already > 0 {
                    parts.push(format!("已签到 {already}"));
                }
                if failed > 0 {
                    parts.push(format!("失败 {failed}"));
                }
                let summary = format!("自动签到完成：{}", parts.join(" · "));
                this.sign.status = if failed > 0 && !last_error.is_empty() {
                    format!("{summary}（{last_error}）")
                } else {
                    summary.clone()
                };
                this.notice = summary;
                this.sign.busy = false;
                this.save_config();
                if this.page == Page::Gacha {
                    this.load_sign_info(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_sign_box(&self, view: &Entity<AppView>, p: Palette) -> Option<AnyElement> {
        let (user, role) = (self.config.selected_user()?, self.config.selected_role()?);
        let key = format!("{}:{}", user.mid, role.game_uid);
        let info = self
            .sign
            .info
            .as_ref()
            .filter(|info| info.key == key)
            .cloned();
        let signed = info.as_ref().map(|info| info.is_sign).unwrap_or(false);
        let detail = if role.is_oversea() {
            "暂不支持国际服米游社签到".to_owned()
        } else if let Some(info) = &info {
            format!(
                "{} · 本月累计 {} 天{}",
                if info.is_sign {
                    "今日已签到"
                } else {
                    "今日未签到"
                },
                info.total_sign_day,
                if info.missed > 0 {
                    format!(" · 漏签 {} 天", info.missed)
                } else {
                    String::new()
                }
            )
        } else {
            "登录后每天自动签到，也可手动立即签到。".to_owned()
        };
        let view_sign = view.clone();
        let mut sign_box = v_flex()
            .w_full()
            .gap(px(4.))
            .p(px(12.))
            .rounded(px(12.))
            .bg(p.card_alt)
            .border_1()
            .border_color(p.border)
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap(px(10.))
                    .flex_wrap()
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
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text)
                                            .child("米游社签到"),
                                    )
                                    .child(chip(
                                        if signed { "已签到" } else { "未签到" },
                                        if signed { p.accent_soft } else { p.orange_soft },
                                        if signed { p.accent_bright } else { p.orange },
                                    )),
                            )
                            .child(div().text_size(px(11.5)).text_color(p.muted).child(detail)),
                    )
                    .child(
                        Button::new("account-sign-in")
                            .label(if signed {
                                "今日已签到"
                            } else {
                                "立即签到"
                            })
                            .icon(IconName::CircleCheck)
                            .primary()
                            .compact()
                            .disabled(self.sign.busy || role.is_oversea() || signed)
                            .on_click(move |_, _, cx| {
                                view_sign.update(cx, |this, cx| this.do_sign_in(cx));
                            }),
                    ),
            );
        if let Some(reward) = info.as_ref().and_then(|info| info.reward.clone()) {
            sign_box = sign_box.child(
                div()
                    .text_size(px(11.5))
                    .text_color(p.accent2)
                    .child(format!("今日奖励：{reward}")),
            );
        }
        if !self.sign.status.is_empty() {
            sign_box = sign_box.child(
                div()
                    .text_size(px(11.))
                    .text_color(p.faint)
                    .child(self.sign.status.clone()),
            );
        }
        Some(sign_box.into_any_element())
    }
}

impl AppView {
    /// 主页上的紧凑签到卡片。
    pub(super) fn render_home_sign_card(&self, view: &Entity<AppView>, p: Palette) -> AnyElement {
        let user = self.config.selected_user();
        let role = self.config.selected_role();
        let key = match (user, role) {
            (Some(user), Some(role)) => Some(format!("{}:{}", user.mid, role.game_uid)),
            _ => None,
        };
        let info = self
            .sign
            .info
            .as_ref()
            .filter(|info| key.as_deref() == Some(info.key.as_str()));
        let completed_today = match (user, role) {
            (Some(user), Some(role)) => {
                let state_key = sign_state_key(&user.mid, role);
                let today = server_day(&role.region);
                self.config
                    .sign_in_completed
                    .get(&state_key)
                    .map(|value| value == &format!("{}:{}", role.region, today))
                    .unwrap_or(false)
            }
            _ => false,
        };
        let signed = info
            .map(|info| info.is_sign)
            .unwrap_or(completed_today);
        let can_sign = user.is_some()
            && role.map(|role| !role.is_oversea()).unwrap_or(false)
            && !signed
            && !self.sign.busy;
        let detail = if user.is_none() {
            "请先登录米游社账号".to_owned()
        } else if role.is_none() {
            "所选账号下没有原神角色".to_owned()
        } else if role.map(|role| role.is_oversea()).unwrap_or(false) {
            "暂不支持国际服签到".to_owned()
        } else if let Some(info) = info {
            format!(
                "{} · 本月累计 {} 天{}",
                if info.is_sign {
                    "今日已签到"
                } else {
                    "今日未签到"
                },
                info.total_sign_day,
                if info.missed > 0 {
                    format!(" · 漏签 {} 天", info.missed)
                } else {
                    String::new()
                }
            )
        } else if completed_today {
            "今日已签到".to_owned()
        } else if !self.sign.status.is_empty() {
            self.sign.status.clone()
        } else {
            "登录后每天自动签到，也可手动立即签到。".to_owned()
        };

        let label = if self.sign.busy {
            "签到中…"
        } else if signed {
            "今日已签到"
        } else {
            "立即签到"
        };
        let view_sign = view.clone();
        let view_refresh = view.clone();
        let refresh_icon = IconName::RefreshCw;
        let mut card_el = v_flex()
            .w_full()
            .gap(px(8.))
            .p(px(14.))
            .rounded(px(10.))
            .bg(rgba(0x0B132299))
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
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(0xFFFFFF))
                            .child("签到"),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(6.))
                            .when(role.is_some(), |el| {
                                el.child(
                                    div()
                                        .id("home-sign-refresh")
                                        .cursor_pointer()
                                        .p(px(4.))
                                        .rounded(px(6.))
                                        .hover(|style| style.bg(rgba(0xFFFFFF22)))
                                        .on_click(move |_, _, cx| {
                                            view_refresh
                                                .update(cx, |this, cx| this.load_sign_info(cx));
                                        })
                                        .child(icon(refresh_icon, 14., rgba(0xFFFFFFCC))),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgba(0xFFFFFFCC))
                    .child(detail),
            );
        if let Some(reward) = info.and_then(|info| info.reward.clone()) {
            card_el = card_el.child(
                div()
                    .text_size(px(11.5))
                    .text_color(p.accent2)
                    .child(format!("今日奖励：{reward}")),
            );
        }
        card_el = card_el.child(
            Button::new("home-sign-in")
                .label(label)
                .icon(IconName::CircleCheck)
                .w_full()
                .rounded(px(12.))
                .bg(rgba(0xFFFFFF1A))
                .text_color(rgb(0xFFFFFF))
                .disabled(!can_sign)
                .on_click(move |_, _, cx| {
                    view_sign.update(cx, |this, cx| this.do_sign_in(cx));
                }),
        );
        card_el.into_any_element()
    }
}
