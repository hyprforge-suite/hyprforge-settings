//! Rendering one catalogued `hl.config` setting as an editor row.
//!
//! Shared by every screen built on [`hyprforge_core::hlconfig`] — Input
//! and Appearance today. The row is the same in both because the catalog
//! makes it the same: a kind decides the control, a value decides its
//! state, and where the value came from decides what the row says about
//! itself.
//!
//! The last of those is load-bearing enough to be worth restating.
//! A row shows one of three things, and they mean different things to a
//! user: a value **Hyprforge writes** into the config, one it is merely
//! **reporting back** from their own config, or **Hyprland's default**.
//! Showing the catalog default when the user's config says otherwise is a
//! screen that lies about what is running — it rendered Num Lock as off on
//! a machine where it was on, which is how this distinction got built.

use hyprforge_core::hlconfig::import::Live;
use hyprforge_core::hlconfig::{Kind, Setting, Settings, Value};
use hyprforge_ui::density::{self, ControlWidth};
use hyprforge_ui::theme::{self, spacing, surface, FontScale};
use hyprforge_ui::widgets::{
    chip, config_line, dropdown, field_pair, hint_text, text_field,
    secondary_button, section_label, segmented_choice, setting_list, setting_row, toggle,
    value_slider, Tint,
};
use iced::widget::{column, container, row, tooltip};
use iced::{Element, Length};
use std::collections::BTreeMap;

/// Where the value a row is showing came from. Not cosmetic: it's the
/// difference between a value this app writes and one it is reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Hyprforge writes this key, and it wins over the user's config.
    Owned,
    /// The user's own config sets it; Hyprforge is only displaying it.
    UserConfig,
    /// Nobody set it, so this is what Hyprland does on its own.
    Default,
}

impl Source {
    /// What the chip beside a row's config line says.
    pub fn short_label(self) -> &'static str {
        match self {
            Source::Owned => "set by hyprforge",
            Source::UserConfig => "your config",
            Source::Default => "hyprland default",
        }
    }

    /// Always dim. Where a value came from is not a state — nothing is
    /// wrong with a default — so it gets no state colour, and the words
    /// are what tell the three apart.
    pub fn tint(self) -> Tint {
        Tint::Dim
    }
}

/// One entry in a picker built from something discovered at runtime — an
/// installed keyboard layout, a connected monitor.
///
/// Carries the value and the label separately because the two differ:
/// `us` is what Hyprland wants, "English (US)" is what a user recognises.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynChoice {
    pub value: String,
    pub label: String,
}

impl std::fmt::Display for DynChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

/// Everything a row needs, plus how to turn an interaction into the
/// caller's own `Message`.
pub struct RowContext<'a, M> {
    pub settings: &'a Settings,
    pub live: &'a BTreeMap<&'static str, Live>,
    pub drafts: &'a BTreeMap<&'static str, String>,
    pub draft_errors: &'a BTreeMap<&'static str, String>,
    /// Options discovered at runtime, keyed by setting. A setting with
    /// entries here is offered as a picker instead of a text field.
    ///
    /// Supplied by the module rather than the catalog because the
    /// catalog is a compile-time description and these depend on the
    /// machine: which layouts are installed, which monitors are plugged
    /// in.
    pub choices: &'a BTreeMap<&'static str, Vec<DynChoice>>,
    pub on_set: fn(&'static str, Value) -> M,
    pub on_draft: fn(&'static str, String) -> M,
    pub on_reset: fn(&'static str) -> M,
    /// Sent when a text field is submitted with Enter.
    pub on_submit: M,
    /// A slider says its value in words where it has some ([`plain_readout`]):
    /// "Normal" for the pointer's speed, "600 ms" for the repeat delay, "2×"
    /// for scrolling. It said nothing at all until 2026-12-15, and a slider
    /// with no value beside it leaves a person guessing where it is now. Any
    /// other slider keeps its number, as it does on a page that has not asked.
    pub plain_sliders: bool,
    /// A row whose value is not the catalogue's default offers **Reset**
    /// beside its control. Off on the pages drawn for people: a row is put
    /// back by choosing its value, and a button that says "Reset" is a config
    /// editor's. On for Advanced, the long tail.
    pub show_reset: bool,
}

impl<'a, M: Clone + 'static> RowContext<'a, M> {
    /// The value a control should display, and where it came from.
    ///
    /// Owned beats live beats the catalog default. The order matters in
    /// both directions: an owned value that hasn't reached the compositor
    /// yet must still show what the user chose, and an unowned one must
    /// show what's running rather than what Hyprland would do by default.
    pub fn effective(&self, setting: &Setting) -> (Value, Source) {
        if let Some(v) = self.settings.get(setting.key) {
            return (v.clone(), Source::Owned);
        }
        if let Some(live) = self.live.get(setting.key) {
            return (
                live.value.clone(),
                if live.set { Source::UserConfig } else { Source::Default },
            );
        }
        (Value::default_for(&setting.kind), Source::Default)
    }

    pub fn owns(&self, key: &str) -> bool {
        self.settings.get(key).is_some()
    }

    /// The text a field should show: the draft if one is being typed,
    /// otherwise the effective value.
    pub fn shown_text(&self, setting: &Setting) -> String {
        if let Some(draft) = self.drafts.get(setting.key) {
            return draft.clone();
        }
        render_for_edit(&self.effective(setting).0)
    }

    /// One setting as a striped row: its name, the line it writes, where
    /// the value comes from, and a control chosen from its kind.
    ///
    /// `index` is its place in its group, for the alternating stripe.
    pub fn row(&self, setting: &'static Setting, index: usize, scale: FontScale) -> Element<'a, M> {
        let key = setting.key;
        let owned = self.owns(key);
        let (current, source) = self.effective(setting);
        let (on_set, on_draft) = (self.on_set, self.on_draft);

        // A discovered picker wins over the catalog's own idea of the
        // control, except when the stored value is a comma-separated
        // list. `kb_layout = "us,cz"` is the switchable-layout pattern,
        // and a single-select dropdown can't express it — offering one
        // would replace both layouts with whichever the user clicked.
        let multi_valued = current.as_text().is_some_and(|t| t.contains(','));
        if let Some(options) = self.choices.get(key).filter(|_| !multi_valued) {
            let current_text = current.as_text().unwrap_or_default().to_string();
            let options = options_including(options, &current_text);
            let selected = options.iter().find(|c| c.value == current_text).cloned();
            let control = dropdown(options, selected, move |c: DynChoice| {
                on_set(key, Value::Text(c.value))
            }, ControlWidth::M, scale);
            return self.wrap(setting, &current, control, source, owned, index, scale);
        }

        let control: Element<'a, M> = match setting.kind {
            Kind::Bool { default } => {
                let current = current.as_bool().unwrap_or(default);
                toggle(current, scale).on_toggle(move |b| on_set(key, Value::Bool(b))).into()
            }
            Kind::IntEnum { default, choices } => {
                let current = current.as_int().unwrap_or(default);
                let options: Vec<Choice> = choices
                    .iter()
                    .map(|(v, label)| Choice { value: *v, label })
                    .collect();
                let selected = options.iter().find(|c| c.value == current).copied();
                if fits_segments(options.iter().map(|c| c.label)) {
                    segmented_choice(&options, selected.as_ref(), |c| c.label.to_string(), move |c| {
                        on_set(key, Value::Int(c.value))
                    }, scale)
                } else {
                    dropdown(options, selected, move |c: Choice| on_set(key, Value::Int(c.value)), ControlWidth::M, scale)
                }
            }
            Kind::TextEnum { default, choices } => {
                let current = current.as_text().unwrap_or(default).to_string();
                let options: Vec<TextChoice> =
                    choices.iter().map(|c| TextChoice { value: c, label: choice_label(key, c) }).collect();
                let selected = options.iter().find(|c| c.value == current.as_str()).copied();
                if fits_segments(options.iter().map(|c| c.label)) {
                    segmented_choice(&options, selected.as_ref(), |c| c.label.to_string(), move |c| {
                        on_set(key, Value::Text(c.value.to_string()))
                    }, scale)
                } else {
                    dropdown(options, selected, move |c: TextChoice| {
                        on_set(key, Value::Text(c.value.to_string()))
                    }, ControlWidth::M, scale)
                }
            }
            // A range too wide to slide a unit at a time, with a step chosen for
            // it: the slider counts steps and the draft is steps times the step.
            Kind::Int { min: Some(min), max: Some(max), .. } if coarse_step(key).is_some() => {
                let step = coarse_step(key).unwrap_or(1) as f64;
                let shown = self.shown_text(setting).trim().parse::<f64>().ok();
                let value = shown.unwrap_or(current.as_float().unwrap_or(min as f64)).clamp(min as f64, max as f64);
                value_slider(
                    0.0..=((max as f64 / step).floor() as f32),
                    (value / step).round() as f32,
                    1.0,
                    move |v| on_draft(key, (((v as f64 * step).round() as i64).max(min)).to_string()),
                    Some(self.on_submit.clone()),
                    if self.plain_sliders { plain_readout(key, value).unwrap_or_else(|| format!("{}", value.round() as i64)) } else { format!("{}", value.round() as i64) },
                    scale,
                )
            }
            Kind::Int { min: Some(min), max: Some(max), .. } if slides(min as f64, max as f64) => {
                // A drag drafts, and letting go takes the value into the page's
                // draft — the same as typing a number and pressing Enter. The
                // page's Apply is what writes: writing on every step would
                // rewrite the config once per pixel dragged.
                let shown = self.shown_text(setting).trim().parse::<f64>().ok();
                let value = shown.unwrap_or(current.as_float().unwrap_or(min as f64));
                value_slider(
                    min as f32..=max as f32,
                    value.clamp(min as f64, max as f64) as f32,
                    1.0,
                    move |v| on_draft(key, (v.round() as i64).to_string()),
                    Some(self.on_submit.clone()),
                    if self.plain_sliders { plain_readout(key, value).unwrap_or_else(|| format!("{}", value.round() as i64)) } else { format!("{}", value.round() as i64) },
                    scale,
                )
            }
            Kind::Float { min: Some(min), max: Some(max), .. } if slides(min, max) => {
                let shown = self.shown_text(setting).trim().parse::<f64>().ok();
                let value = shown.unwrap_or(current.as_float().unwrap_or(min));
                let step = float_step(min, max);
                value_slider(
                    min as f32..=max as f32,
                    value.clamp(min, max) as f32,
                    step as f32,
                    move |v| on_draft(key, format_float(v as f64, step)),
                    Some(self.on_submit.clone()),
                    if self.plain_sliders { plain_readout(key, value).unwrap_or_else(|| format_float(value, step)) } else { format_float(value, step) },
                    scale,
                )
            }
            // Two fields for one value: an offset, a position, a size.
            // Both edit the same draft, `x, y`, so a pair is applied by
            // Enter and checked exactly as a single number is — through
            // `parse_for` and the catalog's ranges — and a half-typed
            // pair is a draft, never written.
            Kind::Vec2 { .. } => {
                let shown = self.shown_text(setting);
                let (x, y) = split_pair(&shown);
                let field = |placeholder: &'static str, text: String| {
                    text_field(placeholder, &text, ControlWidth::S, scale)
                        .on_submit(self.on_submit.clone())
                };
                let (x_kept, y_kept) = (x.clone(), y.clone());
                field_pair(
                    field("x", x).on_input(move |t| on_draft(key, join_pair(&t, &y_kept))),
                    field("y", y).on_input(move |t| on_draft(key, join_pair(&x_kept, &t))),
                    scale,
                )
            }
            _ => text_field(&placeholder_for(&setting.kind), &self.shown_text(setting), ControlWidth::M, scale)
                .on_input(move |raw| on_draft(key, raw))
                .on_submit(self.on_submit.clone())
                .into(),
        };

        // A colour row shows the colour it names. Reading a hex string and
        // picturing it is not something anyone does reliably, and this is
        // the one control where the value *is* the appearance.
        let control: Element<'a, M> = match setting.kind {
            Kind::Color { .. } | Kind::ColorInt { .. } => row![
                swatch(current.as_text().unwrap_or_default()),
                control,
            ]
            .spacing(spacing::SM)
            .align_y(iced::Alignment::Center)
            .into(),
            _ => control,
        };

        self.wrap(setting, &current, control, source, owned, index, scale)
    }

    /// The row every control sits in: the name (with its help on hover),
    /// the config line it writes, where the value comes from, and the
    /// Reset button when Hyprforge owns the key.
    #[allow(clippy::too_many_arguments)]
    fn wrap(
        &self,
        setting: &'static Setting,
        current: &Value,
        control: Element<'a, M>,
        source: Source,
        owned: bool,
        index: usize,
        scale: FontScale,
    ) -> Element<'a, M> {
        self.wrap_noted(setting, current, control, source, owned, index, scale, plain_note(setting.key).map(str::to_string))
    }

    /// [`Self::wrap`] with a line of plain words under the name, above the
    /// config line: what a control that is built by hand has to say about
    /// itself ("Also German, switch with Super + Space").
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn wrap_noted(
        &self,
        setting: &'static Setting,
        current: &Value,
        control: Element<'a, M>,
        source: Source,
        owned: bool,
        index: usize,
        scale: FontScale,
        note: Option<String>,
    ) -> Element<'a, M> {
        let key = setting.key;
        let on_reset = self.on_reset;

        // The config line and the source, together, and only for someone
        // who asked to see them (`crate::prefs`): the line is what the
        // setting is, the chip says whose it is. Both or neither — the
        // chip on a default is what stops a row claiming a value is the
        // user's when Hyprland is only doing what it does unasked (see
        // the module doc).
        let mut hint = column![].spacing(2.0);
        let mut said = false;
        if let Some(note) = note {
            said = true;
            hint = hint.push(hint_text(note, scale));
        }
        if crate::prefs::show_config_names() {
            said = true;
            hint = hint.push(
                row![
                    config_line(config_text(key, current), scale),
                    chip(source.short_label(), source.tint(), scale),
                ]
                .spacing(spacing::SM)
                .align_y(iced::Alignment::Center),
            );
        }
        if let Some(problem) = self.draft_errors.get(key) {
            said = true;
            hint = hint.push(hint_text(problem.clone(), scale).color(theme::error()));
        }
        let hint: Option<Element<'a, M>> = said.then(|| hint.into());

        let control: Element<'a, M> = if self.show_reset && resettable(owned, setting, current) {
            row![control, secondary_button("Reset").on_press(on_reset(key))]
                .spacing(spacing::SM)
                .align_y(iced::Alignment::Center)
                .into()
        } else {
            control
        };

        // The help moves into a tooltip on the row. It was a line of its
        // own under every label, which made a page of fifty settings
        // mostly explanation; the mockup's rows are one line and a config
        // line, and the text is still one hover — or one search — away.
        let body = setting_row(index, setting.label, hint, control, scale);
        if setting.help.trim().is_empty() {
            return body;
        }
        tooltip(body, help_bubble(setting.help, scale), tooltip::Position::Bottom)
            .gap(spacing::XS)
            .into()
    }
}

/// Whether a row offers Reset: only when Hyprforge writes the value *and*
/// it is not the default. A Reset beside a value that already is the
/// default is a button that visibly does nothing — Layout variant `""`
/// showed one — and a column of them is most of what made the page read
/// as a config editor.
fn resettable(owned: bool, setting: &Setting, current: &Value) -> bool {
    owned && *current != Value::default_for(&setting.kind)
}

/// A row's config line: `key = value`, with an empty value written as
/// `""` — a bare `key = ` reads as a line that failed to draw.
fn config_text(key: &str, value: &Value) -> String {
    // A pair is written as an array, and the line says so — `2, 3` alone
    // isn't what the file holds.
    if let Value::Pair([x, y]) = value {
        return format!("{key} = {{ {}, {} }}", pair_part(*x), pair_part(*y));
    }
    match render_for_edit(value) {
        v if v.is_empty() => format!("{key} = \"\""),
        v => format!("{key} = {v}"),
    }
}

/// A category: its heading, one line on what it covers, and its rows.
///
/// A heading over a striped stack, not a bordered card with dividers:
/// the stripe is what separates the rows now, and a card around them
/// was a second frame doing the same job.
pub fn category_group<'a, M: 'a>(
    label: &str,
    help: &'a str,
    rows: Vec<Element<'a, M>>,
    scale: FontScale,
) -> Element<'a, M> {
    let mut group = column![section_label(label, scale)].spacing(spacing::SM);
    if !help.trim().is_empty() {
        group = group.push(hint_text(help, scale));
    }
    group.push(setting_list(rows)).into()
}

/// Settings almost nobody changes, kept under a group's **More** rather
/// than among the ones people come to the page for. Still found by the
/// page's filter and the search palette, which show them inline.
///
/// A list here rather than a flag in the catalogs: which options are rare
/// is a judgement about this app's pages, not a fact about Hyprland.
const RARE: &[&str] = &[
    "input:kb_model",
    "input:kb_rules",
    "input:kb_file",
    "input:resolve_binds_by_sym",
];

/// Whether a setting goes under its group's **More**.
pub fn is_rare(key: &str) -> bool {
    RARE.contains(&key)
}

/// [`category_group`] with its rare rows under a **More** that opens in
/// place. `more` empty draws exactly what `category_group` does.
pub fn category_group_with_more<'a, M: Clone + 'a>(
    label: &str,
    help: &'a str,
    rows: Vec<Element<'a, M>>,
    more: Vec<Element<'a, M>>,
    open: bool,
    toggle: M,
    scale: FontScale,
) -> Element<'a, M> {
    if more.is_empty() {
        return category_group(label, help, rows, scale);
    }
    let count = more.len();
    let mut group = column![section_label(label, scale)].spacing(spacing::SM);
    if !help.trim().is_empty() {
        group = group.push(hint_text(help, scale));
    }
    if !rows.is_empty() {
        group = group.push(setting_list(rows));
    }
    if open {
        group = group.push(setting_list(more));
        group = group.push(secondary_button("Fewer").on_press(toggle));
    } else {
        group = group.push(secondary_button(format!("More ({count})")).on_press(toggle));
    }
    group.into()
}

/// A setting's help, as a small card under the row it explains.
fn help_bubble<'a, M: 'a>(help: &'a str, scale: FontScale) -> Element<'a, M> {
    container(hint_text(help, scale).color(theme::text()))
        .padding([spacing::XS, spacing::SM])
        .max_width(scale.apply(HELP_BUBBLE_WIDTH))
        .style(|_t: &iced::Theme| container::Style {
            background: Some(iced::Background::Color(surface::card())),
            border: iced::Border {
                radius: density::inner_radius().into(),
                width: 1.0,
                color: surface::card_border(),
            },
            ..container::Style::default()
        })
        .into()
}

/// How wide a help tooltip grows before it wraps.
const HELP_BUBBLE_WIDTH: f32 = 420.0;

/// The widest span a number gets a slider for. Past this a pixel of
/// drag is several units, and typing the number is the better control —
/// a timeout in milliseconds wants a field, a gap in pixels a slider.
const SLIDER_MAX_SPAN: f64 = 400.0;

/// The step of a range that is too wide to slide a unit at a time but reads
/// better slid than typed. Repeat delay runs 1 to 2000 ms: fifty-millisecond
/// steps are forty places along the slider, each a delay a person can tell
/// from its neighbours, and 600 — the default — is one of them.
fn coarse_step(key: &str) -> Option<i64> {
    match key {
        "input:repeat_delay" => Some(50),
        _ => None,
    }
}

/// [`coarse_step`], for a test in another module.
#[cfg(test)]
pub(crate) fn coarse_step_for_test(key: &str) -> Option<i64> {
    coarse_step(key)
}

/// What a slider says beside it on a page that asked for words
/// ([`RowContext::plain_sliders`]): the pointer's speed as how fast against
/// normal, the repeat as a time and a rate, scrolling as a multiple of
/// normal. `None` for a slider with no words, which keeps its number.
pub(crate) fn plain_readout(key: &str, value: f64) -> Option<String> {
    Some(match key {
        "input:sensitivity" => match value {
            v if v <= -0.5 => "Very slow",
            v if v < -0.05 => "Slower",
            v if v <= 0.05 => "Normal",
            v if v < 0.5 => "Faster",
            _ => "Very fast",
        }
        .to_string(),
        "input:repeat_delay" => format!("{} ms", value.round() as i64),
        "input:repeat_rate" => format!("{} a second", value.round() as i64),
        "input:scroll_factor" | "input:touchpad:scroll_factor" => {
            let tenths = (value * 10.0).round() / 10.0;
            if tenths.fract() == 0.0 { format!("{}\u{d7}", tenths as i64) } else { format!("{tenths:.1}\u{d7}") }
        }
        _ => return None,
    })
}

/// Whether a bounded number is better as a slider than a field.
fn slides(min: f64, max: f64) -> bool {
    min.is_finite() && max.is_finite() && max > min && max - min <= SLIDER_MAX_SPAN
}

/// A float slider's step: a hundredth of its span, rounded to a power of
/// ten so the readout shows round numbers — 0.01 over a span of 1, 0.1
/// over a span of 10.
fn float_step(min: f64, max: f64) -> f64 {
    let raw = (max - min) / 100.0;
    10f64.powf(raw.log10().floor())
}

/// A float as its slider step shows it: as many decimals as the step
/// has, so a 0.01 step reads `0.35` and never `0.35000001`.
fn format_float(value: f64, step: f64) -> String {
    let decimals = (-step.log10()).ceil().max(0.0) as usize;
    format!("{value:.decimals$}")
}

/// Whether a set of options reads as a segmented control: three or
/// fewer, each short. A fourth option, or one long label, and the row
/// runs out of room — a dropdown is the honest control then.
fn fits_segments<'s>(labels: impl Iterator<Item = &'s str>) -> bool {
    const MAX_SEGMENTS: usize = 3;
    const MAX_SEGMENT_LABEL: usize = 12;
    let labels: Vec<&str> = labels.collect();
    labels.len() <= MAX_SEGMENTS && labels.iter().all(|l| l.chars().count() <= MAX_SEGMENT_LABEL)
}

/// A settings row: a label on the left, a control on the right.
///
/// Generic over the message type because each module has its own. It
/// lives here because it was written out four times — `desktop.rs`,
/// `session.rs`, `default_apps.rs` and the variant above — identically
/// each time, so a change to the split, the spacing or the label size
/// meant four edits to keep the screens looking like one app. That is
/// the drift CLAUDE.md names when two screens grew their own palettes.
///
/// It and `hyprforge_ui::widgets::row_field` draw the same row now —
/// both are `setting_row` underneath — and differ only in whether the
/// caller passes the scale.
pub fn labelled<'a, M: 'a>(
    label: &'a str,
    control: Element<'a, M>,
    scale: FontScale,
) -> Element<'a, M> {
    // The shared setting row now, like `widgets::row_field`: label at
    // one end, control at the other, capped at a field's width so a
    // stretching control does not squeeze its label. Unstriped, because
    // it is not told its place in a list.
    setting_row(
        1,
        label,
        None,
        container(control).max_width(density::control_width(ControlWidth::L, scale)),
        scale,
    )
}

/// The options a picker should offer, with `current` kept even when it
/// isn't among them.
///
/// A layout or monitor can be perfectly valid and absent from the list —
/// a monitor that's unplugged right now, a layout from a custom XKB
/// tree. A picker that dropped it would show nothing selected, so the
/// next click would replace a working setting with whatever was hit.
pub(crate) fn options_including(known: &[DynChoice], current: &str) -> Vec<DynChoice> {
    let mut options = known.to_vec();
    if !current.is_empty() && !options.iter().any(|c| c.value == current) {
        options.insert(
            0,
            DynChoice {
                value: current.to_string(),
                label: format!("{current} (not installed)"),
            },
        );
    }
    options
}

/// A small filled square of the colour a row names.
///
/// Falls back to nothing drawn rather than to some stand-in colour: a
/// swatch showing the wrong colour would be worse than no swatch, since
/// the whole point of it is to be believed.
fn swatch<'a, M: 'a>(value: &str) -> Element<'a, M> {
    let block = container(column![])
        .width(Length::Fixed(22.0))
        .height(Length::Fixed(22.0));
    match parse_color(value) {
        Some(color) => block
            .style(move |_theme: &iced::Theme| iced::widget::container::Style {
                background: Some(iced::Background::Color(color)),
                border: iced::Border {
                    radius: 4.0.into(),
                    width: 1.0,
                    color: iced::Color::from_rgba(1.0, 1.0, 1.0, 0.2),
                },
                ..Default::default()
            })
            .into(),
        None => block.into(),
    }
}

/// Hyprland's `rgba(rrggbbaa)` / `rgb(rrggbb)` forms. Anything else — a
/// real gradient, `0xAARRGGBB`, a half-typed value — yields `None`.
///
/// Strictness is the point: the shared parser accepts exactly what
/// `hlconfig::model` accepts, so the swatch can never draw a confident
/// colour beside a value the validator is about to refuse.
fn parse_color(value: &str) -> Option<iced::Color> {
    let c = hyprforge_look::Color::parse(value).ok()?;
    Some(iced::Color::from_rgba8(c.r, c.g, c.b, c.a as f32 / 255.0))
}

/// A dropdown entry for a [`Kind::IntEnum`]. Carries the number so the
/// message doesn't have to map a label back to a value — a mapping that
/// breaks the moment two choices share a label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Choice {
    value: i64,
    label: &'static str,
}

impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TextChoice {
    value: &'static str,
    /// What the control says — see [`choice_label`].
    label: &'static str,
}

impl std::fmt::Display for TextChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label)
    }
}

/// What a closed-set text value is called on screen. The catalog holds
/// what Hyprland reads — `dwindle`, `2fg`, `lrm`, `slave` — and a control
/// showing those is showing config. Keyed by setting as well as value,
/// because one word means different things in different settings
/// (`master` is a layout in one and a slot in another). A value with no
/// entry is shown as written, so a choice added to a catalog still draws.
fn choice_label(key: &str, value: &'static str) -> &'static str {
    match (key, value) {
        (_, "") => "Default",
        ("general:layout", "dwindle") => "Spiral",
        ("general:layout", "master") => "Main and stack",
        ("general:layout", "scrolling") => "Scrolling",
        ("general:layout", "monocle") => "One at a time",
        ("input:scroll_method", "2fg") => "Two fingers",
        ("input:scroll_method", "edge") => "Along the edge",
        ("input:scroll_method", "on_button_down") => "While holding a button",
        ("input:scroll_method", "no_scroll") => "Off",
        ("input:accel_profile", "adaptive") => "Adaptive",
        ("input:accel_profile", "flat") => "Flat",
        ("input:touchpad:tap_button_map", "lrm") => "Two fingers right-click",
        ("input:touchpad:tap_button_map", "lmr") => "Two fingers middle-click",
        ("master:new_status", "master") => "The main window",
        ("master:new_status", "slave") => "Part of the stack",
        ("master:new_status", "inherit") => "Like the focused window",
        ("master:new_on_active", "none") => "No",
        ("master:new_on_active", "before") => "Before it",
        ("master:new_on_active", "after") => "After it",
        (_, "left") => "Left",
        (_, "right") => "Right",
        (_, "top") => "Top",
        (_, "bottom") => "Bottom",
        (_, "center") => "Center",
        _ => value,
    }
}

/// What a setting's own control shows for `value`, in words: "On", the
/// option's label, a number as it is. This is what a search result says
/// beside the setting — never the stored literal, which is config and
/// appears only while config names are shown.
///
/// `None` when no honest plain form exists: a colour, an empty text, or a
/// value of a different type than its setting's (which is shown as
/// nothing rather than as a guess). The catalogue carries no units, so a
/// number is the number alone.
pub fn shown_value(setting: &Setting, value: &Value) -> Option<String> {
    match (&setting.kind, value) {
        (Kind::Bool { .. }, Value::Bool(on)) => Some(if *on { "On" } else { "Off" }.to_string()),
        (Kind::IntEnum { choices, .. }, Value::Int(i)) => {
            choices.iter().find(|(v, _)| v == i).map(|(_, label)| label.to_string()).or_else(|| Some(i.to_string()))
        }
        (Kind::TextEnum { choices, .. }, Value::Text(t)) => choices
            .iter()
            .find(|c| **c == t.as_str())
            .map(|c| choice_label(setting.key, c).to_string())
            .or_else(|| (!t.is_empty()).then(|| t.clone())),
        (Kind::Int { .. } | Kind::Gaps { .. }, Value::Int(i)) => Some(i.to_string()),
        (Kind::Float { .. }, Value::Float(f)) => Some(f.to_string()),
        (Kind::Text { .. }, Value::Text(t)) => (!t.is_empty()).then(|| t.clone()),
        (Kind::Vec2 { .. }, Value::Pair([x, y])) => Some(format!("{}, {}", pair_part(*x), pair_part(*y))),
        _ => None,
    }
}

/// How a value is written into a text field. Floats keep their decimal
/// point so a field showing `1` for a float setting can't be mistaken for
/// an integer one.
pub fn render_for_edit(value: &Value) -> String {
    match value {
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) => {
            let s = format!("{f:?}");
            if s.contains('.') {
                s
            } else {
                format!("{s}.0")
            }
        }
        Value::Pair([x, y]) => format!("{}, {}", pair_part(*x), pair_part(*y)),
        Value::Text(s) => s.clone(),
    }
}

/// One number of a pair as typed: `2`, not `2.0` — a pair's numbers are
/// pixels and millimetres, and Hyprland reads either form.
fn pair_part(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{}", f as i64)
    } else {
        f.to_string()
    }
}

/// A pair's draft, `x, y`, as its two fields' text. Split at the first
/// comma, so a stray comma typed into the first field shows up as a
/// parse error under the row rather than vanishing.
fn split_pair(draft: &str) -> (String, String) {
    match draft.split_once(',') {
        Some((x, y)) => (x.trim().to_string(), y.trim().to_string()),
        None => (draft.trim().to_string(), String::new()),
    }
}

fn join_pair(x: &str, y: &str) -> String {
    format!("{x}, {y}")
}

fn placeholder_for(kind: &Kind) -> String {
    match kind {
        Kind::Int { default, .. } | Kind::Gaps { default, .. } => default.to_string(),
        Kind::Float { default, .. } => render_for_edit(&Value::Float(*default)),
        Kind::Text { default: "" } => "not set".to_string(),
        Kind::Text { default } | Kind::Color { default } | Kind::ColorInt { default } => {
            (*default).to_string()
        }
        _ => String::new(),
    }
}

/// Turns what was typed into the type the catalog expects. The error text
/// is what the user sees under the field, so it names the expectation
/// rather than echoing a parser's wording.
pub fn parse_for(kind: &Kind, raw: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    match kind {
        Kind::Int { .. } | Kind::IntEnum { .. } | Kind::Gaps { .. } => trimmed
            .parse::<i64>()
            .map(Value::Int)
            .map_err(|_| "expected a whole number".to_string()),
        Kind::Float { .. } => trimmed
            .parse::<f64>()
            .map(Value::Float)
            .map_err(|_| "expected a number".to_string()),
        Kind::Bool { .. } => trimmed
            .parse::<bool>()
            .map(Value::Bool)
            .map_err(|_| "expected true or false".to_string()),
        // A colour is typed as text; `validate` checks the form, so the
        // same rule applies whether it was typed here or written into the
        // TOML by hand.
        Kind::Color { .. } | Kind::ColorInt { .. } => Ok(Value::Text(trimmed.to_string())),
        Kind::Vec2 { .. } => {
            let (x, y) = split_pair(trimmed);
            match (x.parse::<f64>(), y.parse::<f64>()) {
                (Ok(x), Ok(y)) => Ok(Value::Pair([x, y])),
                _ => Err("expected two numbers".to_string()),
            }
        }
        // Text keeps its surrounding whitespace: a layout list like
        // "us, cz" is the user's to format.
        Kind::Text { .. } | Kind::TextEnum { .. } => Ok(Value::Text(raw.to_string())),
    }
}

/// A line of plain words under a catalogue row drawn on a page for people,
/// where the row would otherwise be a name alone and the name does not say
/// when to touch it. The catalogue's own `help` is written for Advanced's
/// long tail ("Force screen capture to 8 bits per channel"); this is for
/// the person on Sharing who wants to know whether it is their problem.
fn plain_note(key: &str) -> Option<&'static str> {
    match key {
        // Hyprland's default is on: a recorder that cannot take a 10-bit
        // screen's frames records nothing or garbled colour without it.
        "misc:screencopy_force_8b" => Some("Some recorders need this on a 10-bit screen"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VARIANT: Setting = Setting {
        key: "input:kb_variant",
        label: "Layout variant",
        help: "",
        kind: Kind::Text { default: "" },
    };

    /// Layout variant `""`, written by Hyprforge, showed a Reset that could
    /// only put back what was already there.
    /// Every rare key names a real setting: a typo here would quietly
    /// leave an option among the common ones.
    #[test]
    fn every_rare_key_is_a_catalogued_setting() {
        for key in RARE {
            let known = [&hyprforge_input::catalog::CATALOG, &hyprforge_appearance::catalog::CATALOG, &hyprforge_system::catalog::CATALOG]
                .iter()
                .any(|c| c.settings.iter().any(|s| s.key == *key));
            assert!(known, "{key} is in no catalog");
        }
    }

    fn catalogued(key: &str) -> &'static Setting {
        [&hyprforge_input::catalog::CATALOG, &hyprforge_appearance::catalog::CATALOG]
            .iter()
            .find_map(|c| c.settings.iter().find(|s| s.key == key))
            .unwrap_or_else(|| panic!("{key} is in no catalog"))
    }

    // --- pressing and typing through the built row ---------------------------

    /// What a row sent, in the test's own words.
    #[derive(Debug, Clone, PartialEq)]
    enum Sent {
        Set(&'static str, Value),
        Draft(&'static str, String),
        Reset(&'static str),
        Submit,
    }

    /// The right edge of a control in a 900 wide window: a row ends 4 short
    /// of its list.
    const CONTROLS_END: f32 = 900.0 - 4.0;

    /// `key`'s row, built as the pages build it and put in a simulated
    /// window; `f` does what a person does, and what the row sent comes back.
    fn through_a_row(key: &str, f: impl FnOnce(&mut iced_test::Simulator<'_, Sent>, f32)) -> Vec<Sent> {
        density::init(density::Density::Comfortable);
        let setting = catalogued(key);
        let (settings, live, drafts, errors, choices) =
            (Settings::default(), BTreeMap::new(), BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        let ctx = RowContext::<Sent> {
            settings: &settings,
            live: &live,
            drafts: &drafts,
            draft_errors: &errors,
            choices: &choices,
            on_set: Sent::Set,
            on_draft: Sent::Draft,
            on_reset: Sent::Reset,
            on_submit: Sent::Submit,
            plain_sliders: false,
            show_reset: true,
        };
        let mut sim = iced_test::Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(900.0, 400.0),
            ctx.row(setting, 0, FontScale::default()),
        );
        let y = crate::modules::testing::row_y(&mut sim, setting.label);
        f(&mut sim, y);
        sim.into_messages().collect()
    }

    #[test]
    fn pressing_a_catalogue_toggle_sends_the_opposite_value_for_its_key() {
        let sent = through_a_row("input:natural_scroll", |sim, y| {
            // The switch is 48 wide at the end of the row.
            crate::modules::testing::press_at(sim, iced::Point::new(CONTROLS_END - 24.0, y));
        });
        assert_eq!(sent, vec![Sent::Set("input:natural_scroll", Value::Bool(true))]);
    }

    #[test]
    fn choosing_from_a_catalogue_dropdown_sends_that_choice_for_its_key() {
        let sent = through_a_row("general:layout", |sim, y| {
            let at = |dy: f32| iced::Point::new(CONTROLS_END - 60.0, y + dy);
            crate::modules::testing::press_at(sim, at(0.0));
            // The list opens under the field, 36 an option: the second.
            crate::modules::testing::press_at(sim, at(18.0 + 36.0 + 18.0));
        });
        let layouts = &hyprforge_appearance::catalog::CATALOG
            .settings
            .iter()
            .find(|s| s.key == "general:layout")
            .map(|s| match s.kind {
                Kind::TextEnum { choices, .. } => choices,
                _ => unreachable!("a layout is one of a few words"),
            })
            .unwrap();
        assert_eq!(sent, vec![Sent::Set("general:layout", Value::Text(layouts[1].to_string()))]);
    }

    #[test]
    fn typing_in_a_catalogue_text_field_drafts_each_edit_and_enter_commits() {
        use iced::keyboard::{key::Named, Key};
        let sent = through_a_row("input:kb_variant", |sim, y| {
            crate::modules::testing::press_at(sim, iced::Point::new(CONTROLS_END - 120.0, y));
            let _ = sim.typewrite("a");
            let _ = sim.tap_key(Key::Named(Named::Enter));
        });
        assert_eq!(
            sent,
            vec![Sent::Draft("input:kb_variant", "a".into()), Sent::Submit],
            "an edit is a draft, and Enter is what commits it"
        );
    }

    /// A search result says what the setting's own control would show —
    /// "On", the option's label, the number — and never the literal the
    /// file holds (`true`, `dwindle`).
    #[test]
    fn a_results_value_is_what_its_control_shows_not_the_stored_literal() {
        let natural = catalogued("input:natural_scroll");
        assert_eq!(shown_value(natural, &Value::Bool(true)).as_deref(), Some("On"));
        assert_eq!(shown_value(natural, &Value::Bool(false)).as_deref(), Some("Off"));
        let layout = catalogued("general:layout");
        assert_eq!(shown_value(layout, &Value::Text("dwindle".into())).as_deref(), Some("Spiral"));
        let gaps = catalogued("general:gaps_in");
        assert_eq!(shown_value(gaps, &Value::Int(5)).as_deref(), Some("5"));
        // A value of the wrong type for its setting is nothing, not a guess.
        assert_eq!(shown_value(natural, &Value::Int(1)), None);
        assert_eq!(shown_value(&VARIANT, &Value::Text(String::new())), None, "empty text is not a value");
    }

    #[test]
    fn reset_is_offered_only_for_a_value_that_differs_from_the_default() {
        assert!(!resettable(true, &VARIANT, &Value::Text(String::new())), "already the default");
        assert!(resettable(true, &VARIANT, &Value::Text("intl".into())));
        assert!(!resettable(false, &VARIANT, &Value::Text("intl".into())), "not ours to reset");
    }

    #[test]
    fn a_colour_swatch_reads_both_hyprland_forms() {
        let c = parse_color("rgba(bd93f9ff)").unwrap();
        assert!((c.r - 0xbd as f32 / 255.0).abs() < 1e-6);
        assert!((c.a - 1.0).abs() < 1e-6);

        let c = parse_color("rgb(282a36)").unwrap();
        assert!((c.b - 0x36 as f32 / 255.0).abs() < 1e-6);
        assert!((c.a - 1.0).abs() < 1e-6, "rgb() is fully opaque");
    }

    #[test]
    fn alpha_is_read_from_the_last_pair() {
        let c = parse_color("rgba(1a1a1a80)").unwrap();
        assert!((c.a - 128.0 / 255.0).abs() < 0.01, "got {}", c.a);
    }

    /// A swatch showing the wrong colour is worse than no swatch, so
    /// anything unrecognised draws nothing rather than guessing.
    #[test]
    fn an_unparseable_colour_yields_no_swatch() {
        // `rgba(bd93f9)` is six digits where eight are required — the exact
        // mismatch `hlconfig::model` refuses, so the swatch must refuse it too.
        for bad in ["", "rgba(", "rgba(zzzzzzzz)", "0xffbd93f9", "rgba(bd93f9)", "rgb(282a36ff)", "ffbd93f9 0deg"] {
            assert!(parse_color(bad).is_none(), "{bad} should not parse");
        }
    }

    /// A half-typed colour must not panic the view — it renders every
    /// frame, including mid-keystroke.
    #[test]
    fn a_partially_typed_colour_is_harmless() {
        for partial in ["r", "rgba", "rgba(", "rgba(bd", "rgba(bd93f9f"] {
            assert!(parse_color(partial).is_none(), "{partial}");
        }
    }

    #[test]
    fn a_whole_float_keeps_its_decimal_point() {
        assert_eq!(render_for_edit(&Value::Float(1.0)), "1.0");
        assert_eq!(render_for_edit(&Value::Float(0.5)), "0.5");
    }

    /// The two fields' draft reads back as the pair, either number may
    /// be fractional or negative, and anything short of two numbers is a
    /// draft error rather than a half-written pair.
    #[test]
    fn a_pair_draft_parses_as_two_numbers_and_shows_as_typed() {
        let kind = Kind::Vec2 { default: (0.0, 0.0), min: (-250.0, -250.0), max: (250.0, 250.0) };
        assert_eq!(parse_for(&kind, " 4, -2.5 "), Ok(Value::Pair([4.0, -2.5])));
        assert_eq!(parse_for(&kind, "4, ").unwrap_err(), "expected two numbers");
        assert!(parse_for(&kind, "4").is_err());
        assert_eq!(render_for_edit(&Value::Pair([4.0, -2.5])), "4, -2.5");
        assert_eq!(split_pair("4, -2.5"), ("4".to_string(), "-2.5".to_string()));
        assert_eq!(join_pair("4", ""), "4, ");
        assert_eq!(config_text("decoration:shadow:offset", &Value::Pair([4.0, 0.0])), "decoration:shadow:offset = { 4, 0 }");
    }

    #[test]
    fn gaps_parse_as_whole_numbers() {
        let kind = Kind::Gaps { default: 5, min: Some(0), max: Some(200) };
        assert_eq!(parse_for(&kind, " 12 "), Ok(Value::Int(12)));
        assert!(parse_for(&kind, "12.5").is_err());
    }

    /// A monitor that's unplugged right now, or a layout from a custom
    /// XKB tree, is still a valid setting. A picker that dropped it would
    /// show nothing selected, so the next click would replace a working
    /// value with whatever was hit.
    #[test]
    fn a_picker_keeps_a_value_it_does_not_recognise() {
        let known = vec![
            DynChoice { value: "eDP-2".into(), label: "eDP-2".into() },
            DynChoice { value: "DP-3".into(), label: "DP-3".into() },
        ];
        let options = options_including(&known, "HDMI-A-1");
        assert_eq!(options.len(), 3);
        assert_eq!(options[0].value, "HDMI-A-1", "kept, and first so it's visible");
        assert!(options[0].label.contains("not installed"), "and marked as absent");
    }

    #[test]
    fn a_recognised_value_is_not_duplicated_or_relabelled() {
        let known = vec![DynChoice { value: "eDP-2".into(), label: "eDP-2".into() }];
        let options = options_including(&known, "eDP-2");
        assert_eq!(options.len(), 1);
        assert_eq!(options[0].label, "eDP-2");
    }

    #[test]
    fn an_empty_value_adds_no_entry() {
        let known = vec![DynChoice { value: "eDP-2".into(), label: "eDP-2".into() }];
        assert_eq!(options_including(&known, "").len(), 1);
    }

    #[test]
    fn an_empty_value_is_written_as_empty_quotes() {
        assert_eq!(config_text("input:kb_variant", &Value::Text(String::new())), "input:kb_variant = \"\"");
        assert_eq!(config_text("general:gaps_in", &Value::Int(5)), "general:gaps_in = 5");
    }

    /// The three chips share a colour, so their words are the only thing
    /// telling "Hyprforge writes this" from "your config says this" from
    /// "nobody set it" — and a row that blurs those lies about what is
    /// running (see the module doc).
    #[test]
    fn the_three_sources_have_distinct_labels() {
        let labels = [Source::Owned, Source::UserConfig, Source::Default].map(Source::short_label);
        let unique: std::collections::HashSet<_> = labels.iter().collect();
        assert_eq!(unique.len(), 3);
    }

    /// A gap in pixels gets a slider; a timeout in milliseconds, where a
    /// pixel of drag would be several units, keeps its field. So does
    /// anything without both ends, which a slider cannot draw.
    #[test]
    fn only_a_short_bounded_range_gets_a_slider() {
        assert!(slides(0.0, 50.0));
        assert!(slides(-1.0, 1.0));
        assert!(!slides(0.0, 10_000.0));
        assert!(!slides(5.0, 5.0), "no range to slide over");
        assert!(!slides(0.0, f64::INFINITY));
    }

    /// A float slider moves in round steps and says so without float
    /// noise — `0.35`, never `0.35000001`.
    #[test]
    fn a_float_slider_steps_and_reads_in_round_numbers() {
        assert_eq!(float_step(0.0, 1.0), 0.01);
        assert_eq!(float_step(-1.0, 1.0), 0.01);
        assert_eq!(float_step(0.0, 10.0), 0.1);
        assert_eq!(format_float(0.35000001, 0.01), "0.35");
        assert_eq!(format_float(3.0, 0.1), "3.0");
    }

    /// Three short options fit a row as segments; a fourth, or one long
    /// label, and they would not.
    #[test]
    fn only_a_few_short_options_become_segments() {
        assert!(fits_segments(["Off", "Always", "Fullscreen"].into_iter()));
        assert!(!fits_segments(["a", "b", "c", "d"].into_iter()));
        assert!(!fits_segments(["Off", "Keep fullscreen and focus behind it"].into_iter()));
    }
}
