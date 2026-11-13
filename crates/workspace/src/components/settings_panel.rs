//! The data-driven settings panel (ADR-0001): every row, group and control
//! is generated from the key registry — adding a key to any `keys!` block
//! makes it appear here, and removing one disappears it. Keys flagged
//! `state` (application state, e.g. recents — CONTEXT.md 设置) are skipped.
//!
//! Rendering leans on gpui-component's `setting` framework (sidebar pages,
//! search, per-item reset); the value plumbing is the store's registry-
//! generic path API (`value_at` / `set_at` / `reset_at`), so no typed key
//! handles are needed here.

use ely_core::feedback::Toast;
use ely_core::primitives::Severity;
use gpui::{div, App, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Window, Context, Entity, AppContext};
use gpui_kit::component::setting::{
    SettingField, SettingGroup, SettingItem, SettingPage, Settings,
};
use gpui_kit::component::{ActiveTheme as _, TitleBar};
use serde_json::json;
use settings::{KvBase, KvValue, RegisteredKey};

/// Builds one sidebar page per registered (non-state) key group, ordered by
/// group name; keys inside a page are ordered by path. Theme-name keys get
/// registry-backed dropdowns: their options are the embedded theme catalogue,
/// which no compile-time `#[variants]` list could track.
pub fn settings_pages(cx: &App) -> Vec<SettingPage> {
    let mut groups: std::collections::BTreeMap<
        &'static str,
        (SharedString, Vec<&'static RegisteredKey>),
    > = Default::default();
    for key in settings::registered_keys().filter(|key| !key.state) {
        groups
            .entry(key.group)
            .or_insert_with(|| (SharedString::from(key.label), Vec::new()))
            .1
            .push(key);
    }

    groups
        .into_iter()
        .map(|(_, (label, mut keys))| {
            keys.sort_by_key(|key| key.path);
            let items: Vec<SettingItem> = keys.iter().map(|key| setting_item(key, cx)).collect();
            SettingPage::new(label).group(SettingGroup::new().items(items))
        })
        .collect()
}

fn setting_item(key: &'static RegisteredKey, cx: &App) -> SettingItem {
    let (title, description) = split_doc(key.description, key.path);
    let item = if key.path == appearance::LIGHT_THEME_KEY {
        SettingItem::new(title, theme_field(key, appearance::light_theme_names(cx), cx))
    } else if key.path == appearance::DARK_THEME_KEY {
        SettingItem::new(title, theme_field(key, appearance::dark_theme_names(cx), cx))
    } else {
        match (key.kind.base, key.kind.nullable, key.variants.is_empty()) {
            (KvBase::Bool, _, _) => SettingItem::new(title, bool_field(key)),
            (KvBase::Str, _, false) => SettingItem::new(title, dropdown_field(key)),
            (KvBase::Str, nullable, true) => SettingItem::new(title, text_field(key, nullable)),
            (KvBase::Int | KvBase::Float, false, _) => {
                SettingItem::new(title, number_field(key))
            }
            // Nullable numbers have no three-state control; they render as
            // text where an empty value means explicit `null`. Invalid input
            // is rejected by the store and only logged for now.
            (KvBase::Int | KvBase::Float, true, _) => SettingItem::new(title, text_field(key, true)),
            (KvBase::StrList | KvBase::Json, _, _) => read_only_item(key),
        }
    };
    let item = if description.is_empty() {
        item
    } else {
        item.description(SharedString::from(description))
    };
    item.keywords([key.path])
}

fn bool_field(key: &'static RegisteredKey) -> SettingField<bool> {
    SettingField::switch(
        move |cx| raw_effective(cx, key).as_bool().unwrap_or(false),
        move |value, cx| write(key.path, KvValue::Bool(value), cx),
    )
        .on_reset(
            move |cx| raw_effective(cx, key) != (key.default)(),
            move |_window, cx| reset(key.path, cx),
        )
}

fn dropdown_field(key: &'static RegisteredKey) -> SettingField<SharedString> {
    let options: Vec<(SharedString, SharedString)> = key
        .variants
        .iter()
        .map(|variant| (SharedString::from(*variant), SharedString::from(*variant)))
        .collect();
    SettingField::dropdown(
        options,
        move |cx| {
            SharedString::from(
                raw_effective(cx, key)
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            )
        },
        move |value: SharedString, cx| write(key.path, KvValue::String(value.to_string()), cx),
    )
        .on_reset(
            move |cx| raw_effective(cx, key) != (key.default)(),
            move |_window, cx| reset(key.path, cx),
        )
}

/// A theme-name dropdown whose options come from the live registry. A stored
/// name that is no longer registered is kept as an option so the row still
/// shows (and the user can pick a valid one); it renders with the fallback
/// theme until then.
fn theme_field(
    key: &'static RegisteredKey,
    names: Vec<SharedString>,
    cx: &App,
) -> SettingField<SharedString> {
    let current = text_effective(cx, key);
    let mut options: Vec<(SharedString, SharedString)> = names
        .into_iter()
        .map(|name| (name.clone(), name))
        .collect();
    if !current.is_empty()
        && !options
            .iter()
            .any(|(_, value)| value.as_ref() == current.as_str())
    {
        let name = SharedString::from(current);
        options.push((name.clone(), name));
    }
    SettingField::scrollable_dropdown(
        options,
        move |cx| SharedString::from(text_effective(cx, key)),
        move |value: SharedString, cx| write(key.path, KvValue::String(value.to_string()), cx),
    )
    .on_reset(
        move |cx| text_effective(cx, key) != text_of(&(key.default)()),
        move |_window, cx| reset(key.path, cx),
    )
}

fn text_field(key: &'static RegisteredKey, nullable: bool) -> SettingField<SharedString> {
    SettingField::input(
        move |cx| SharedString::from(text_effective(cx, key)),
        move |value: SharedString, cx| {
            let text = value.trim();
            let stored = if nullable && text.is_empty() {
                KvValue::Null
            } else {
                KvValue::String(text.to_string())
            };
            write(key.path, stored, cx);
        },
    )
        .on_reset(
            move |cx| text_effective(cx, key) != text_of(&(key.default)()),
            move |_window, cx| reset(key.path, cx),
        )
}

fn number_field(key: &'static RegisteredKey) -> SettingField<f64> {
    let options = gpui_kit::component::setting::NumberFieldOptions {
        min: match key.kind.base {
            KvBase::Int => 0.0,
            _ => f64::MIN,
        },
        max: match key.kind.base {
            KvBase::Int => u64::MAX as f64,
            _ => f64::MAX,
        },
        step: 1.0,
    };
    SettingField::number_input(
        options,
        move |cx| raw_effective(cx, key).as_f64().unwrap_or(0.0),
        move |value, cx| {
            let stored = match key.kind.base {
                KvBase::Int => json!(value.round().max(0.0) as u64),
                _ => json!(value),
            };
            write(key.path, stored, cx);
        },
    )
        .on_reset(
            move |cx| raw_effective(cx, key).as_f64() != (key.default)().as_f64(),
            move |_window, cx| reset(key.path, cx),
        )
}

/// StrList/Json keys have no scalar control yet: rendered read-only with the
/// current JSON encoding (only `workspace.resize_all_panels_in_dock` today).
fn read_only_item(key: &'static RegisteredKey) -> SettingItem {
    SettingItem::render(move |_options, _window, cx| {
        let current = serde_json::to_string(&raw_effective(cx, key)).unwrap_or_default();
        div()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(SharedString::from(current))
    })
        .keywords([key.path])
}

// ── raw value plumbing ──────────────────────────────────────────────────────

/// The value a key presents: the stored entry if any, else the registered
/// default. The empty store (tests that skip settings init) degrades to the
/// default, so the panel stays functional everywhere.
fn raw_effective(cx: &App, key: &'static RegisteredKey) -> KvValue {
    cx.try_global::<settings::SettingsStore>()
        .and_then(|store| store.value_at(key.path))
        .unwrap_or_else(|| (key.default)())
}

fn text_of(value: &KvValue) -> String {
    match value {
        KvValue::Null => String::new(),
        other => other.as_str().unwrap_or_default().to_string(),
    }
}

fn text_effective(cx: &App, key: &'static RegisteredKey) -> String {
    text_of(&raw_effective(cx, key))
}

fn write(path: &'static str, value: KvValue, cx: &mut App) {
    let refusal = settings::update(cx, |store| store.set_at(path, value).err());
    report_refusal("设置写入被拒", refusal, cx);
}

fn reset(path: &'static str, cx: &mut App) {
    let refusal = settings::update(cx, |store| store.reset_at(path).err());
    report_refusal("设置重置被拒", refusal, cx);
}

/// G9: a refused write/reset must be visible — the panel reports it over the
/// toast hub (same channel as commit refusals), not just the log.
fn report_refusal(title: &'static str, refusal: Option<String>, cx: &mut App) {
    let Some(error) = refusal else {
        return;
    };
    log::warn!("settings panel: {error}");
    if cx.has_global::<app_services::ToastHub>() {
        app_services::push_toast_everywhere(
            cx,
            Toast::new(title)
                .body(error)
                .severity(Severity::Warning),
        );
    }
}

/// Doc-comment shaping: the first line is the row title, the rest (rare) the
/// description. Falls back to the path's last segment when undocumented.
fn split_doc(description: &'static str, path: &'static str) -> (SharedString, String) {
    let mut lines = description.lines().map(str::trim).filter(|l| !l.is_empty());
    let Some(first) = lines.next() else {
        let segment = path.rsplit('.').next().unwrap_or(path);
        return (SharedString::from(segment), String::new());
    };
    let rest: Vec<&str> = lines.collect();
    (SharedString::from(first.to_string()), rest.join("\n"))
}

// ── the modal shell ─────────────────────────────────────────────────────────

/// The modal overlay hosting the panel: a centered card over a dimmed
/// backdrop. Rendered as the root window's last child (see `AppHost`); the
/// backdrop click and the ✕ button both dispatch `ToggleSettings`, which the
/// root toggles.
///

pub struct SettingsPanel {
    // titlebar: Entity<TitleBar>
}

impl SettingsPanel {
    pub fn new() -> Self {
        SettingsPanel {}
    }

    /// The standalone-window entity: settings opens in its own window
    /// (mirroring the About dialog) instead of a modal overlay.
    pub fn view(cx: &mut App) -> Entity<Self> {
        cx.new(|_| Self::new())
    }
}
impl Render for SettingsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_row()
            .flex_col()
            .size_full()
            .child(TitleBar::new().child("设置"))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(
                        Settings::new("app-settings-panel")
                            .pages(settings_pages(cx))
                    )
            )
    }
}
