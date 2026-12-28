use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{h_flex, v_flex, Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use serde_json::Value;

use crate::plugins::{self, ItemKind, PluginItem, PluginManifest};
use crate::win::system;

use super::super::theme::{gradient, Palette};
use super::super::widgets::*;
use super::super::AppView;
use super::PluginUpdateState;

impl AppView {
    /// 打开系统文件选择对话框：可选插件压缩包（ZIP/7z/RAR）、单个 DLL 或插件文件夹。
    pub(super) fn import_plugin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let owner_hwnd = self.window_hwnd;
        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_spawn(async move {
                    crate::win::dialog::pick_plugin_source(
                        "导入插件 - 选择插件文件，或进入插件文件夹后点击「选择当前文件夹」",
                        owner_hwnd,
                    )
                })
                .await;
            let Some(path) = picked else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                this.import_plugin_path(path, window, cx);
            });
        })
        .detach();
    }

    /// 导入指定路径的插件（文件夹、ZIP/7z/RAR、DLL 或配置文件）。
    pub(super) fn import_plugin_path(
        &mut self,
        path: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let data_dir = self.data_dir();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { plugins::external::import_plugin(&data_dir, &path) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(id) => {
                        let name = plugins::manifest(&id)
                            .map(|manifest| manifest.name.clone())
                            .unwrap_or_else(|| id.clone());
                        this.config.set_plugin_enabled(&id, false);
                        this.notice = format!("已导入插件「{name}」，默认未启用");
                        this.save_config();
                        this.refresh_plugin_registry(window, cx);
                    }
                    Err(error) => {
                        this.notice = format!("导入插件失败: {error}");
                        cx.notify();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn remove_external_plugin(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let data_dir = self.data_dir();
        let id_owned = id.to_owned();
        let result = plugins::external::remove_plugin(&data_dir, &id_owned);
        match result {
            Ok(()) => {
                self.config.plugins.remove(&id_owned);
                self.notice = "已移除外部插件".to_owned();
                self.save_config();
                self.refresh_plugin_registry(window, cx);
            }
            Err(error) => {
                self.notice = format!("移除插件失败: {error}");
                cx.notify();
            }
        }
    }

    pub(super) fn set_plugin_enabled(&mut self, id: &str, enabled: bool) {
        self.config.set_plugin_enabled(id, enabled);
        self.save_config();
    }

    pub(super) fn set_plugin_value(&mut self, id: &str, key: &str, value: Value) {
        self.config.set_plugin_value(id, key, value);
        self.save_config();
    }

    pub(crate) fn check_plugin_update(&mut self, silent: bool, cx: &mut Context<Self>) {
        if matches!(
            &self.plugin_update,
            PluginUpdateState::Checking | PluginUpdateState::Downloading { .. }
        ) {
            return;
        }
        self.plugin_update = PluginUpdateState::Checking;
        cx.notify();
        let installed = self.plugin_installed.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { plugins::update::check_island(&installed) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.plugin_update = match result {
                    Ok(plugins::update::CheckOutcome::UpToDate { latest }) => {
                        PluginUpdateState::UpToDate { latest }
                    }
                    Ok(plugins::update::CheckOutcome::Available(info)) => {
                        if !silent {
                            this.notice =
                                format!("插件有新版本 v{}，可在插件页面更新", info.version);
                        }
                        PluginUpdateState::Available(info)
                    }
                    Ok(plugins::update::CheckOutcome::NoRelease) => PluginUpdateState::UpToDate {
                        latest: String::new(),
                    },
                    Err(_) if silent => PluginUpdateState::Idle,
                    Err(error) => PluginUpdateState::Failed(format!("{error}")),
                };
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn install_plugin_update(
        &mut self,
        release: plugins::update::ReleaseInfo,
        cx: &mut Context<Self>,
    ) {
        self.plugin_update = PluginUpdateState::Downloading {
            version: release.version.clone(),
        };
        cx.notify();
        let data_dir = self.data_dir();
        cx.spawn(async move |this, cx| {
            let task_release = release.clone();
            let result = cx
                .background_spawn(async move {
                    plugins::update::download_and_install(&data_dir, &task_release)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(_path) => {
                        this.plugin_installed = release.version.clone();
                        this.plugin_update = PluginUpdateState::Installed {
                            version: release.version.clone(),
                        };
                        this.notice = format!(
                            "插件已更新至 v{}，重启工具箱并下次启动游戏时生效",
                            release.version
                        );
                    }
                    Err(error) => {
                        this.plugin_update = PluginUpdateState::Failed(format!("{error}"));
                        this.notice = format!("插件更新失败: {error}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_plugin_url(&mut self, url: String, failure: &'static str, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { system::shell_open(&url, "", "") })
                .await;
            if let Err(error) = result {
                let _ = this.update(cx, |this, cx| {
                    this.notice = format!("{failure}: {error}");
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn render_launch_island(&self, view: &Entity<AppView>, p: Palette) -> AnyElement {
        let mut root = v_flex().w_full().gap(px(14.));
        root = root.child(self.render_plugin_toolbar(view, p));
        for manifest in plugins::registry().manifests() {
            root = root.child(self.render_plugin_card(view, manifest, p));
        }
        root.into_any_element()
    }

    fn render_plugin_toolbar(&self, view: &Entity<AppView>, p: Palette) -> AnyElement {
        let view_folder = view.clone();
        let view_drop = view.clone();
        card(p)
            .p(px(14.))
            .gap(px(10.))
            .on_drop::<ExternalPaths>(move |paths, window, cx| {
                let Some(path) = paths.paths().first().cloned() else {
                    return;
                };
                view_drop.update(cx, |this, cx| {
                    this.import_plugin_path(path, window, cx);
                });
            })
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        v_flex()
                            .gap(px(2.))
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child("导入外部插件"),
                            )
                            .child(muted_text(
                                "支持导入文件夹、ZIP / 7z / RAR 压缩包或单个 DLL，也可直接拖入。",
                                p,
                            )),
                    )
                    .child(
                        Button::new("plugin-import")
                            .label("导入插件")
                            .icon(IconName::FolderOpen)
                            .outline()
                            .on_click(move |_, window, cx| {
                                view_folder.update(cx, |this, cx| {
                                    this.import_plugin(window, cx);
                                });
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_plugin_card(
        &self,
        view: &Entity<AppView>,
        manifest: &'static PluginManifest,
        p: Palette,
    ) -> AnyElement {
        let enabled = self.config.plugin_enabled(&manifest.id);
        let view_toggle = view.clone();
        let plugin_id = manifest.id.clone();
        let switch_id = format!("plugin-enabled-{}", manifest.id);

        let version_chip = if manifest.update.is_some() {
            Some((
                format!("插件 v{}", self.plugin_installed),
                p.accent_soft,
                p.accent_bright,
            ))
        } else {
            None
        };

        let header = h_flex()
            .w_full()
            .items_center()
            .gap(px(12.))
            .child(icon_tile(
                plugin_icon(&manifest.icon),
                p.accent_soft,
                p.accent_bright,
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
                            .flex_wrap()
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child(manifest.name.clone()),
                            )
                            .when(!manifest.author.is_empty(), |el| {
                                el.child(chip(manifest.author.clone(), p.chip_bg, p.muted))
                            })
                            .when_some(version_chip, |el, (text, bg, fg)| {
                                el.child(chip(text, bg, fg))
                            }),
                    )
                    .child(muted_text(manifest.description.clone(), p)),
            )
            .child({
                let mut actions = h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().text_size(px(12.)).text_color(p.muted).child("启用"))
                    .child(
                        Switch::new(switch_id)
                            .small()
                            .checked(enabled)
                            .on_click(move |value, _window, cx| {
                                let value = *value;
                                let plugin_id = plugin_id.clone();
                                view_toggle.update(cx, |this, cx| {
                                    this.set_plugin_enabled(&plugin_id, value);
                                    cx.notify();
                                });
                            }),
                    );
                if manifest.bind.external_dir().is_some() {
                    let view_remove = view.clone();
                    let remove_id = manifest.id.clone();
                    actions = actions.child(
                        Button::new(format!("plugin-remove-{}", manifest.id))
                            .label("移除")
                            .icon(IconName::Trash)
                            .ghost()
                            .compact()
                            .on_click(move |_, window, cx| {
                                view_remove.update(cx, |this, cx| {
                                    this.remove_external_plugin(&remove_id, window, cx);
                                });
                            }),
                    );
                }
                actions
            });

        let mut card_el = card(p)
            .p(px(14.))
            .gap(px(10.))
            .bg(gradient(135., p.card, p.card_alt))
            .border_color(p.border_strong)
            .child(header);

        if manifest.update.is_some() {
            card_el = card_el.child(self.render_plugin_update_panel(view, p));
        }

        let groups = collect_visible_groups(manifest, &self.config.plugins);
        if !groups.is_empty() {
            let grid = if groups.len() == 1 {
                let (group_title, items) = &groups[0];
                self.render_group_card(view, manifest, group_title, items, true, p)
            } else {
                let mut col1 = v_flex().flex_1().min_w(px(0.)).gap(px(10.));
                let mut col2 = v_flex().flex_1().min_w(px(0.)).gap(px(10.));
                for (index, (group_title, items)) in groups.iter().enumerate() {
                    let block = self.render_group_card(view, manifest, group_title, items, false, p);
                    if index % 2 == 0 {
                        col1 = col1.child(block);
                    } else {
                        col2 = col2.child(block);
                    }
                }
                h_flex()
                    .w_full()
                    .items_start()
                    .gap(px(10.))
                    .child(col1)
                    .child(col2)
                    .into_any_element()
            };
            card_el = card_el.child(grid);
        }

        card_el.into_any_element()
    }

    fn render_plugin_update_panel(&self, view: &Entity<AppView>, p: Palette) -> AnyElement {
        let installed = self.plugin_installed.clone();
        let (heading, detail) = match &self.plugin_update {
            PluginUpdateState::Idle => (
                "插件版本更新".to_owned(),
                "从 GitHub Release 检查并自动更新插件".to_owned(),
            ),
            PluginUpdateState::Checking => (
                "正在检查插件更新".to_owned(),
                "正在获取最新发布信息…".to_owned(),
            ),
            PluginUpdateState::UpToDate { latest } if latest.is_empty() => (
                "插件版本更新".to_owned(),
                format!("当前版本 v{installed}，发布页暂无可用版本"),
            ),
            PluginUpdateState::UpToDate { latest } => (
                "插件已是最新版本".to_owned(),
                format!("当前版本 v{installed}，GitHub 最新版本 v{latest}"),
            ),
            PluginUpdateState::Available(info) => (
                format!("发现插件新版本 v{}", info.version),
                format!("当前版本 v{installed}，可自动下载并更新"),
            ),
            PluginUpdateState::Downloading { version } => (
                format!("正在更新至 v{version}"),
                "正在下载并安装插件…".to_owned(),
            ),
            PluginUpdateState::Installed { version } => (
                "插件已更新".to_owned(),
                format!("已安装 v{version}，重启工具箱并下次启动游戏时生效"),
            ),
            PluginUpdateState::Failed(error) => ("插件更新失败".to_owned(), error.clone()),
        };

        let actions: AnyElement = match &self.plugin_update {
            PluginUpdateState::Checking => Button::new("plugin-update-checking".to_owned())
                .label("检查中…")
                .icon(IconName::RefreshCw)
                .outline()
                .disabled(true)
                .into_any_element(),
            PluginUpdateState::Downloading { .. } => {
                Button::new("plugin-update-downloading".to_owned())
                    .label("更新中…")
                    .icon(IconName::Download)
                    .outline()
                    .disabled(true)
                    .into_any_element()
            }
            PluginUpdateState::Available(info) => {
                let can_download = info.download_url.is_some();
                let release = info.clone();
                let page = info.page_url.clone();
                let view_install = view.clone();
                let view_page = view.clone();
                h_flex()
                    .gap(px(8.))
                    .flex_wrap()
                    .child(
                        Button::new("plugin-update-install".to_owned())
                            .label(format!("更新到 v{}", release.version))
                            .icon(IconName::Download)
                            .primary()
                            .disabled(!can_download)
                            .on_click(move |_, _, cx| {
                                let release = release.clone();
                                view_install.update(cx, |this, cx| {
                                    this.install_plugin_update(release, cx);
                                });
                            }),
                    )
                    .child(
                        Button::new("plugin-update-release".to_owned())
                            .label("查看发布页")
                            .icon(IconName::ExternalLink)
                            .ghost()
                            .on_click(move |_, _, cx| {
                                let page = page.clone();
                                view_page.update(cx, |this, cx| {
                                    this.open_plugin_url(page, "打开发布页失败", cx);
                                });
                            }),
                    )
                    .into_any_element()
            }
            _ => {
                let label = match &self.plugin_update {
                    PluginUpdateState::Failed(_) => "重试",
                    _ => "检查更新",
                };
                let view_check = view.clone();
                Button::new("plugin-update-check".to_owned())
                    .label(label)
                    .icon(IconName::RefreshCw)
                    .outline()
                    .on_click(move |_, _, cx| {
                        view_check.update(cx, |this, cx| {
                            this.check_plugin_update(false, cx);
                        });
                    })
                    .into_any_element()
            }
        };

        h_flex()
            .w_full()
            .items_center()
            .gap(px(10.))
            .p(px(10.))
            .rounded(px(12.))
            .bg(p.card_alt)
            .border_1()
            .border_color(p.border)
            .child(icon_tile(
                IconName::Download,
                p.accent_soft,
                p.accent_bright,
                30.,
            ))
            .child(
                v_flex()
                    .gap(px(1.))
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().text_size(px(13.)).text_color(p.text).child(heading))
                            .when(
                                matches!(&self.plugin_update, PluginUpdateState::Available(_)),
                                |el| el.child(chip("有新版本", p.orange_soft, p.orange)),
                            ),
                    )
                    .child(muted_text(detail, p)),
            )
            .child(actions)
            .into_any_element()
    }

    fn render_group_card(
        &self,
        view: &Entity<AppView>,
        manifest: &PluginManifest,
        group_title: &str,
        items: &[&PluginItem],
        compact_pairs: bool,
        p: Palette,
    ) -> AnyElement {
        let mut rows: Vec<Vec<&PluginItem>> = Vec::new();
        let mut pending: Vec<&PluginItem> = Vec::new();
        for item in items {
            if item.wide || !compact_pairs {
                if !pending.is_empty() {
                    rows.push(std::mem::take(&mut pending));
                }
                rows.push(vec![*item]);
            } else {
                pending.push(*item);
                if pending.len() == 2 {
                    rows.push(std::mem::take(&mut pending));
                }
            }
        }
        if !pending.is_empty() {
            rows.push(pending);
        }

        let mut body = v_flex().w_full().gap(px(3.));
        for row in rows {
            let mut row_el = h_flex().w_full().items_center().gap(px(4.));
            if row.len() == 2 {
                for item in row {
                    row_el = row_el.child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(self.render_plugin_item(view, manifest, item, p)),
                    );
                }
            } else {
                row_el = row_el.child(
                    div()
                        .w_full()
                        .min_w(px(0.))
                        .child(self.render_plugin_item(view, manifest, row[0], p)),
                );
            }
            body = body.child(row_el);
        }

        let mut group_card = card(p).p(px(14.)).gap(px(8.));
        if !group_title.is_empty() {
            group_card = group_card.child(title(group_title.to_owned(), p));
        }
        group_card.child(body).into_any_element()
    }

    fn render_plugin_item(
        &self,
        view: &Entity<AppView>,
        manifest: &PluginManifest,
        item: &PluginItem,
        p: Palette,
    ) -> AnyElement {
        match item.kind {
            ItemKind::Bool => {
                let checked = self.config.plugin_bool(&manifest.id, &item.key);
                let view_click = view.clone();
                let plugin_id = manifest.id.clone();
                let key = item.key.clone();
                let switch_id = format!("plugin-{}-{}", manifest.id, item.key);
                plugin_row(p)
                    .child(item_label(item, p))
                    .child(
                        Switch::new(switch_id)
                            .small()
                            .checked(checked)
                            .on_click(move |value, _window, cx| {
                                let value = *value;
                                let plugin_id = plugin_id.clone();
                                let key = key.clone();
                                view_click.update(cx, |this, cx| {
                                    this.set_plugin_value(&plugin_id, &key, Value::Bool(value));
                                    cx.notify();
                                });
                            }),
                    )
                    .into_any_element()
            }
            ItemKind::Number => {
                let current = self.config.plugin_number(&manifest.id, &item.key);
                let step = item.step.filter(|step| *step > 0.0).unwrap_or(1.0);
                let min = item.min;
                let max = item.max;
                let view_dec = view.clone();
                let view_inc = view.clone();
                let dec_id = format!("plugin-{}-{}-dec", manifest.id, item.key);
                let inc_id = format!("plugin-{}-{}-inc", manifest.id, item.key);
                let pid_dec = manifest.id.clone();
                let key_dec = item.key.clone();
                let pid_inc = manifest.id.clone();
                let key_inc = item.key.clone();
                let dec = Button::new(dec_id)
                    .label("−")
                    .compact()
                    .outline()
                    .on_click(move |_, _, cx| {
                        let plugin_id = pid_dec.clone();
                        let key = key_dec.clone();
                        view_dec.update(cx, |this, cx| {
                            let mut next = this.config.plugin_number(&plugin_id, &key) - step;
                            if let Some(min) = min {
                                if next < min {
                                    next = min;
                                }
                            }
                            if let Some(max) = max {
                                if next > max {
                                    next = max;
                                }
                            }
                            let rounded = (next * 1000.0).round() / 1000.0;
                            this.set_plugin_value(&plugin_id, &key, Value::from(rounded));
                            cx.notify();
                        });
                    });
                let inc = Button::new(inc_id)
                    .label("+")
                    .compact()
                    .outline()
                    .on_click(move |_, _, cx| {
                        let plugin_id = pid_inc.clone();
                        let key = key_inc.clone();
                        view_inc.update(cx, |this, cx| {
                            let mut next = this.config.plugin_number(&plugin_id, &key) + step;
                            if let Some(min) = min {
                                if next < min {
                                    next = min;
                                }
                            }
                            if let Some(max) = max {
                                if next > max {
                                    next = max;
                                }
                            }
                            let rounded = (next * 1000.0).round() / 1000.0;
                            this.set_plugin_value(&plugin_id, &key, Value::from(rounded));
                            cx.notify();
                        });
                    });
                plugin_row(p)
                    .child(item_label(item, p))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(4.))
                            .child(dec)
                            .child(
                                div()
                                    .min_w(px(64.))
                                    .px(px(6.))
                                    .py(px(2.))
                                    .rounded(px(6.))
                                    .bg(p.chip_bg)
                                    .text_center()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.accent2)
                                    .child(format_item_number(item, current)),
                            )
                            .child(inc),
                    )
                    .into_any_element()
            }
            ItemKind::Text => {
                let input_key = plugins::input_key(&manifest.id, &item.key);
                v_flex()
                    .w_full()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(p.muted)
                            .child(item.label.clone()),
                    )
                    .when_some(
                        self.launch.plugin_inputs.get(&input_key),
                        |el, input| el.child(Input::new(input).w_full()),
                    )
                    .when(!item.desc.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(p.faint)
                                .child(item.desc.clone()),
                        )
                    })
                    .into_any_element()
            }
            ItemKind::Enum => {
                let current = self.config.plugin_str(&manifest.id, &item.key);
                let mut options_row = h_flex().items_center().gap(px(4.)).flex_wrap();
                for (index, option) in item.options.iter().enumerate() {
                    let active = plugins::loose_eq(
                        &Value::String(current.clone()),
                        &Value::String(option.value.clone()),
                    );
                    let view_opt = view.clone();
                    let plugin_id = manifest.id.clone();
                    let key = item.key.clone();
                    let value = option.value.clone();
                    let opt_id = format!("plugin-{}-{}-opt-{}", manifest.id, item.key, index);
                    options_row = options_row.child(
                        h_flex()
                            .id(opt_id)
                            .px(px(8.))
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
                            .child(option.label.clone())
                            .on_click(move |_, _, cx| {
                                let plugin_id = plugin_id.clone();
                                let key = key.clone();
                                let value = value.clone();
                                view_opt.update(cx, |this, cx| {
                                    this.set_plugin_value(&plugin_id, &key, Value::String(value));
                                    cx.notify();
                                });
                            }),
                    );
                }
                plugin_row(p)
                    .child(item_label(item, p))
                    .child(options_row)
                    .into_any_element()
            }
            ItemKind::Hotkey => {
                let vk = self.config.plugin_i64(&manifest.id, &item.key) as i32;
                self.render_hotkey_control(view, manifest, item, vk, p)
            }
        }
    }

    fn render_hotkey_control(
        &self,
        view: &Entity<AppView>,
        manifest: &PluginManifest,
        item: &PluginItem,
        value: i32,
        p: Palette,
    ) -> AnyElement {
        let plugin_id = manifest.id.clone();
        let key = item.key.clone();
        let label = vk_display_name(value);
        let recording = matches!(
            &self.launch.recording_plugin_key,
            Some((record_plugin, record_key)) if record_plugin == &plugin_id && record_key == &key
        );
        let key_id = format!("plugin-{}-{}-key", manifest.id, item.key);
        let capture_id = format!("plugin-{}-{}-key-capture", manifest.id, item.key);
        let clear_id = format!("plugin-{}-{}-key-clear", manifest.id, item.key);

        let control = if recording {
            let view_capture = view.clone();
            let capture_plugin_id = plugin_id.clone();
            let capture_key = key.clone();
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
                    let pressed = event.keystroke.key.clone();
                    let key_char = event.keystroke.key_char.clone();
                    let plugin_id = capture_plugin_id.clone();
                    let key = capture_key.clone();
                    view_capture.update(cx, |this, cx| {
                        let still_recording = matches!(
                            &this.launch.recording_plugin_key,
                            Some((record_plugin, record_key)) if record_plugin == &plugin_id && record_key == &key
                        );
                        if !still_recording {
                            return;
                        }
                        if pressed.eq_ignore_ascii_case("escape") {
                            this.launch.recording_plugin_key = None;
                            this.notice =
                                format!("已取消{}设置", plugins::item_label_text(&plugin_id, &key));
                            cx.notify();
                            return;
                        }
                        if is_modifier_key(&pressed) {
                            return;
                        }
                        let Some(vk) = vk_from_gpui_key(&pressed, key_char.as_deref()) else {
                            this.notice = format!("无法识别该按键：{pressed}");
                            cx.notify();
                            return;
                        };
                        this.set_plugin_value(&plugin_id, &key, Value::from(vk as i64));
                        this.launch.recording_plugin_key = None;
                        this.notice = format!(
                            "{}已设置为 {}",
                            plugins::item_label_text(&plugin_id, &key),
                            vk_display_name(vk as i32)
                        );
                        cx.notify();
                    });
                })
                .into_any_element()
        } else {
            let view_start = view.clone();
            let start_plugin_id = plugin_id.clone();
            let start_key = key.clone();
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
                    let plugin_id = start_plugin_id.clone();
                    let key = start_key.clone();
                    view_start.update(cx, |this, cx| {
                        this.launch.recording_plugin_key = Some((plugin_id, key));
                        this.notice = "请按下要绑定的按键（Esc 取消）".to_owned();
                        let focus = this.launch.hotkey_focus.clone();
                        window.focus(&focus, cx);
                        cx.notify();
                    });
                })
                .into_any_element()
        };

        let clear_button = if value != 0 {
            let view_clear = view.clone();
            let clear_plugin_id = plugin_id.clone();
            let clear_key = key.clone();
            Some(
                Button::new(clear_id)
                    .label("×")
                    .outline()
                    .compact()
                    .disabled(recording)
                    .on_click(move |_, _, cx| {
                        let plugin_id = clear_plugin_id.clone();
                        let key = clear_key.clone();
                        view_clear.update(cx, |this, cx| {
                            this.set_plugin_value(&plugin_id, &key, Value::from(0i64));
                            if matches!(
                                &this.launch.recording_plugin_key,
                                Some((record_plugin, record_key)) if record_plugin == &plugin_id && record_key == &key
                            ) {
                                this.launch.recording_plugin_key = None;
                            }
                            this.notice =
                                format!("已清除{}", plugins::item_label_text(&plugin_id, &key));
                            cx.notify();
                        });
                    }),
            )
        } else {
            None
        };

        plugin_row(p)
            .child(item_label(item, p))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(4.))
                    .child(control)
                    .when_some(clear_button, |el, button| el.child(button)),
            )
            .into_any_element()
    }
}

fn plugin_row(p: Palette) -> Div {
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
}

fn item_label(item: &PluginItem, p: Palette) -> Div {
    v_flex()
        .gap(px(1.))
        .min_w(px(0.))
        .flex_1()
        .child(
            div()
                .text_size(px(12.))
                .text_color(p.text)
                .child(item.label.clone()),
        )
        .when(!item.desc.is_empty(), |el| {
            el.child(
                div()
                    .text_size(px(10.5))
                    .text_color(p.muted)
                    .child(item.desc.clone()),
            )
        })
}

fn plugin_icon(name: &str) -> IconName {
    match name {
        "zap" => IconName::Zap,
        "clock" => IconName::Clock,
        "sparkles" => IconName::Sparkles,
        "gamepad" => IconName::Gamepad2,
        "list" => IconName::ListClock,
        "sliders" => IconName::SlidersHorizontal,
        _ => IconName::Sparkles,
    }
}

fn format_item_number(item: &PluginItem, value: f64) -> String {
    let decimals = item.decimals.unwrap_or(0) as usize;
    format!("{:.*}{}", decimals, value, item.unit)
}

fn collect_visible_groups<'a>(
    manifest: &'a PluginManifest,
    plugin_map: &plugins::PluginMap,
) -> Vec<(String, Vec<&'a PluginItem>)> {
    let mut groups: Vec<(String, Vec<&'a PluginItem>)> = Vec::new();
    for group in &manifest.groups {
        let items: Vec<&PluginItem> = manifest
            .items
            .iter()
            .filter(|item| item.group.as_deref() == Some(group.id.as_str()))
            .filter(|item| plugins::item_visible_with(manifest, plugin_map, item))
            .collect();
        if !items.is_empty() {
            groups.push((group.title.clone(), items));
        }
    }
    let ungrouped: Vec<&PluginItem> = manifest
        .items
        .iter()
        .filter(|item| {
            item.group
                .as_deref()
                .map(|group| !manifest.groups.iter().any(|known| known.id == group))
                .unwrap_or(true)
        })
        .filter(|item| plugins::item_visible_with(manifest, plugin_map, item))
        .collect();
    if !ungrouped.is_empty() {
        groups.push((String::new(), ungrouped));
    }
    groups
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
