//! Keyboard, pointer and touchpad settings: the two pages Keyboard and
//! mouse and More keyboard and mouse settings.
//!
//! The state and the saving are [`super::catalog_screen`], shared with
//! System. What's here is what is actually about input: the catalogue, the
//! files, the pickers built from the XKB data installed on this machine, and
//! the two pages — which are not hand-laid-out but asked of
//! [`crate::placement`], so a key the catalogue gains is drawn on its own.

pub use super::catalog_screen::Message;
use super::catalog_screen::{Catalogued, CatalogScreen, Failure, Installed, NOT_ACCEPTED, NOT_PUT_BACK, NOT_SAVED};
use super::kb_layouts::{self as kb, Current, Edit, KbGroup, Typed};
use super::reveal;
use super::setting_rows::{options_including, DynChoice};
use crate::dialog::OpenDialog;
use crate::module::SearchEntry;
#[cfg(test)]
use crate::module::SettingsModule;
use crate::placement::{self, Section};
use crate::places::Page;
use crate::states::plural;
#[cfg(test)]
use crate::states::Reading;
use hyprforge_core::hlconfig::import::Live;
use hyprforge_core::hlconfig::{Catalog, Settings, Value};
use hyprforge_core::lua_setup::{Placement, SetupError, SetupPlan};
use hyprforge_input::catalog::{self, CATALOG};
#[cfg(test)]
use hyprforge_input::devices::Plugged;
use hyprforge_ui::density::ControlWidth;
use hyprforge_ui::theme::{spacing, FontScale};
use hyprforge_ui::widgets::{
    config_line, dropdown, hint_text, picker_list, search_field, secondary_button, section_heading, setting_list, toggle,
    FormDialog, LinkRow, PickerChoice, SettingRow, PICKER_LIST_HEIGHT_BASE,
};
use iced::widget::{column, container};
use iced::{Element, Length};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub type InputModule = CatalogScreen<Input>;

pub struct Input;

/// What both pages say, in place of every row, when `input.toml` will not
/// parse. Apply never writes over it.
const UNREADABLE: &str = "Couldn't read your keyboard and mouse settings";

/// The mouse's acceleration: a switch here, though the key has three values.
const ACCELERATION: &str = "input:accel_profile";

/// The first view's row for the layouts after the first, and its dialog's title.
const OTHER_LAYOUTS: &str = "Other layouts";

/// The row over a config Hyprland cannot take these settings through.
const NOT_IN_USE: &str = "Hyprland isn't using these settings yet";

impl Catalogued for Input {
    const SUBJECT: &'static str = "input settings";
    const STORE: &'static str = "input.toml";
    const READS_DEVICES: bool = true;
    const PLAIN_SLIDERS: bool = true;

    /// Focus follows the pointer, and the long tail that was Fine-tuning:
    /// drawn on Advanced, among System's rows ([`placement::ON_ADVANCED`]).
    fn elsewhere() -> &'static [&'static str] {
        placement::ON_ADVANCED.as_slice()
    }

    fn catalog() -> &'static Catalog {
        &CATALOG
    }

    fn require_line() -> &'static str {
        hyprforge_input::setup::REQUIRE_LINE
    }

    fn placement() -> Placement {
        hyprforge_input::setup::PLACEMENT
    }

    fn toml_path() -> PathBuf {
        hyprforge_core::paths::input_toml_path()
    }

    fn lua_path() -> PathBuf {
        hyprforge_core::paths::input_lua_path()
    }

    fn generate(settings: &Settings) -> String {
        hyprforge_input::apply::generate(settings)
    }

    fn apply(lua_path: &Path, settings: &Settings) -> Result<(), String> {
        hyprforge_input::apply::apply(lua_path, settings).map_err(|e| e.to_string())
    }

    fn install(hyprland_lua: &Path) -> Result<SetupPlan, SetupError> {
        hyprforge_input::setup::install(hyprland_lua)
    }

    fn discover() -> Installed {
        Installed {
            xkb: hyprforge_input::xkb::catalogue(),
            monitors: hyprforge_core::monitors::connector_names(),
        }
    }

    /// Keyboard layouts, variants and models from the installed XKB data,
    /// and the connected monitors.
    ///
    /// Variants depend on the chosen layout — the rules file lists over
    /// 400 and only a handful belong to any one layout — so this is
    /// rebuilt whenever the layout could have changed rather than
    /// computed once.
    ///
    /// Every entry is named, never coded: "English (US)", and the code is
    /// the row's config line, shown only with config names.
    fn choices(
        settings: &Settings,
        live: &BTreeMap<&'static str, Live>,
        installed: &Installed,
    ) -> BTreeMap<&'static str, Vec<DynChoice>> {
        let mut choices = BTreeMap::new();
        if !installed.monitors.is_empty() {
            choices.insert(
                "input:touchdevice:output",
                installed
                    .monitors
                    .iter()
                    .map(|name| DynChoice { value: name.clone(), label: name.clone() })
                    .collect(),
            );
        }
        if installed.xkb.layouts.is_empty() {
            return choices;
        }

        let entries = |list: &[hyprforge_input::xkb::Entry]| -> Vec<DynChoice> {
            list.iter()
                .map(|e| DynChoice { value: e.code.clone(), label: e.description.clone() })
                .collect()
        };
        choices.insert("input:kb_layout", entries(&installed.xkb.layouts));
        // The model nobody chose is "Default", selectable: an empty selection
        // would draw a blank box, and could not be gone back to.
        let mut models = entries(&installed.xkb.models);
        models.insert(0, DynChoice { value: String::new(), label: "Default".to_string() });
        choices.insert("input:kb_model", models);

        let layout = settings
            .get("input:kb_layout")
            .and_then(|v| v.as_text().map(str::to_string))
            .or_else(|| {
                live.get("input:kb_layout")
                    .and_then(|l| l.value.as_text().map(str::to_string))
            })
            .unwrap_or_default();
        // The variant row is the **first** layout's: with `us,de` it offers
        // `us`'s, and each other layout's variant is chosen in the picker that
        // added it.
        let first = layout.split(',').next().unwrap_or_default();
        let variants = installed.xkb.variants_for(first.trim());
        // No variants for this layout is a real answer, and an empty
        // dropdown is not a control — the row falls back to a text field.
        if !variants.is_empty() {
            let mut list = entries(&variants);
            // A blank variant is every layout's default and has to be
            // selectable, or the field becomes one-way.
            list.insert(
                0,
                DynChoice { value: String::new(), label: "Default".to_string() },
            );
            choices.insert("input:kb_variant", list);
        }
        choices
    }
}

// --- the two pages ---------------------------------------------------------

/// Lists a gap apart: the links, then the rows.
fn stacked_lists<'a>(blocks: Vec<Element<'a, Message>>, scale: FontScale) -> Element<'a, Message> {
    column(blocks).spacing(scale.apply(24.0)).width(Length::Fill).into()
}

impl InputModule {
    /// The names of the keyboard layouts in use, for the Devices page's row:
    /// what is *stored* (or, failing that, what Hyprland is running) said by
    /// name. `None` until they are known and when the XKB data would not read,
    /// so the row says nothing rather than a code.
    pub(crate) fn keyboard_layout_names(&self) -> Option<Vec<String>> {
        if self.installed.xkb.layouts.is_empty() {
            return None;
        }
        let codes = self
            .staged
            .applied()
            .get("input:kb_layout")
            .and_then(|v| v.as_text().map(str::to_string))
            .or_else(|| self.live.get("input:kb_layout").and_then(|l| l.value.as_text().map(str::to_string)))?;
        let names: Vec<String> = codes
            .split(',')
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(|code| {
                self.installed
                    .xkb
                    .layouts
                    .iter()
                    .find(|l| l.code == code)
                    .map_or_else(|| code.to_string(), |l| l.description.clone())
            })
            .collect();
        (!names.is_empty()).then_some(names)
    }

    /// The one row both pages are while `input.toml` will not parse.
    fn unreadable_row(&self, scale: FontScale) -> Option<Element<'_, Message>> {
        let why = self.store_unreadable.as_ref()?;
        let line = SettingRow::new(UNREADABLE, scale).hint(hint_text(why.clone(), scale));
        Some(setting_list(vec![line.into()]).into())
    }

    /// The one row a failed Apply leaves at the top of both pages: not
    /// written, or written and not taken (the file is put back). The reason
    /// is Hyprland's or the file's own words, shown with config names only.
    fn failure_row(&self, scale: FontScale) -> Option<Element<'_, Message>> {
        let (said, reason) = match self.failure.as_ref()? {
            Failure::Unsaved(reason) => (NOT_SAVED, reason),
            Failure::Refused(reason) => (NOT_ACCEPTED, reason),
            Failure::Unrestored(reason) => (NOT_PUT_BACK, reason),
        };
        let mut line = SettingRow::new(said, scale);
        if crate::prefs::show_config_names() {
            line = line.hint(config_line(reason.lines().next().unwrap_or_default().to_string(), scale));
        }
        Some(setting_list(vec![line.into()]).into())
    }

    /// Whether a change waiting — a staged difference or typed text — is on
    /// More keyboard and mouse settings: the dot on the link to it.
    ///
    /// `kb_variant` is the one key on both: the first layout's variant is the
    /// second page's Layout variant, and every other layout's is in the first
    /// page's Other layouts. A change to it lights the dot only when the
    /// *first* layout's variant is what changed.
    pub(crate) fn more_page_has_changes(&self) -> bool {
        self.any_change_where(|key| {
            key != kb::VARIANT && placement::input_place(key, &self.plugged).page == Page::MoreKeyboardAndMouse
        }) || self.first_variant_changed()
    }

    /// The layouts `settings` makes, each with its variant: a key it does not
    /// hold is what Hyprland runs, as the rows show it. A draft that changes
    /// only the variant holds no layout of its own.
    fn layouts_in(&self, settings: &Settings) -> kb::Layouts {
        let text = |key: &str| {
            settings
                .get(key)
                .and_then(|v| v.as_text().map(str::to_string))
                .or_else(|| self.live.get(key).and_then(|l| l.value.as_text().map(str::to_string)))
                .unwrap_or_default()
        };
        kb::Layouts::parse(&text(kb::LAYOUT), &text(kb::VARIANT))
    }

    /// The layouts as stored, each with its variant.
    fn stored_layouts(&self) -> kb::Layouts {
        self.layouts_in(self.staged.applied())
    }

    /// Whether the layouts after the first differ from what is stored, each
    /// with its variant: the dot on Other layouts.
    fn other_layouts_changed(&self) -> bool {
        self.store_unreadable.is_none() && self.layouts_in(self.staged.draft()).others() != self.stored_layouts().others()
    }

    /// Whether the first layout's variant differs from what is stored.
    fn first_variant_changed(&self) -> bool {
        // No layout at all is a first layout with no variant.
        let first = |l: kb::Layouts| l.first().map(|(_, v)| v.clone()).unwrap_or_default();
        self.store_unreadable.is_none() && first(self.layouts_in(self.staged.draft())) != first(self.stored_layouts())
    }

    /// While the config is not a Lua one nothing runs what is written: one row
    /// saying so in plain words, linking to Set up. The two pages no longer draw
    /// the setup notice, and a "Saved" over a config that will never read it
    /// would be untrue. The technical sentence (the `.conf` format, `require()`)
    /// is for someone who asked to see config names.
    fn setup_row(&self, scale: FontScale) -> Option<Element<'_, Message>> {
        let technical = super::setup_notice::headline(&self.config, Self::subject())?;
        let mut row = LinkRow::new(NOT_IN_USE, Message::Open(Page::SetUp), scale);
        if crate::prefs::show_config_names() {
            row = row.hint(config_line(technical, scale));
        }
        Some(setting_list(vec![row.into()]).into())
    }

    fn subject() -> &'static str {
        <Input as Catalogued>::SUBJECT
    }

    /// One catalogue key as its row, outlined while a search result is
    /// still pointing at it.
    fn placed_row(&self, key: &'static str, index: usize, scale: FontScale, now: Instant) -> Option<Element<'_, Message>> {
        let setting = CATALOG.settings.iter().find(|s| s.key == key)?;
        let mut rows = self.rows();
        // A row is put back by choosing its value; "Reset" is Advanced's, as
        // it is for every row of System's there.
        rows.show_reset = placement::input_place(key, &self.plugged).page == Page::Advanced;
        let row = rows.row(setting, index, scale);
        Some(self.outlined(row, key, now))
    }

    /// `row`, outlined while a search result or a closing dialog points at `id`.
    fn outlined<'a>(&self, row: Element<'a, Message>, id: &'static str, now: Instant) -> Element<'a, Message> {
        reveal::outline(row, reveal::is_outlined(&self.highlight, id, now))
    }

    /// The row or rows one placed key is drawn as. Most keys are one row;
    /// the three that are not are the keyboard's lists, drawn by
    /// `modules::kb_layouts`' rules: the layout (a name, and the others in
    /// its hint), the variant (with the other layouts and the button that adds
    /// one), and the options (three rows, each one kind of option).
    fn rows_for_key(&self, key: &'static str, index: usize, scale: FontScale, now: Instant) -> Vec<Element<'_, Message>> {
        match key {
            kb::LAYOUT => vec![self.outlined(self.keyboard_layout_row(index, scale), key, now)],
            kb::VARIANT => self.layout_rows(index, scale, now),
            kb::OPTIONS => self.option_rows(index, scale, now),
            ACCELERATION => vec![self.outlined(self.acceleration_row(index, scale), key, now)],
            _ => self.placed_row(key, index, scale, now).into_iter().collect(),
        }
    }

    /// The rows of `page`'s `section` that are drawn: every key the tables
    /// place there whose device is not known to be absent.
    fn placed_rows(&self, page: Page, section: Option<Section>, scale: FontScale, now: Instant) -> Vec<Element<'_, Message>> {
        let mut rows = Vec::new();
        for key in placement::drawn_keys(page, section, &self.plugged) {
            let at = rows.len();
            rows.extend(self.rows_for_key(key, at, scale, now));
        }
        rows
    }

    /// Speed up with faster movement: `accel_profile` as a switch. Off is
    /// `flat`; on is whatever else the key held — `adaptive`, or the device's
    /// own default, which for a mouse is adaptive — and "Default / Adaptive /
    /// Flat" was a choice between two names for the same thing and its
    /// opposite.
    ///
    /// Turned back on, the row goes back to what is stored if that was on,
    /// so off-then-on is no change; else it stops writing the key, unless
    /// the person's own config is what turned it off — then only writing
    /// `adaptive` over it turns it on.
    fn acceleration_row(&self, index: usize, scale: FontScale) -> Element<'_, Message> {
        let Some(setting) = catalog::get(ACCELERATION) else { return column![].into() };
        let mut rows = self.rows();
        rows.show_reset = false;
        let (current, source) = rows.effective(setting);
        let on = current.as_text() != Some("flat");
        let back_on = self.acceleration_on();
        let control = toggle(on, scale)
            .on_toggle(move |on| if on { back_on.clone() } else { Message::Set(ACCELERATION, Value::Text("flat".to_string())) })
            .into();
        rows.wrap_noted(setting, &current, control, source, rows.owns(ACCELERATION), index, scale, None)
    }

    /// What turning Speed up with faster movement on sends: see
    /// [`Self::acceleration_row`].
    fn acceleration_on(&self) -> Message {
        let stored = self.staged.applied().get(ACCELERATION).and_then(|v| v.as_text().map(str::to_string));
        let theirs_off = self.live.get(ACCELERATION).is_some_and(|l| l.set && l.value.as_text() == Some("flat"));
        match stored {
            Some(value) if value != "flat" => Message::Set(ACCELERATION, Value::Text(value)),
            _ if theirs_off => Message::Set(ACCELERATION, Value::Text("adaptive".to_string())),
            _ => Message::Reset(ACCELERATION),
        }
    }

    // --- the keyboard's own rows ---------------------------------------------

    /// What a layout is called: the rules file's name for it, or its code
    /// when this machine's list does not know it.
    fn layout_name(&self, code: &str) -> String {
        self.installed.xkb.layouts.iter().find(|l| l.code == code).map_or_else(|| code.to_string(), |l| l.description.clone())
    }

    /// How the layouts are switched, in words: the chosen `grp:` option's
    /// name, or all of them if a hand-written string has more than one. `None`
    /// while no switch key is set.
    fn switch_words(&self) -> Option<String> {
        let options = &self.installed.xkb.options;
        match self.kb_options().get(KbGroup::Switch) {
            Current::Nothing => None,
            Current::One(code) => Some(kb::option_words(KbGroup::Switch, &code, options)),
            Current::Several(codes) => {
                Some(codes.iter().map(|c| kb::option_words(KbGroup::Switch, c, options)).collect::<Vec<_>>().join(" or "))
            }
        }
    }

    /// Keyboard layout, on the first page: the **first** layout, by its name.
    /// The others are the Other layouts row under it, and this row
    /// only says they are there. With no list of layouts to choose from (the
    /// rules not read yet, or unreadable) it is the catalogue's own text
    /// field, as it has always been — holding the whole list.
    fn keyboard_layout_row(&self, index: usize, scale: FontScale) -> Element<'_, Message> {
        let mut rows = self.rows();
        // Put back by choosing, as every row on these two pages is.
        rows.show_reset = false;
        let (Some(setting), Some(known)) = (catalog::get(kb::LAYOUT), self.choices.get(kb::LAYOUT)) else {
            // No list to choose from (or, impossibly, no such key): the text field.
            return match catalog::get(kb::LAYOUT) {
                Some(setting) => rows.row(setting, index, scale),
                None => column![].into(),
            };
        };
        let (current, source) = rows.effective(setting);
        let first = self.layouts().first().map(|(l, _)| l.clone()).unwrap_or_default();
        let options = options_including(known, &first);
        let selected = options.iter().find(|c| c.value == first).cloned();
        let control = dropdown(options, selected, |c: DynChoice| Message::Keyboard(Edit::FirstLayout(c.value)), ControlWidth::M, scale);
        // The other layouts are the row under this one, which names them.
        rows.wrap_noted(setting, &current, control, source, rows.owns(kb::LAYOUT), index, scale, None)
    }

    /// One other layout's row in the Other layouts dialog: its name, its
    /// variant as the hint, the dot while it is not stored, and a quiet Remove
    /// at the right edge, where every control is. Always drawn, not under the
    /// pointer: a keyboard reaches it.
    fn other_layout_row(&self, at: usize, code: &str, variant: &str, waiting: bool, scale: FontScale, now: Instant) -> Element<'_, Message> {
        let mut line = SettingRow::new(self.layout_name(code), scale).waiting(waiting);
        let mut lines: Vec<Element<'_, Message>> = Vec::new();
        if !variant.is_empty() {
            let words = self
                .installed
                .xkb
                .variants_for(code)
                .into_iter()
                .find(|e| e.code == variant)
                .map_or_else(|| variant.to_string(), |e| kb::variant_words(&e.description));
            lines.push(hint_text(words, scale).into());
        }
        if crate::prefs::show_config_names() {
            lines.push(config_line(if variant.is_empty() { code.to_string() } else { format!("{code}({variant})") }, scale).into());
        }
        if !lines.is_empty() {
            line = line.hint(column(lines).spacing(2.0));
        }
        line = line.control(secondary_button("Remove").on_press(Message::Keyboard(Edit::RemoveLayout(at + 1))));
        let others = self.layouts().others().len();
        let id = kb::ROW_OTHER.get(at).copied().unwrap_or(kb::ROW_ADD);
        let newest = at + 1 == others && reveal::is_outlined(&self.highlight, kb::ROW_NEWEST, now);
        reveal::outline(line.into(), newest || reveal::is_outlined(&self.highlight, id, now))
    }

    /// Layout variant, the first layout's: the row `kb_variant` is drawn as
    /// on More keyboard and mouse settings. The other layouts, each with its
    /// variant, are the first view's Other layouts and its dialog.
    ///
    /// The lists as stored are shown as XKB reads them and **never rewritten
    /// by being drawn**: a variant list that does not line up is read by
    /// position, and what is on screen is what it means.
    ///
    /// Rules that could not be read draw nothing here: the first view's Other
    /// layouts row says so, and there is no list to choose a variant from.
    fn layout_rows(&self, index: usize, scale: FontScale, now: Instant) -> Vec<Element<'_, Message>> {
        let Some(variant_setting) = catalog::get(kb::VARIANT) else { return Vec::new() };
        let mut rows = self.rows();
        rows.show_reset = false;
        let mut out: Vec<Element<'_, Message>> = Vec::new();
        if self.rules_unreadable() {
            return out;
        }
        if self.installed.xkb.layouts.is_empty() {
            // Not read yet: the catalogue's text field, as before.
            out.push(self.outlined(rows.row(variant_setting, index, scale), kb::VARIANT, now));
            return out;
        }
        let first_variant = self.layouts().first().map(|(_, v)| v.clone()).unwrap_or_default();
        // The first layout's variants, and Default. A stored variant the list
        // does not have is shown as itself, and a layout with none is offered
        // no row.
        let mut known = self.choices.get(kb::VARIANT).cloned().unwrap_or_default();
        if known.is_empty() && !first_variant.is_empty() {
            known.push(DynChoice { value: String::new(), label: "Default".to_string() });
        }
        if !known.is_empty() {
            let (current, source) = rows.effective(variant_setting);
            let options = options_including(&known, &first_variant);
            let selected = options.iter().find(|c| c.value == first_variant).cloned();
            let control = dropdown(options, selected, |c: DynChoice| Message::Keyboard(Edit::FirstVariant(c.value)), ControlWidth::M, scale);
            let row = rows.wrap_noted(variant_setting, &current, control, source, rows.owns(kb::VARIANT), index, scale, None);
            out.push(self.outlined(row, kb::VARIANT, now));
        }
        out
    }

    /// Other layouts, on the first view under Keyboard layout: one row
    /// however many there are, so adding one never pushes the rows below it
    /// down. Its hint names them; its button is Add a layout while there are
    /// none (the picker alone) and Change once there are (the Other layouts
    /// dialog, where each has its Remove). The dot while the list differs
    /// from what is stored.
    fn other_layouts_row(&self, scale: FontScale, now: Instant) -> Element<'_, Message> {
        let mut line = SettingRow::new(OTHER_LAYOUTS, scale).waiting(self.other_layouts_changed());
        let names: Vec<String> = self.layouts().others().iter().map(|(code, _)| self.layout_name(code)).collect();
        if self.rules_unreadable() {
            // Named by code where there are no words for them, and nothing to press.
            let mut said = "Couldn't read the keyboard list".to_string();
            if let Some(names) = kb::others_phrase(&names, None) {
                said = format!("{names} \u{b7} {said}");
            }
            line = line.hint(hint_text(said, scale)).control(secondary_button(if names.is_empty() { "Add a layout" } else { "Change" }));
            return self.outlined(line.into(), kb::ROW_ADD, now);
        }
        let read = !self.installed.xkb.layouts.is_empty();
        if names.is_empty() {
            let button = secondary_button("Add a layout").on_press_maybe(read.then_some(Message::Keyboard(Edit::OpenPicker)));
            line = line.control(button);
        } else {
            line = line
                .hint(hint_text(kb::others_phrase(&names, self.switch_words().as_deref()).unwrap_or_default(), scale))
                .control(secondary_button("Change").on_press_maybe(read.then_some(Message::Keyboard(Edit::OpenLayouts))));
        }
        self.outlined(line.into(), kb::ROW_ADD, now)
    }

    /// Switch layouts with (only with two or more layouts), Caps Lock key and
    /// Compose key: the rows `kb_options` is drawn as. Each reads and writes
    /// **one kind of option** in the string and leaves every other part of it
    /// as it was. Rules that could not be read draw none of them (the one
    /// row above says so, and nothing can be chosen from a list that is not
    /// there). A string with parts none of them models has one more row, the
    /// catalogue's own text field, drawn only while config names are shown —
    /// those parts survive Apply whether or not it is.
    fn option_rows(&self, index: usize, scale: FontScale, now: Instant) -> Vec<Element<'_, Message>> {
        if self.rules_unreadable() {
            return Vec::new();
        }
        let known = &self.installed.xkb.options;
        let options = self.kb_options();
        let two_layouts = self.layouts().list.len() >= 2;
        let mut out: Vec<Element<'_, Message>> = Vec::new();
        for (group, label, id) in [
            (KbGroup::Switch, "Switch layouts with", kb::ROW_SWITCH),
            (KbGroup::Caps, "Caps Lock key", kb::ROW_CAPS),
            (KbGroup::Compose, "Compose key", kb::ROW_COMPOSE),
        ] {
            if group == KbGroup::Switch && !two_layouts {
                continue;
            }
            let mut line = SettingRow::new(label, scale);
            let current = options.get(group);
            let (offered, chosen) = kb::choices(group, &current, known);
            let control = dropdown(offered, Some(chosen), move |c: kb::KbChoice| Message::Keyboard(Edit::Option(group, c.pick)), ControlWidth::M, scale);
            // The codes are config: only with config names.
            if crate::prefs::show_config_names() {
                let codes = match &current {
                    Current::Nothing => None,
                    Current::One(c) => Some(c.clone()),
                    Current::Several(cs) => Some(cs.join(",")),
                };
                if let Some(codes) = codes {
                    line = line.hint(config_line(codes, scale));
                }
            }
            out.push(self.outlined(line.control(control).into(), id, now));
        }
        if crate::prefs::show_config_names() && !options.remainder().is_empty() {
            if let Some(setting) = catalog::get(kb::OPTIONS) {
                let mut rows = self.rows();
                rows.show_reset = false;
                out.push(rows.row(setting, index + out.len(), scale));
            }
        }
        out
    }

    /// Keyboard and mouse: the everyday rows in three labelled lists, the
    /// way a person comes to the page — the keyboard (its layout, and the
    /// others), the pointer's speed, then the touchpad (its four, and the link
    /// to its gestures) — and the link to everything else last. A computer
    /// known to have no touchpad has one list for the mouse instead, with the
    /// wheel and the buttons after the speed, and no gestures link. Not known
    /// is not absent: those draw the laptop's page. `gestures` is how many are
    /// set, for the gestures link.
    ///
    /// No filter, no import button, no caption: whatever else there is lives
    /// on More keyboard and mouse settings.
    pub(crate) fn keyboard_and_mouse_page(
        &self,
        scale: FontScale,
        gestures: usize,
        gestures_waiting: bool,
        now: Instant,
    ) -> Element<'_, Message> {
        if let Some(unreadable) = self.unreadable_row(scale) {
            return stacked_lists(vec![unreadable], scale);
        }
        let mut blocks: Vec<Element<'_, Message>> = Vec::new();
        blocks.extend(self.failure_row(scale));
        blocks.extend(self.setup_row(scale));
        let no_touchpad = placement::known_to_have_no_touchpad(&self.plugged);
        let (mut keyboard, mut pointer, mut touchpad) = (Vec::new(), Vec::new(), Vec::new());
        for key in placement::drawn_keys(Page::KeyboardAndMouse, None, &self.plugged) {
            let list = if key.starts_with("input:kb_") {
                &mut keyboard
            } else if key.starts_with("input:touchpad:") {
                &mut touchpad
            } else {
                &mut pointer
            };
            let at = list.len();
            list.extend(self.rows_for_key(key, at, scale, now));
            if key == kb::LAYOUT {
                keyboard.push(self.other_layouts_row(scale, now));
            }
        }
        if !no_touchpad {
            // The dot while a gesture waits for Apply: its draft is the gestures
            // page's own, and this link is the way to it.
            let mut link = LinkRow::new(Page::TouchpadGestures.title(), Message::Open(Page::TouchpadGestures), scale)
                .waiting(gestures_waiting);
            if gestures > 0 {
                link = link.value(plural(gestures as u64, "gesture"));
            }
            touchpad.push(link.into());
        }
        let pointer_label = if no_touchpad { "Mouse" } else { "Mouse and touchpad" };
        for (label, list) in [("Keyboard", keyboard), (pointer_label, pointer), ("Touchpad", touchpad)] {
            if !list.is_empty() {
                blocks.push(column![section_heading(label, scale), setting_list(list)].spacing(spacing::SM).into());
            }
        }
        blocks.push(
            setting_list(vec![LinkRow::new(
                Page::MoreKeyboardAndMouse.title(),
                Message::Open(Page::MoreKeyboardAndMouse),
                scale,
            )
            // Only a change that is *on* that page: one on this page is
            // already this page's bar. (The one bar counts both.)
            .waiting(self.more_page_has_changes())
            .into()])
            .into(),
        );
        stacked_lists(blocks, scale)
    }

    /// More keyboard and mouse settings: a section for each device that is
    /// not known to be absent. Generated from the catalogue (`placement.rs`):
    /// this has no row of its own. The long tail that was its Fine-tuning is
    /// Advanced's ([`Self::advanced_rows`]).
    pub(crate) fn more_page(&self, scale: FontScale, now: Instant) -> Element<'_, Message> {
        if let Some(unreadable) = self.unreadable_row(scale) {
            return stacked_lists(vec![unreadable], scale);
        }
        // D5: Bring in settings is the review of the person's own config, shown in
        // place of the page while it is open. It stays reachable until D5 makes
        // it an offer that appears only when there is something to bring in.
        if let Some(review) = &self.import_review {
            return self.import_view(review, scale);
        }
        let mut blocks: Vec<Element<'_, Message>> = Vec::new();
        blocks.extend(self.failure_row(scale));
        blocks.extend(self.setup_row(scale));
        for section in placement::sections_drawn(&self.plugged) {
            let rows = self.placed_rows(Page::MoreKeyboardAndMouse, Some(section), scale, now);
            blocks.push(column![section_heading(section.title(), scale), setting_list(rows)].spacing(spacing::SM).into());
        }
        // D5: the last row, until the offer is conditional.
        blocks.push(
            setting_list(vec![SettingRow::new("Bring in settings from your Hyprland config", scale)
                .control(secondary_button("Bring in").on_press(Message::ImportOpen))
                .into()])
            .into(),
        );
        stacked_lists(blocks, scale)
    }

    /// The rows Advanced draws for this module in `section` — Focus follows
    /// the pointer among its Behaviour rows, or its Keyboard and mouse group —
    /// narrowed by what is typed in Advanced's filter, as its own rows are.
    /// Over an `input.toml` that will not parse, the group is the one row
    /// saying so and Behaviour has none: nothing here can be applied.
    pub(crate) fn advanced_rows(&self, section: Section, filter: &str, scale: FontScale, now: Instant) -> Vec<Element<'_, Message>> {
        if let Some(why) = &self.store_unreadable {
            if section != Section::FineTuning {
                return Vec::new();
            }
            return vec![SettingRow::new(UNREADABLE, scale).hint(hint_text(why.clone(), scale)).into()];
        }
        let mut out = Vec::new();
        for key in placement::drawn_keys(Page::Advanced, Some(section), &self.plugged) {
            let Some(setting) = catalog::get(key) else { continue };
            if !super::catalog_screen::matches_filter(filter, setting) {
                continue;
            }
            let at = out.len();
            out.extend(self.placed_row(key, at, scale, now));
        }
        out
    }

    /// What the search can bring into view on the two pages: every key the
    /// tables place, tagged with the page that draws it, and revealed by
    /// outlining its row. A key whose device is known to be absent is not
    /// drawn, so it is not offered — nothing arrives at a row that is not
    /// there. Nothing while the file will not read, for the same reason.
    ///
    /// `kb_options` is not one row: Switch layouts with, Caps Lock key and
    /// Compose key are, each under the key's own name, and so is Other
    /// layouts (under `kb_layout`'s).
    pub(crate) fn placed_search_entries(&self) -> Vec<(Page, SearchEntry<Message>)> {
        if self.store_unreadable.is_some() {
            return Vec::new();
        }
        let mut all = Vec::new();
        for setting in CATALOG.settings {
            if setting.key == kb::OPTIONS {
                continue;
            }
            let place = placement::input_place(setting.key, &self.plugged);
            if !placement::has_device(place.needs, &self.plugged) {
                continue;
            }
            // Layout variant is a row only where there are variants to choose
            // from (or a text field to type one in).
            if setting.key == kb::VARIANT && !self.variant_row_drawn() {
                continue;
            }
            let entries = self.entries_for(std::iter::once(setting), |s| vec![Message::Highlight(s.key)]);
            all.extend(entries.into_iter().map(|entry| (place.page, entry)));
        }
        all.extend(self.keyboard_search_entries());
        all
    }

    /// Whether Layout variant is drawn: the first layout has variants to
    /// offer, or one is stored, or there is no list and the row is the
    /// catalogue's own text field.
    fn variant_row_drawn(&self) -> bool {
        if self.installed.xkb.layouts.is_empty() {
            return true;
        }
        self.choices.contains_key(kb::VARIANT) || self.layouts().first().is_some_and(|(_, v)| !v.is_empty())
    }

    /// The search entries for the rows made of a part of one key's value,
    /// each with the page it is on: Other layouts the first view's, the option
    /// rows the second's. They report what is **applied**, like every entry.
    fn keyboard_search_entries(&self) -> Vec<(Page, SearchEntry<Message>)> {
        let applied = self.staged.applied();
        let text = |key: &str| applied.get(key).and_then(|v| v.as_text()).unwrap_or_default().to_string();
        let stored_layouts = kb::Layouts::parse(&text(kb::LAYOUT), &text(kb::VARIANT));
        let stored_options = kb::KbOptions::parse(&text(kb::OPTIONS));
        let known = &self.installed.xkb.options;
        let mut out = Vec::new();

        let others: Vec<String> = stored_layouts.others().iter().map(|(l, _)| self.layout_name(l)).collect();
        out.push((Page::KeyboardAndMouse, SearchEntry {
            label: OTHER_LAYOUTS,
            key: kb::LAYOUT,
            value: (!others.is_empty()).then(|| stored_layouts.join().0),
            shown: (!others.is_empty()).then(|| others.join(", ")),
            reveal: vec![Message::Highlight(kb::ROW_ADD)],
        }));
        let live_two = self.layouts().list.len() >= 2;
        for (group, label, id) in [
            (KbGroup::Switch, "Switch layouts with", kb::ROW_SWITCH),
            (KbGroup::Caps, "Caps Lock key", kb::ROW_CAPS),
            (KbGroup::Compose, "Compose key", kb::ROW_COMPOSE),
        ] {
            // The row is not drawn with one layout, so it is not offered.
            if group == KbGroup::Switch && !live_two {
                continue;
            }
            let (value, shown) = match stored_options.get(group) {
                Current::Nothing => (None, None),
                Current::One(code) => (Some(code.clone()), Some(kb::option_words(group, &code, known))),
                Current::Several(codes) => (
                    Some(codes.join(",")),
                    Some(codes.iter().map(|c| kb::option_words(group, c, known)).collect::<Vec<_>>().join(", ")),
                ),
            };
            out.push((Page::MoreKeyboardAndMouse, SearchEntry { label, key: kb::OPTIONS, value, shown, reveal: vec![Message::Highlight(id)] }));
        }
        out
    }

    // --- the dialog -----------------------------------------------------------

    /// Whether the Add a layout dialog is open. The shell reads this on every key.
    pub(crate) fn dialog_open(&self) -> bool {
        self.layout_picker.is_some() || self.layouts_dialog.is_some()
    }

    /// Other layouts: Add a layout first, then each other layout with its
    /// variant and a Remove — the list grows at its end, under the button,
    /// so nothing moves under the pointer. What is added or removed here
    /// waits for Apply like any other change, and Cancel puts the layouts
    /// back as they were when it opened. Done is pressable once something
    /// changed. Add a layout opens the picker over it; the picker's Add and
    /// Cancel come back here.
    fn layouts_card(&self, scale: FontScale) -> Option<OpenDialog<'_, Message>> {
        let snapshot = self.layouts_dialog.as_ref()?;
        let layouts = self.layouts();
        let mut card = FormDialog::new(OTHER_LAYOUTS, Message::Keyboard(Edit::LayoutsCancel));
        let mut add = SettingRow::new("Add a layout", scale);
        if layouts.has_room() {
            add = add.control(secondary_button("Add").on_press(Message::Keyboard(Edit::OpenPicker)));
        } else {
            add = add.control(secondary_button("Add")).hint(hint_text("Four layouts is the most", scale));
        }
        card = card.row(add);
        if layouts.others().is_empty() {
            card = card.row(SettingRow::new("No other layouts", scale));
        }
        let stored = self.stored_layouts();
        let now = Instant::now();
        for (at, (code, variant)) in layouts.others().iter().enumerate() {
            let waiting = !stored.others().iter().any(|(l, v)| l == code && v == variant);
            card = card.row(self.other_layout_row(at, code, variant, waiting, scale, now));
        }
        let changed = self.layouts_snapshot() != *snapshot;
        card = card.verb("Done", changed.then_some(Message::Keyboard(Edit::LayoutsDone)));
        Some(OpenDialog::new(card))
    }

    /// Add a layout: a search field, then every layout the machine's rules
    /// list by its name, each variant a choice of its own with the variant as
    /// its hint (the layout itself first, hint "Standard"), the layouts
    /// already in use left out. Add puts the one chosen in the page's draft as
    /// the last layout and closes the card; **it writes nothing** — Apply does.
    ///
    /// Nothing about what is typed is logged or shown by `Debug`: the search
    /// text is a [`Typed`]. Enter is the shell's, and does Add only while one
    /// is chosen.
    pub(crate) fn dialog(&self, scale: FontScale, names: bool) -> Option<OpenDialog<'_, Message>> {
        let Some(picker) = self.layout_picker.as_ref() else {
            return self.layouts_card(scale);
        };
        let entries = self.picker_list();
        let shown = kb::matching(&entries, &picker.search);
        let chosen = |e: &kb::LayoutChoice| picker.chosen.as_ref().is_some_and(|(l, v)| *l == e.layout && *v == e.variant);
        let list: Element<'_, Message> = if shown.is_empty() {
            // The list's own height, so the foot does not move for want of rows.
            container(hint_text(format!("Nothing matches \u{201c}{}\u{201d}.", picker.search.trim()), scale))
            .width(Length::Fill)
            .height(Length::Fixed(scale.apply(PICKER_LIST_HEIGHT_BASE)))
            .padding([spacing::MD, spacing::MD])
            .into()
        } else {
            picker_list(
                shown.iter().map(|e| {
                    let hint = if names {
                        let code = if e.variant.is_empty() { e.layout.clone() } else { format!("{}({})", e.layout, e.variant) };
                        format!("{} \u{b7} {code}", e.hint)
                    } else {
                        e.hint.clone()
                    };
                    PickerChoice::new(e.name.clone(), Message::Keyboard(Edit::Choose(e.layout.clone(), e.variant.clone())))
                        .hint(hint)
                        .selected(chosen(e))
                        .on_double_click(Message::Keyboard(Edit::Confirm))
                }),
                scale,
            )
        };
        let search = search_field(
            "Search layouts",
            &picker.search,
            |typed| Message::Keyboard(Edit::Search(Typed(typed))),
            None,
            Some(kb::SEARCH_ID.clone()),
            scale,
        );
        let card = FormDialog::new("Add a layout", Message::Keyboard(Edit::Cancel))
            .body(column![search, list].spacing(spacing::MD))
            .verb("Add", picker.chosen.is_some().then_some(Message::Keyboard(Edit::Confirm)));
        Some(OpenDialog::new(card))
    }
}

/// The states the offscreen render draws the two pages in.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InputFixture {
    /// A laptop: a touchpad, and the keyboard.
    Laptop,
    /// A desk: no touchpad.
    Desk,
    /// The device list could not be read: every touchpad row stays.
    CouldNotTell,
    /// A laptop with a switch and a slider changed, waiting for Apply.
    Draft,
    /// After Apply: "Saved" and Undo.
    AfterApply,
    /// `input.toml` will not parse.
    Unreadable,
    /// A laptop with a touchscreen and a drawing tablet plugged in too.
    EveryDevice,
    /// An Apply the file refused.
    NotSaved,
    /// An Apply Hyprland refused.
    NotAccepted,
    /// An Apply Hyprland refused, whose undoing the file refused too.
    NotPutBack,
    /// After Apply, with an Undo that cannot be taken honestly.
    UndoRefused,
    /// A `.conf` setup: nothing runs what is written.
    NoLua,
    /// English and German, switched with Super + Space: stored and applied.
    TwoLayouts,
    /// Two layouts and a hand-written options string no row models whole: two
    /// switch keys, a Caps Lock option the dropdown does not offer, and three
    /// options of other kinds.
    HandWritten,
    /// Two layouts with a third added, a Caps Lock key chosen and a Compose
    /// key: waiting for Apply.
    LayoutsDraft,
    /// The Other layouts dialog over two layouts, French added in it and
    /// waiting.
    OtherLayouts,
    /// The Add a layout dialog, nothing typed.
    AddLayout,
    /// The Add a layout dialog after "ger" was typed.
    AddLayoutSearch,
    /// The Add a layout dialog after something no layout is called was typed.
    AddLayoutNothing,
    /// The XKB rules could not be read: two layouts stored, and no list to
    /// choose from.
    RulesUnreadable,
}

#[cfg(test)]
impl InputModule {
    /// What the pages show in `fixture`, invented: a US keyboard, a pointer
    /// at its default, a touchpad that taps. Nothing read from this machine;
    /// the caller is inside `with_temp_env`, so what an Apply writes is a
    /// temp file.
    pub(crate) fn render_fixture(&mut self, fixture: InputFixture) {
        let live = |key: &'static str, value: hyprforge_core::hlconfig::Value| Live { key, value, set: true };
        use hyprforge_core::hlconfig::Value;
        *self = InputModule::new().0;
        // Whatever an earlier fixture's Apply wrote into the temp config home is
        // not what this one starts from.
        self.staged = crate::staged::Staged::new(Settings::default());
        self.store_unreadable = None;
        self.invalid.clear();
        // The machine's own option lines (a real excerpt, `tests/fixtures`), and
        // the layouts a picture needs: invented names are the real ones' shape.
        let rules = format!(
            "{}\n! layout\n  us  English (US)\n  de  German\n  fr  French\n  pl  Polish\n\
             ! variant\n  colemak  us: English (Colemak)\n  dvorak  us: English (Dvorak)\n  neo  de: German (Neo 2)\n  nodeadkeys  de: German (no dead keys)\n  oss  fr: French (alt.)\n\
             ! model\n  pc105  Generic 105-key PC\n",
            include_str!("../../tests/fixtures/evdev-options.lst"),
        );
        self.installed = Installed {
            xkb: if fixture == InputFixture::RulesUnreadable { Default::default() } else { hyprforge_input::xkb::parse(&rules) },
            monitors: vec!["Built-in screen".into()],
        };
        self.xkb_scanned = true;
        self.live = [
            live("input:kb_layout", Value::Text("us".into())),
            live("input:touchpad:tap_to_click", Value::Bool(true)),
            live("input:touchpad:natural_scroll", Value::Bool(true)),
            live("input:touchpad:disable_while_typing", Value::Bool(true)),
        ]
        .into_iter()
        .map(|l| (l.key, l))
        .collect();
        let devices = |touchpad, touchscreen, tablet| {
            Reading::Ready(Plugged { keyboard: true, mouse: true, touchpad, touchscreen, tablet })
        };
        self.plugged = match fixture {
            InputFixture::Desk => devices(false, false, false),
            InputFixture::CouldNotTell => Reading::Silent,
            InputFixture::EveryDevice => devices(true, true, true),
            _ => devices(true, false, false),
        };
        // What is stored, for the fixtures that start from a keyboard with a
        // second layout in it: written as the person's own, applied.
        let stored = |layout: &str, variant: &str, options: &str| {
            let mut s = Settings::default();
            s.set("input:kb_layout", Value::Text(layout.into()));
            if !variant.is_empty() {
                s.set("input:kb_variant", Value::Text(variant.into()));
            }
            s.set("input:kb_options", Value::Text(options.into()));
            s
        };
        match fixture {
            InputFixture::TwoLayouts | InputFixture::LayoutsDraft | InputFixture::OtherLayouts => {
                self.staged = crate::staged::Staged::new(stored("us,de", ",neo", "grp:win_space_toggle"));
            }
            InputFixture::HandWritten => {
                self.staged = crate::staged::Staged::new(stored(
                    "us,de",
                    "",
                    "terminate:ctrl_alt_bksp,grp:win_space_toggle,grp:alt_shift_toggle,caps:swapescape,compose:caps,lv3:ralt_switch",
                ));
            }
            InputFixture::RulesUnreadable => {
                self.staged = crate::staged::Staged::new(stored("us,de", "", "grp:alt_shift_toggle,caps:escape"));
            }
            _ => {}
        }
        self.rebuild_choices();
        let lua = hyprforge_core::lua_setup::HyprConfig::Lua(std::path::PathBuf::from("hyprland.lua"));
        match fixture {
            InputFixture::Draft => {
                let _ = self.update(Message::Set("input:touchpad:tap_to_click", Value::Bool(false)));
                let _ = self.update(Message::DraftChanged("input:sensitivity", "0.4".into()));
            }
            InputFixture::AfterApply => {
                self.config = lua;
                self.setup_plan = SetupPlan::AlreadyPresent;
                let _ = self.update(Message::Set("input:touchpad:tap_to_click", Value::Bool(false)));
                let _ = self.update(Message::ApplyDrafts);
                let _ = self.update(Message::Reloaded(Ok(())));
            }
            InputFixture::Unreadable => self.store_unreadable = Some("expected a table key at line 3, column 1".into()),
            InputFixture::NotSaved => {
                let _ = self.update(Message::Set("input:touchpad:tap_to_click", Value::Bool(false)));
                self.failure = Some(Failure::Unsaved("failed to write input.toml: permission denied".into()));
            }
            InputFixture::NotAccepted => {
                let _ = self.update(Message::Set("input:touchpad:tap_to_click", Value::Bool(false)));
                self.failure = Some(Failure::Refused("config error at line 12".into()));
            }
            InputFixture::NotPutBack => {
                let _ = self.update(Message::Set("input:touchpad:tap_to_click", Value::Bool(false)));
                self.failure = Some(Failure::Unrestored("failed to write input.toml: permission denied".into()));
            }
            InputFixture::UndoRefused => {
                let _ = self.update(Message::Set("input:touchpad:tap_to_click", Value::Bool(false)));
                let written = self.staged.to_apply();
                self.staged.applied_ok(written, Some("Undo would leave the old pointer settings running until you log in again"));
            }
            InputFixture::NoLua => {
                self.config = hyprforge_core::lua_setup::HyprConfig::ConfOnly(std::path::PathBuf::from("hyprland.conf"));
            }
            InputFixture::LayoutsDraft => {
                let _ = self.update(Message::Keyboard(Edit::OpenPicker));
                let _ = self.update(Message::Keyboard(Edit::Choose("fr".into(), "oss".into())));
                let _ = self.update(Message::Keyboard(Edit::Confirm));
                let _ = self.update(Message::Keyboard(Edit::Option(KbGroup::Caps, kb::Pick::Code("caps:escape".into()))));
                let _ = self.update(Message::Keyboard(Edit::Option(KbGroup::Compose, kb::Pick::Code("compose:ralt".into()))));
            }
            InputFixture::OtherLayouts => {
                let _ = self.update(Message::Keyboard(Edit::OpenLayouts));
                let _ = self.update(Message::Keyboard(Edit::OpenPicker));
                let _ = self.update(Message::Keyboard(Edit::Choose("fr".into(), "oss".into())));
                let _ = self.update(Message::Keyboard(Edit::Confirm));
            }
            InputFixture::AddLayout | InputFixture::AddLayoutSearch | InputFixture::AddLayoutNothing => {
                let _ = self.update(Message::Keyboard(Edit::OpenPicker));
                let typed = match fixture {
                    InputFixture::AddLayoutSearch => "ger",
                    InputFixture::AddLayoutNothing => "klingon",
                    _ => "",
                };
                if !typed.is_empty() {
                    let _ = self.update(Message::Keyboard(Edit::Search(Typed(typed.into()))));
                }
            }
            InputFixture::Laptop
            | InputFixture::Desk
            | InputFixture::CouldNotTell
            | InputFixture::EveryDevice
            | InputFixture::TwoLayouts
            | InputFixture::HandWritten
            | InputFixture::RulesUnreadable => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::catalog_screen::{Candidate, ImportState};
    use super::super::setting_rows::Source;
    use super::*;
    use hyprforge_core::hlconfig::import::Discovered;
    use hyprforge_core::hlconfig::Value;
    use hyprforge_ui::theme::FontScale;
    use crate::module::SettingsModule;
    use hyprforge_input::catalog;

    /// A fresh InputModule against an isolated config home and greeter
    /// export dir — see [`crate::modules::with_temp_env`].
    fn with_temp_config<T>(f: impl FnOnce(&mut InputModule) -> T) -> T {
        // Settings draws at the generous sizes, and a page built before this
        // is chosen would be drawn at the other: it is chosen first, and the
        // first choice is the one that stays.
        hyprforge_ui::density::init(hyprforge_ui::density::Density::Comfortable);
        crate::modules::with_temp_env(|_dir| {
            let (mut module, _) = InputModule::new();
            f(&mut module)
        })
    }

    /// Pretends Hyprland is running a Lua config, so an Apply waits for the
    /// reload's answer. The reload is a task these tests never start: its
    /// answer is fed by hand, which is also why nothing here can reach a
    /// compositor.
    fn running(m: &mut InputModule) {
        m.config = hyprforge_core::lua_setup::HyprConfig::Lua(PathBuf::from("hyprland.lua"));
        m.setup_plan = SetupPlan::AlreadyPresent;
    }

    /// What `input.toml` holds now.
    fn on_disk() -> Settings {
        hyprforge_core::hlconfig::storage::load(&hyprforge_core::paths::input_toml_path()).unwrap()
    }

    /// Apply, and Hyprland's answer to the reload it asked for.
    fn apply_and_hear(m: &mut InputModule, answer: Result<(), String>) {
        let _ = m.update(Message::ApplyDrafts);
        let _ = m.update(Message::Reloaded(answer));
    }

    /// A typed value that is not applied yet is what the shell's bar
    /// exists to show: the count, the line it will write, and both ways
    /// out. Without a draft there is nothing pending.
    #[test]
    fn a_typed_value_is_pending_until_applied() {
        with_temp_config(|m| {
            running(m);
            assert!(m.pending().is_none(), "nothing typed yet");
            let _ = m.update(Message::DraftChanged("input:repeat_rate", "45".into()));
            let pending = m.pending().expect("a draft is pending");
            assert_eq!(pending.summary, "1 pending change");
            assert_eq!(pending.preview, None, "the line it writes is config: not without config names");
            crate::prefs::set_show_config_names(true);
            let pending = m.pending().expect("a draft is pending");
            assert_eq!(pending.preview.as_deref(), Some("input:repeat_rate = 45"));
            crate::prefs::set_show_config_names(false);
            assert!(matches!(pending.apply, Message::ApplyDrafts));
            assert!(matches!(pending.discard, Some(Message::DiscardDrafts)));

            apply_and_hear(m, Ok(()));
            assert!(m.pending().is_none(), "applied, so nothing is held back");
        });
    }

    #[test]
    fn a_new_module_owns_nothing() {
        with_temp_config(|m| {
            assert!(m.settings().is_empty());
            assert!(!m.rows().owns("input:kb_layout"));
        });
    }

    /// Touching a switch edits the page's draft and writes nothing: not the
    /// file, not Hyprland. Apply is what writes, and only a reload Hyprland
    /// took makes it the stored state.
    #[test]
    fn a_switch_on_keyboard_and_mouse_is_held_until_applied() {
        with_temp_config(|m| {
            running(m);
            let task = m.update(Message::Set("input:numlock_by_default", Value::Bool(true)));
            assert_eq!(task.units(), 0, "touching a switch starts nothing");
            assert!(m.rows().owns("input:numlock_by_default"), "the row shows what was chosen");
            assert!(on_disk().is_empty(), "and the file has not been touched");
            assert!(m.staged.applied().is_empty(), "nor is it what is stored");
            assert!(m.pending().is_some(), "the bar says so");

            let task = m.update(Message::ApplyDrafts);
            assert!(task.units() > 0, "Apply asks Hyprland to take it");
            assert_eq!(on_disk().get("input:numlock_by_default"), Some(&Value::Bool(true)), "written");
            assert!(m.staged.applied().is_empty(), "but not stored until Hyprland has answered");
            let _ = m.update(Message::Reloaded(Ok(())));
            assert_eq!(m.staged.applied().get("input:numlock_by_default"), Some(&Value::Bool(true)));
            assert!(m.pending().is_none());
        });
    }

    /// Reset is not "set it to the default" — it stops writing the key, so
    /// Hyprland and the user's own config decide again. Held, like every
    /// other change, until Apply.
    #[test]
    fn reset_is_held_until_applied_and_then_stops_writing_the_key() {
        with_temp_config(|m| {
            running(m);
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(30)));
            apply_and_hear(m, Ok(()));
            assert!(on_disk().get("input:repeat_rate").is_some());

            let _ = m.update(Message::Reset("input:repeat_rate"));
            assert!(!m.rows().owns("input:repeat_rate"), "the row has let go of it");
            assert!(on_disk().get("input:repeat_rate").is_some(), "but the file still writes it");
            assert!(m.pending().is_some(), "a change is waiting");
            crate::prefs::set_show_config_names(true);
            assert_eq!(m.pending().expect("a change is waiting").preview.as_deref(), Some("input:repeat_rate = not set"));
            crate::prefs::set_show_config_names(false);

            apply_and_hear(m, Ok(()));
            assert!(on_disk().get("input:repeat_rate").is_none(), "now the file stops writing it");
            let lua = hyprforge_input::apply::generate(m.settings());
            assert!(!lua.contains("repeat_rate"), "{lua}");
        });
    }

    /// Typing must not write anything: a keystroke-per-save would reload
    /// Hyprland once per character. A field let go of moves into the draft;
    /// only Apply writes the draft.
    #[test]
    fn typing_does_not_commit_until_applied() {
        with_temp_config(|m| {
            running(m);
            let _ = m.update(Message::DraftChanged("input:repeat_rate", "45".into()));
            assert!(!m.rows().owns("input:repeat_rate"), "still just text");
            let _ = m.update(Message::ParseDrafts);
            assert_eq!(m.settings().get("input:repeat_rate"), Some(&Value::Int(45)), "Enter takes it into the draft");
            assert!(m.drafts.is_empty());
            assert!(on_disk().is_empty(), "and still writes nothing");
            apply_and_hear(m, Ok(()));
            assert_eq!(on_disk().get("input:repeat_rate"), Some(&Value::Int(45)));
        });
    }

    #[test]
    fn a_bad_number_reports_next_to_its_own_field_and_keeps_what_was_typed() {
        with_temp_config(|m| {
            running(m);
            let _ = m.update(Message::DraftChanged("input:repeat_rate", "fast".into()));
            let task = m.update(Message::ApplyDrafts);
            assert_eq!(task.units(), 0, "nothing parsed, so nothing to write");
            assert!(!m.rows().owns("input:repeat_rate"));
            assert!(m.draft_errors.contains_key("input:repeat_rate"));
            assert_eq!(
                m.drafts.get("input:repeat_rate").map(String::as_str),
                Some("fast"),
                "what the user typed must survive the failed apply"
            );
            assert!(m.pending().is_some(), "and the page is still waiting on it");
        });
    }

    /// One bad field must not discard the others — the user typed those too.
    #[test]
    fn one_bad_typed_field_still_lets_the_good_ones_apply() {
        with_temp_config(|m| {
            running(m);
            let _ = m.update(Message::DraftChanged("input:repeat_rate", "oops".into()));
            let _ = m.update(Message::DraftChanged("input:repeat_delay", "450".into()));
            apply_and_hear(m, Ok(()));
            assert_eq!(on_disk().get("input:repeat_delay"), Some(&Value::Int(450)), "the good one is written");
            assert!(on_disk().get("input:repeat_rate").is_none());
            assert!(!m.rows().owns("input:repeat_rate"));
            assert_eq!(m.drafts.get("input:repeat_rate").map(String::as_str), Some("oops"), "the bad one keeps its text");
            assert!(m.pending().is_some(), "and still waits");
        });
    }

    /// An out-of-range value is caught by the same validator the file uses,
    /// so the editor and a hand-edit can't disagree about what's allowed.
    #[test]
    fn an_out_of_range_value_is_refused_with_its_limit() {
        with_temp_config(|m| {
            let _ = m.update(Message::DraftChanged("input:sensitivity", "5".into()));
            let _ = m.update(Message::ApplyDrafts);
            assert!(!m.rows().owns("input:sensitivity"));
            let problem = &m.draft_errors["input:sensitivity"];
            assert!(problem.contains("at most 1"), "{problem}");
        });
    }

    #[test]
    fn discarding_takes_everything_waiting_back_to_what_is_stored() {
        with_temp_config(|m| {
            running(m);
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(30)));
            apply_and_hear(m, Ok(()));
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(31)));
            let _ = m.update(Message::DraftChanged("input:repeat_delay", "99".into()));
            let _ = m.update(Message::DiscardDrafts);
            assert_eq!(m.settings().get("input:repeat_rate"), Some(&Value::Int(30)), "what was stored");
            assert!(m.drafts.is_empty() && m.pending().is_none());
            assert_eq!(on_disk().get("input:repeat_rate"), Some(&Value::Int(30)));
        });
    }

    /// The rule that keeps the data-loss bug from returning: an unreadable
    /// store blocks every write.
    #[test]
    fn an_unreadable_store_blocks_saving() {
        with_temp_config(|m| {
            m.store_unreadable = Some("bad toml".to_string());
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(30)));
            let task = m.update(Message::ApplyDrafts);
            assert_eq!(task.units(), 0, "nothing is started");
            assert!(on_disk().is_empty(), "nothing may be written over a store we can't read");
            assert!(m.error.is_some(), "and the user has to be told why");
            assert!(matches!(m.failure, Some(Failure::Unsaved(_))));
        });
    }

    #[test]
    fn a_readable_store_still_saves() {
        with_temp_config(|m| {
            running(m);
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(30)));
            apply_and_hear(m, Ok(()));
            assert_eq!(on_disk().get("input:repeat_rate"), Some(&Value::Int(30)));
        });
    }

    /// Hyprland refusing the reload: the file it was written to is put back,
    /// the page still says what is stored, and what was chosen is still
    /// waiting so Apply can be pressed again.
    #[test]
    fn a_refused_apply_puts_the_stored_settings_back() {
        with_temp_config(|m| {
            running(m);
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(30)));
            apply_and_hear(m, Ok(()));
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(99)));
            let _ = m.update(Message::ApplyDrafts);
            assert_eq!(on_disk().get("input:repeat_rate"), Some(&Value::Int(99)), "written while Hyprland decides");
            let _ = m.update(Message::Reloaded(Err("bad value".into())));
            assert_eq!(on_disk().get("input:repeat_rate"), Some(&Value::Int(30)), "put back");
            assert_eq!(m.staged.applied().get("input:repeat_rate"), Some(&Value::Int(30)));
            assert_eq!(m.settings().get("input:repeat_rate"), Some(&Value::Int(99)), "the choice is kept");
            assert!(m.pending().is_some(), "and still waits");
            assert!(matches!(m.failure, Some(Failure::Refused(_))));
            assert!(m.applied().is_none(), "a refused apply offers no Undo");
            // Pressing Apply again is possible: nothing is stuck waiting.
            assert!(m.update(Message::ApplyDrafts).units() > 0);
        });
    }

    /// A save that fails loses nothing, with a real failing save: the file's
    /// name is a directory, so the atomic rename over it is refused. Fixed,
    /// the same Apply goes through.
    #[test]
    fn a_failed_save_loses_nothing_and_can_be_retried() {
        with_temp_config(|m| {
            running(m);
            let path = hyprforge_core::paths::input_toml_path();
            std::fs::create_dir_all(&path).unwrap();
            let _ = m.update(Message::Set("input:numlock_by_default", Value::Bool(true)));
            let _ = m.update(Message::DraftChanged("input:repeat_delay", "450".into()));
            let task = m.update(Message::ApplyDrafts);
            assert_eq!(task.units(), 0, "nothing was asked of Hyprland");
            assert!(matches!(m.failure, Some(Failure::Unsaved(_))), "{:?}", m.failure);
            assert!(m.staged.applied().is_empty(), "what is stored is what is on disk: nothing");
            assert_eq!(m.settings().get("input:numlock_by_default"), Some(&Value::Bool(true)), "the switch stays");
            assert_eq!(m.settings().get("input:repeat_delay"), Some(&Value::Int(450)), "and the parsed number");
            assert!(m.pending().is_some() && m.applied().is_none());

            std::fs::remove_dir_all(&path).unwrap();
            apply_and_hear(m, Ok(()));
            assert_eq!(on_disk().get("input:numlock_by_default"), Some(&Value::Bool(true)));
            assert_eq!(on_disk().get("input:repeat_delay"), Some(&Value::Int(450)));
            assert!(m.failure.is_none(), "the retry says nothing of the failure");
        });
    }

    /// "Saved" and Undo after an Apply, and Undo puts exactly what was there
    /// back — through the same write — and offers nothing further.
    #[test]
    fn undo_writes_the_previous_settings_to_the_store() {
        with_temp_config(|m| {
            running(m);
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(30)));
            apply_and_hear(m, Ok(()));
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(60)));
            let _ = m.update(Message::Set("input:numlock_by_default", Value::Bool(true)));
            apply_and_hear(m, Ok(()));
            let saved = m.applied().expect("saved");
            assert_eq!(saved.summary, "Saved");
            assert!(matches!(saved.undo, Some(Message::Undo)));

            let task = m.update(Message::Undo);
            assert!(task.units() > 0, "Undo is a write");
            let _ = m.update(Message::Reloaded(Ok(())));
            assert_eq!(on_disk().get("input:repeat_rate"), Some(&Value::Int(30)));
            assert!(on_disk().get("input:numlock_by_default").is_none());
            assert!(m.applied().is_none(), "one Undo, never a history");
            assert!(m.pending().is_none());
        });
    }

    #[test]
    fn a_second_undo_press_while_one_is_being_written_does_nothing() {
        with_temp_config(|m| {
            running(m);
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(30)));
            apply_and_hear(m, Ok(()));
            assert!(m.update(Message::Undo).units() > 0, "the first press writes");
            assert_eq!(m.update(Message::Undo).units(), 0, "the second, before the first was heard, does not");
            let _ = m.update(Message::Reloaded(Ok(())));
            assert!(on_disk().get("input:repeat_rate").is_none());
        });
    }

    /// An Undo that Hyprland refuses changes nothing at all: the person did
    /// not choose the state it was putting back.
    #[test]
    fn an_undo_hyprland_refuses_changes_nothing() {
        with_temp_config(|m| {
            running(m);
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(30)));
            apply_and_hear(m, Ok(()));
            let _ = m.update(Message::Undo);
            let _ = m.update(Message::Reloaded(Err("no".into())));
            assert_eq!(on_disk().get("input:repeat_rate"), Some(&Value::Int(30)), "the file is as the Apply left it");
            assert_eq!(m.settings().get("input:repeat_rate"), Some(&Value::Int(30)));
            assert!(m.pending().is_none(), "the refused Undo is not a draft");
            assert!(m.applied().is_some(), "and the Undo is still on offer");
        });
    }

    /// The offer lasts a window and ends with a timer that knows which apply
    /// it was started for.
    #[test]
    fn an_undo_offer_ends_with_its_own_timer_and_not_an_older_ones() {
        with_temp_config(|m| {
            running(m);
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(30)));
            apply_and_hear(m, Ok(()));
            let _ = m.update(Message::UndoExpired(0));
            assert!(m.applied().is_some(), "a timer from no apply of this offer's withdraws nothing");
            let generation = m.staged.offer().expect("offered").generation;
            let _ = m.update(Message::UndoExpired(generation));
            assert!(m.applied().is_none());
        });
    }

    /// Whatever else is in the file is kept through an Apply and through its
    /// Undo: this page owns the keys it knows, not the file.
    #[test]
    fn a_key_this_page_does_not_know_survives_apply_and_undo() {
        with_temp_config(|m| {
            running(m);
            let path = hyprforge_core::paths::input_toml_path();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "\"input:a_newer_setting\" = 7\n").unwrap();
            m.reload_store();
            assert!(m.store_unreadable.is_none());
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(30)));
            apply_and_hear(m, Ok(()));
            assert_eq!(on_disk().get("input:a_newer_setting"), Some(&Value::Int(7)));
            let _ = m.update(Message::Undo);
            let _ = m.update(Message::Reloaded(Ok(())));
            assert_eq!(on_disk().get("input:a_newer_setting"), Some(&Value::Int(7)));
            assert!(on_disk().get("input:repeat_rate").is_none());
        });
    }

    /// Builds an evaluator result holding one `hl.config` call from
    /// `file`, the shape the real import path consumes.
    fn config_result(
        file: &str,
        body: serde_json::Value,
    ) -> hyprforge_lua_import::ImportResult {
        hyprforge_lua_import::ImportResult {
            calls: vec![hyprforge_lua_import::RecordedCall {
                kind: "config".to_string(),
                source_path: hyprforge_core::paths::hypr_config_dir().join(file),
                line: Some(1),
                args: vec![body],
            }],
            failures: Vec::new(),
        }
    }

    /// Values already owned start unticked, so a re-import can't silently
    /// replace a value the user set in the app with one from their file.
    #[test]
    fn an_already_owned_import_candidate_starts_unselected() {
        with_temp_config(|m| {
            let _ = m.update(Message::Set("input:kb_layout", Value::Text("de".into())));
            let _ = m.update(Message::ImportEvaluated(config_result(
                "hyprland.lua",
                serde_json::json!({ "input": { "kb_layout": "us", "repeat_rate": 25 } }),
            )));
            let Some(ImportState::Ready(candidates)) = &m.import_review else {
                panic!("expected a review");
            };
            let layout = candidates.iter().find(|c| c.found.key == "input:kb_layout").unwrap();
            let rate = candidates.iter().find(|c| c.found.key == "input:repeat_rate").unwrap();
            assert!(!layout.selected, "already owned, so not re-imported by default");
            assert!(rate.selected);
        });
    }

    #[test]
    fn importing_writes_only_the_selected_candidates() {
        with_temp_config(|m| {
            let _ = m.update(Message::ImportEvaluated(config_result(
                "hyprland.lua",
                serde_json::json!({ "input": { "kb_layout": "us", "repeat_rate": 25 } }),
            )));
            // Candidates come back in catalog-key order, so kb_layout is
            // first and repeat_rate second.
            let _ = m.update(Message::ImportToggle(1));
            let _ = m.update(Message::ImportConfirm);
            assert!(m.rows().owns("input:kb_layout"));
            assert!(!m.rows().owns("input:repeat_rate"), "it was unticked");
        });
    }

    #[test]
    fn cancelling_an_import_changes_nothing() {
        with_temp_config(|m| {
            let _ = m.update(Message::ImportEvaluated(config_result(
                "hyprland.lua",
                serde_json::json!({ "input": { "kb_layout": "us" } }),
            )));
            let _ = m.update(Message::ImportCancel);
            assert!(m.settings().is_empty());
            assert!(m.import_review.is_none());
        });
    }

    /// The defect that made import read the config instead of the live
    /// compositor. Hyprforge's own generated file is `require()`d from
    /// hyprland.lua, so it evaluates alongside the user's own — and it
    /// holds whatever Hyprforge last wrote. Offering that back as
    /// importable is how a stray `touchdevice:enabled = false` from a test
    /// run got adopted and persisted on a real machine.
    #[test]
    fn hyprforges_own_generated_file_is_never_offered_for_import() {
        with_temp_config(|m| {
            let mut result = config_result(
                "hyprland.lua",
                serde_json::json!({ "input": { "kb_layout": "us" } }),
            );
            result.calls.push(hyprforge_lua_import::RecordedCall {
                kind: "config".to_string(),
                source_path: hyprforge_core::paths::input_lua_path(),
                line: Some(5),
                args: vec![serde_json::json!({
                    "input": {
                        "kb_layout": "us",
                        "touchdevice": { "enabled": false }
                    }
                })],
            });
            let _ = m.update(Message::ImportEvaluated(result));

            let Some(ImportState::Ready(candidates)) = &m.import_review else {
                panic!("expected a review");
            };
            assert!(
                candidates
                    .iter()
                    .all(|c| c.found.key != "input:touchdevice:enabled"),
                "a value only Hyprforge's own file sets must not look importable"
            );
            assert_eq!(candidates.len(), 1);
            assert_eq!(candidates[0].found.key, "input:kb_layout");
        });
    }

    /// A config file that didn't evaluate may be the one holding the
    /// settings the user came to import, so it can't be swallowed.
    #[test]
    fn an_unreadable_config_file_is_reported_rather_than_ignored() {
        with_temp_config(|m| {
            let mut result = config_result(
                "hyprland.lua",
                serde_json::json!({ "input": { "kb_layout": "us" } }),
            );
            result
                .failures
                .push((std::path::PathBuf::from("/tmp/theirs.lua"), "boom".into()));
            let _ = m.update(Message::ImportEvaluated(result));
            let e = m.error.as_ref().expect("the failure must surface");
            assert!(e.contains("theirs.lua"), "{e}");
        });
    }

    /// A value the catalog rejects can only arrive by hand-editing, and
    /// codegen skips it. Without surfacing it the user would see a line in
    /// their TOML doing nothing at all.
    #[test]
    fn an_invalid_stored_value_is_surfaced_rather_than_silently_skipped() {
        with_temp_config(|m| {
            m.staged.edit(|s| s.set("input:sensitivity", Value::Float(9.0)));
            m.invalid = m.settings().validate(&CATALOG);
            assert_eq!(m.invalid.len(), 1);
            assert_eq!(m.invalid[0].key, "input:sensitivity");
        });
    }

    #[test]
    fn the_filter_matches_label_key_and_help() {
        with_temp_config(|m| {
            let tap = catalog::get("input:touchpad:tap_to_click").unwrap();
            m.filter = "tap".to_string();
            assert!(m.matches_filter(tap));
            m.filter = "touchpad".to_string();
            assert!(m.matches_filter(tap));
            m.filter = "three fingers".to_string();
            assert!(m.matches_filter(tap), "help text should match too");
            m.filter = "bluetooth".to_string();
            assert!(!m.matches_filter(tap));
        });
    }

    /// Every catalog entry has to render. A kind the view doesn't handle
    /// would otherwise only show up as a blank row in front of a user.
    #[test]
    fn every_catalogued_setting_produces_a_row() {
        with_temp_config(|m| {
            for setting in CATALOG.settings {
                let _ = m.setting_row(setting, 0, FontScale::default());
            }
        });
    }

    /// Builds the whole screen in each state it can be in. The row test
    /// above covers the controls; this covers the banners, the import
    /// panel and the empty-filter case, none of which any other test
    /// constructs.
    #[test]
    fn the_screen_builds_in_every_state() {
        with_temp_config(|m| {
            let scale = FontScale::default();
            let _ = m.view(scale);

            m.store_unreadable = Some("bad toml".to_string());
            m.error = Some("something failed".to_string());
            m.status = Some("saved".to_string());
            m.staged.edit(|s| s.set("input:sensitivity", Value::Float(9.0)));
            m.invalid = m.settings().validate(&CATALOG);
            let _ = m.view(scale);

            m.store_unreadable = None;
            m.filter = "no such setting anywhere".to_string();
            let _ = m.view(scale);
            m.filter = String::new();

            m.import_review = Some(ImportState::Running);
            let _ = m.view(scale);
            m.import_review = Some(ImportState::Ready(Vec::new()));
            let _ = m.view(scale);
            m.import_review = Some(ImportState::Ready(vec![Candidate {
                found: Discovered {
                    key: "input:kb_layout",
                    label: "Keyboard layout",
                    value: Value::Text("us".into()),
                    already_owned: true,
                    differs: true,
                },
                selected: false,
            }]));
            let _ = m.view(scale);
        });
    }

    fn live_value(key: &'static str, value: Value, set: bool) -> Live {
        Live { key, value, set }
    }

    /// The defect this pass found: an unowned row fell back to the
    /// *catalog* default, so a machine whose config turns numlock on would
    /// see the checkbox unticked while numlock was actually on. The screen
    /// has to report what's running.
    #[test]
    fn an_unowned_row_shows_the_live_value_not_the_catalog_default() {
        with_temp_config(|m| {
            let setting = catalog::get("input:numlock_by_default").unwrap();
            assert_eq!(
                m.rows().effective(setting),
                (Value::Bool(false), Source::Default),
                "catalog default before anything is known"
            );

            let _ = m.update(Message::LiveLoaded(vec![live_value(
                "input:numlock_by_default",
                Value::Bool(true),
                true,
            )]));
            assert_eq!(
                m.rows().effective(setting),
                (Value::Bool(true), Source::UserConfig),
                "the user's config sets it, so that's what must show"
            );
        });
    }

    /// The three sources have to stay distinguishable, because they mean
    /// different things: only one of them is a value this app writes.
    #[test]
    fn the_value_source_is_reported_precisely() {
        with_temp_config(|m| {
            let _ = m.update(Message::LiveLoaded(vec![
                live_value("input:repeat_rate", Value::Int(25), false),
                live_value("input:kb_layout", Value::Text("de".into()), true),
            ]));
            assert_eq!(
                m.rows().effective(catalog::get("input:repeat_rate").unwrap()).1,
                Source::Default
            );
            assert_eq!(
                m.rows().effective(catalog::get("input:kb_layout").unwrap()).1,
                Source::UserConfig
            );

            let _ = m.update(Message::Set("input:kb_layout", Value::Text("us".into())));
            assert_eq!(
                m.rows().effective(catalog::get("input:kb_layout").unwrap()),
                (Value::Text("us".into()), Source::Owned),
                "once owned, what the user chose wins over what's live"
            );
        });
    }

    /// An owned value must keep showing even when the live read disagrees
    /// — between saving and Hyprland reloading, they legitimately differ,
    /// and the control must not flicker back to the old value.
    #[test]
    fn an_owned_value_outranks_a_stale_live_read() {
        with_temp_config(|m| {
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(45)));
            let _ = m.update(Message::LiveLoaded(vec![live_value(
                "input:repeat_rate",
                Value::Int(25),
                false,
            )]));
            assert_eq!(
                m.rows().effective(catalog::get("input:repeat_rate").unwrap()).0,
                Value::Int(45)
            );
        });
    }

    /// A failed live read must not break the screen — every row still
    /// renders, falling back to the catalog default.
    #[test]
    fn a_failed_live_read_leaves_the_screen_usable() {
        with_temp_config(|m| {
            let _ = m.update(Message::LiveLoaded(Vec::new()));
            let _ = m.view(FontScale::default());
            assert_eq!(
                m.rows().effective(catalog::get("input:repeat_rate").unwrap()).0,
                Value::Int(25)
            );
        });
    }

    /// Text fields go through the same resolver, so a layout the user's
    /// config sets shows up in the box rather than the catalog's "us".
    #[test]
    fn a_text_field_shows_the_live_value_too() {
        with_temp_config(|m| {
            let _ = m.update(Message::LiveLoaded(vec![live_value(
                "input:kb_layout",
                Value::Text("de,fr".into()),
                true,
            )]));
            let setting = catalog::get("input:kb_layout").unwrap();
            assert_eq!(m.rows().shown_text(setting), "de,fr");
        });
    }

    fn xkb_sample() -> hyprforge_input::xkb::Catalogue {
        hyprforge_input::xkb::parse(
            "! layout\n  us  English (US)\n  de  German\n\
             ! variant\n  colemak  us: English (Colemak)\n  neo  de: German (Neo 2)\n\
             ! model\n  pc105  Generic 105-key PC\n",
        )
    }

    /// The value is a code, the thing a user knows is a name, and a wrong
    /// code is accepted silently — XKB falls back and the keyboard simply
    /// doesn't change.
    #[test]
    fn keyboard_fields_become_pickers_once_xkb_is_read() {
        with_temp_config(|m| {
            assert!(m.choices.is_empty(), "a text field until the scan returns");
            let _ = m.update(Message::ChoicesLoaded(Installed { xkb: xkb_sample(), monitors: Vec::new() }));
            let layouts = &m.choices["input:kb_layout"];
            assert!(layouts.iter().any(|c| c.value == "us"));
            assert!(
                layouts.iter().any(|c| c.label.contains("English (US)")),
                "the picker has to show the name, not just the code"
            );
            assert!(m.choices.contains_key("input:kb_model"));
        });
    }

    /// The rules file lists over 400 variants and only a handful belong
    /// to any one layout, so the list follows the chosen layout.
    #[test]
    fn the_variant_list_follows_the_chosen_layout() {
        with_temp_config(|m| {
            let _ = m.update(Message::ChoicesLoaded(Installed { xkb: xkb_sample(), monitors: Vec::new() }));
            let _ = m.update(Message::Set("input:kb_layout", Value::Text("us".into())));
            let variants = &m.choices["input:kb_variant"];
            assert!(variants.iter().any(|c| c.value == "colemak"));
            assert!(!variants.iter().any(|c| c.value == "neo"), "that one is German");

            let _ = m.update(Message::Set("input:kb_layout", Value::Text("de".into())));
            let variants = &m.choices["input:kb_variant"];
            assert!(variants.iter().any(|c| c.value == "neo"));
            assert!(!variants.iter().any(|c| c.value == "colemak"));
        });
    }

    /// A blank variant is every layout's default and has to be
    /// selectable, or the field is one-way.
    #[test]
    fn the_default_variant_is_selectable() {
        with_temp_config(|m| {
            let _ = m.update(Message::ChoicesLoaded(Installed { xkb: xkb_sample(), monitors: Vec::new() }));
            let _ = m.update(Message::Set("input:kb_layout", Value::Text("us".into())));
            assert!(m.choices["input:kb_variant"].iter().any(|c| c.value.is_empty()));
        });
    }

    /// A layout with no variants must not leave an empty dropdown, which
    /// isn't a control at all.
    #[test]
    fn a_layout_without_variants_falls_back_to_a_text_field() {
        with_temp_config(|m| {
            let _ = m.update(Message::ChoicesLoaded(Installed { xkb: xkb_sample(), monitors: Vec::new() }));
            let _ = m.update(Message::Set("input:kb_layout", Value::Text("nonesuch".into())));
            assert!(!m.choices.contains_key("input:kb_variant"));
        });
    }

    /// `kb_layout = "us,cz"` is the switchable-layout pattern, and a
    /// single-select dropdown can't express it — offering one would
    /// replace both layouts with whichever was clicked. The row falls
    /// back to a text field, which can.
    #[test]
    fn a_multi_layout_value_is_not_offered_a_single_select_picker() {
        with_temp_config(|m| {
            let _ = m.update(Message::ChoicesLoaded(Installed { xkb: xkb_sample(), monitors: Vec::new() }));
            let _ = m.update(Message::Set("input:kb_layout", Value::Text("us,de".into())));
            // The choices still exist; the row is what declines to use
            // them, so building the view is what proves it's handled.
            assert!(m.choices.contains_key("input:kb_layout"));
            let _ = m.view(FontScale::default());
            assert_eq!(
                m.settings().get("input:kb_layout"),
                Some(&Value::Text("us,de".into())),
                "both layouts must survive being displayed"
            );
        });
    }

    #[test]
    fn the_mapped_display_field_offers_connected_monitors() {
        with_temp_config(|m| {
            let _ = m.update(Message::ChoicesLoaded(Installed {
                xkb: Default::default(),
                monitors: vec!["eDP-2".into(), "DP-3".into()],
            }));
            let monitors = &m.choices["input:touchdevice:output"];
            assert_eq!(monitors.len(), 2);
            assert!(monitors.iter().any(|c| c.value == "eDP-2"));
        });
    }

    /// The draft bar only exists while something is typed, and the Apply
    /// button is the only way to reach it — a bar that never appears would
    /// strand every text field on the screen.
    #[test]
    fn the_apply_bar_appears_only_while_a_draft_is_pending() {
        with_temp_config(|m| {
            assert!(m.drafts.is_empty());
            let _ = m.update(Message::DraftChanged("input:repeat_rate", "45".into()));
            assert!(!m.drafts.is_empty(), "the bar's condition must now hold");
            let _ = m.update(Message::ApplyDrafts);
            assert!(m.drafts.is_empty(), "and stop holding once applied");
        });
    }

    // --- the two pages ---------------------------------------------------------

    /// Whether `page` draws something saying exactly `text`.
    fn says(page: Element<'_, Message>, text: &str) -> bool {
        hyprforge_ui::density::init(hyprforge_ui::density::Density::Comfortable);
        let mut sim = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1100.0, 4000.0), page);
        sim.find(text).is_ok()
    }

    /// Where `text` is, down the page.
    fn y_of(page: Element<'_, Message>, text: &str) -> f32 {
        hyprforge_ui::density::init(hyprforge_ui::density::Density::Comfortable);
        let mut sim = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1100.0, 4000.0), page);
        sim.find(text).unwrap_or_else(|_| panic!("something saying {text:?}")).bounds().y
    }

    fn first(m: &InputModule, gestures: usize) -> Element<'_, Message> {
        m.keyboard_and_mouse_page(FontScale::default(), gestures, false, Instant::now())
    }

    /// The rows this module gives Advanced, Behaviour's then its own group's,
    /// with nothing typed in Advanced's filter.
    fn advanced(m: &InputModule) -> Element<'_, Message> {
        let rows = |section| m.advanced_rows(section, "", FontScale::default(), Instant::now());
        let mut all = rows(Section::Focus);
        all.extend(rows(Section::FineTuning));
        column(all).into()
    }

    /// What `element` draws, at 100% in a window `w` by `h`: the pixels, for a
    /// test that asks whether two pages look different.
    fn pixels_of(element: Element<'_, Message>, w: f32, h: f32) -> Vec<u8> {
        use iced_runtime::user_interface::{Cache, UserInterface};
        hyprforge_ui::density::init(hyprforge_ui::density::Density::Comfortable);
        let size = iced::Size::new(w, h);
        let mut renderer = iced::Renderer::Secondary(iced_tiny_skia::Renderer::new(iced::Font::DEFAULT, iced::Pixels(14.0)));
        let mut ui = UserInterface::build(element, size, Cache::default(), &mut renderer);
        let cursor = iced::mouse::Cursor::Unavailable;
        let _ = ui.update(
            &[iced::Event::Window(iced::window::Event::RedrawRequested(std::time::Instant::now()))],
            cursor,
            &mut renderer,
            &mut iced_runtime::core::clipboard::Null,
            &mut Vec::new(),
        );
        ui.draw(&mut renderer, &iced::Theme::Dark, &iced_runtime::core::renderer::Style { text_color: iced::Color::WHITE }, cursor);
        let iced::Renderer::Secondary(mut skia) = renderer else { unreachable!() };
        let (pw, ph) = (w as u32, h as u32);
        let mut pixmap = tiny_skia::Pixmap::new(pw, ph).unwrap();
        let mut mask = tiny_skia::Mask::new(pw, ph).unwrap();
        skia.draw(
            &mut pixmap.as_mut(),
            &mut mask,
            &iced_tiny_skia::graphics::Viewport::with_physical_size(iced::Size::new(pw, ph), 1.0),
            &[iced::Rectangle::with_size(size)],
            iced::Color::BLACK,
        );
        drop(ui);
        pixmap.data().to_vec()
    }

    /// The link to Touchpad gestures wears the warning dot while a gesture
    /// waits for Apply: the page it leads to has a draft of its own, and this
    /// link is the way there from the pages above it.
    #[test]
    fn the_link_to_touchpad_gestures_wears_the_dot_while_a_gesture_waits_and_only_then() {
        with_temp_config(|m| {
            plugged(m, true, false, false);
            let calm = pixels_of(m.keyboard_and_mouse_page(FontScale::default(), 2, false, Instant::now()), 700.0, 700.0);
            let again = pixels_of(m.keyboard_and_mouse_page(FontScale::default(), 2, false, Instant::now()), 700.0, 700.0);
            let waiting = pixels_of(m.keyboard_and_mouse_page(FontScale::default(), 2, true, Instant::now()), 700.0, 700.0);
            assert!(calm == again, "drawing is steady, so a difference is the dot");
            assert!(calm != waiting, "the dot is drawn");
        });
    }

    fn more(m: &InputModule) -> Element<'_, Message> {
        m.more_page(FontScale::default(), Instant::now())
    }

    fn plugged(m: &mut InputModule, touchpad: bool, touchscreen: bool, tablet: bool) {
        m.plugged = Reading::Ready(Plugged { keyboard: true, mouse: true, touchpad, touchscreen, tablet });
    }

    #[test]
    fn keyboard_and_mouse_shows_six_rows_with_a_touchpad_and_four_without() {
        with_temp_config(|m| {
            let drawn = |m: &InputModule| placement::drawn_keys(Page::KeyboardAndMouse, None, &m.plugged);
            plugged(m, true, false, false);
            assert_eq!(drawn(m).len(), 6);
            for label in [
                "Keyboard layout",
                "Pointer speed",
                "Tap to click",
                "Natural scrolling",
                "Ignore the touchpad while typing",
                "Right-click with two fingers",
            ] {
                assert!(says(first(m, 0), label), "{label}");
            }
            assert!(!says(first(m, 0), "Swap left and right buttons"), "that is the deeper page's with a touchpad");

            plugged(m, false, false, false);
            assert_eq!(drawn(m).len(), 4);
            for label in ["Keyboard layout", "Pointer speed", "Natural scrolling", "Swap left and right buttons"] {
                assert!(says(first(m, 0), label), "{label}");
            }
        });
    }

    #[test]
    fn without_a_touchpad_the_mouse_rows_move_up_and_no_line_says_there_is_none() {
        with_temp_config(|m| {
            plugged(m, false, false, false);
            for line in ["No touchpad", "no touchpad", "There is no touchpad", "This computer has no touchpad", "Touchpad gestures"] {
                assert!(!says(first(m, 0), line), "{line:?} on the first view");
            }
            // And they are not drawn a second time on the deeper page.
            assert!(!placement::drawn_keys(Page::MoreKeyboardAndMouse, Some(Section::Mouse), &m.plugged).contains(&"input:left_handed"));
            assert!(!says(more(m), "Swap left and right buttons"));
            assert!(!says(more(m), "Touchpad"), "no section for a device that is not there");
            // With a touchpad it is the other way round.
            plugged(m, true, false, false);
            assert!(says(more(m), "Swap left and right buttons"));
        });
    }

    /// "Could not tell" is not "no touchpad": the udev database unreadable,
    /// or not yet read, leaves every device's rows where they always were.
    #[test]
    fn an_unread_device_list_draws_the_touchpad_rows_as_today_and_hides_nothing() {
        with_temp_config(|m| {
            for unknown in [Reading::Pending, Reading::Silent] {
                m.plugged = unknown.clone();
                assert_eq!(placement::drawn_keys(Page::KeyboardAndMouse, None, &m.plugged).len(), 6, "{unknown:?}");
                assert!(says(first(m, 0), "Tap to click"), "{unknown:?}");
                assert!(says(first(m, 0), "Touchpad gestures"), "the link stays: {unknown:?}");
                for section in ["Touchpad", "Touchscreen", "Drawing tablet and pen"] {
                    assert!(says(more(m), section), "{section} while {unknown:?}");
                }
            }
            // The read that fails is `Silent`, not an empty list of devices.
            let _ = m.update(Message::PluggedRead(Err("couldn't read the udev database".into())));
            assert_eq!(m.plugged, Reading::Silent);
            assert!(says(first(m, 0), "Tap to click"));
            let _ = m.update(Message::PluggedRead(Ok(Plugged { keyboard: true, ..Plugged::default() })));
            assert!(!says(first(m, 0), "Tap to click"), "an answer that says no touchpad does hide them");
        });
    }

    /// `mouse` is true on most laptops (a touchpad's companion pointer), so
    /// it decides nothing about the touchpad rows.
    #[test]
    fn a_laptops_companion_mouse_does_not_hide_the_touchpad_rows() {
        with_temp_config(|m| {
            m.plugged = Reading::Ready(Plugged { keyboard: true, mouse: true, touchpad: true, ..Plugged::default() });
            assert!(says(first(m, 0), "Tap to click"));
            m.plugged = Reading::Ready(Plugged { keyboard: true, mouse: true, touchpad: false, ..Plugged::default() });
            assert!(!says(first(m, 0), "Tap to click"), "a mouse alone is a desk");
        });
    }

    #[test]
    fn the_keyboard_layout_is_shown_by_its_name_and_its_code_only_with_config_names() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            // The label is the name; the code is never part of it.
            let layouts = &m.choices["input:kb_layout"];
            assert!(layouts.iter().all(|c| !c.label.contains(&c.value) || c.label == "English (US)"), "{layouts:?}");
            assert!(layouts.iter().all(|c| !c.label.contains('\u{2014}')), "no `name — code`: {layouts:?}");
            assert!(layouts.iter().any(|c| c.label == "English (US)" && c.value == "us"));
            crate::prefs::set_show_config_names(false);
            assert!(!says(first(m, 0), "input:kb_layout = us"), "the code is not on the page");
            crate::prefs::set_show_config_names(true);
            assert!(says(first(m, 0), "input:kb_layout = us"), "it is on the config line with names shown");
            crate::prefs::set_show_config_names(false);
        });
    }

    /// The owner's call, 2026-12-15: a slider with nothing beside it left a
    /// person guessing where it was. Each says its value in words.
    #[test]
    fn each_slider_says_its_value_in_words_and_pointer_speed_says_how_fast_not_a_number() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            assert!(says(first(m, 0), "Pointer speed") && says(first(m, 0), "Normal"));
            assert!(!says(first(m, 0), "0.00"), "not a number");
            // The same row with numbers on reads the number: the words are this page's.
            let mut numbers = m.rows();
            numbers.plain_sliders = false;
            let setting = catalog::get("input:sensitivity").unwrap();
            assert!(says(numbers.row(setting, 0, FontScale::default()), "0.00"));
            let row = |key| m.rows().row(catalog::get(key).unwrap(), 0, FontScale::default());
            assert!(says(row("input:repeat_rate"), "25 a second"));
            assert!(says(row("input:repeat_delay"), "600 ms"));
            assert!(says(row("input:scroll_factor"), "1\u{d7}"));
            // A whole number with no words keeps its number: it is its meaning.
            assert!(says(row("input:scroll_button"), "0"));
            let words = |key, v| super::super::setting_rows::plain_readout(key, v).unwrap();
            assert_eq!(words("input:sensitivity", -1.0), "Very slow");
            assert_eq!(words("input:sensitivity", -0.3), "Slower");
            assert_eq!(words("input:sensitivity", 0.3), "Faster");
            assert_eq!(words("input:sensitivity", 1.0), "Very fast");
            assert_eq!(words("input:touchpad:scroll_factor", 1.5), "1.5\u{d7}");
        });
    }

    /// The owner's call, 2026-12-15: "Default / Adaptive / Flat" named the
    /// same thing twice and its opposite. A switch: off is flat.
    #[test]
    fn speeding_up_with_faster_movement_is_a_switch_and_off_then_on_is_no_change() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            assert!(says(more(m), "Speed up with faster movement"));
            for gone in ["Acceleration", "Default", "Adaptive", "Flat", "adaptive", "flat"] {
                assert!(!says(more(m), gone), "{gone}");
            }
            assert!(m.pending().is_none());
            let _ = m.update(Message::Set(ACCELERATION, Value::Text("flat".into())));
            assert_eq!(m.staged.draft().get(ACCELERATION), Some(&Value::Text("flat".into())), "off writes flat");
            // On again, with nothing stored: the key is not written at all.
            assert!(matches!(m.acceleration_on(), Message::Reset(ACCELERATION)));
            let _ = m.update(m.acceleration_on());
            assert!(m.pending().is_none(), "back where it started");
            // With "adaptive" stored, on again is that.
            let mut stored = m.staged.applied().clone();
            stored.set(ACCELERATION, Value::Text("adaptive".into()));
            m.staged = crate::staged::Staged::new(stored);
            let _ = m.update(Message::Set(ACCELERATION, Value::Text("flat".into())));
            let _ = m.update(m.acceleration_on());
            assert!(m.pending().is_none(), "off and on again is no change");
            // Off in the person's own config and nothing of ours: only writing over it turns it on.
            m.staged = crate::staged::Staged::new(Settings::default());
            m.live.insert(ACCELERATION, live_value(ACCELERATION, Value::Text("flat".into()), true));
            assert!(matches!(m.acceleration_on(), Message::Set(ACCELERATION, Value::Text(ref v)) if v == "adaptive"));
        });
    }

    #[test]
    fn the_more_page_is_a_section_per_device_and_advanced_holds_every_key_placed_nowhere_else() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::EveryDevice);
            let heading = |page: Element<'_, Message>, text| y_of(page, text);
            let order = ["Keyboard", "Mouse", "Touchpad", "Touchscreen", "Drawing tablet and pen"];
            let ys: Vec<f32> = order.iter().map(|t| heading(more(m), t)).collect();
            assert!(ys.windows(2).all(|w| w[0] < w[1]), "in this order: {ys:?}");
            assert!(!says(more(m), "Fine-tuning") && !says(more(m), "Layout rules"), "the long tail is Advanced's");

            let mut placed: Vec<&str> = placement::input_keys(Page::KeyboardAndMouse, None, &m.plugged);
            for section in Section::ALL {
                placed.extend(placement::input_keys(Page::MoreKeyboardAndMouse, Some(section), &m.plugged));
            }
            placed.extend(placement::input_keys(Page::Advanced, Some(Section::Focus), &m.plugged));
            let fine = placement::input_keys(Page::Advanced, Some(Section::FineTuning), &m.plugged);
            let rest: Vec<&str> = CATALOG.settings.iter().map(|s| s.key).filter(|k| !placed.contains(k)).collect();
            assert_eq!(fine, rest, "every key placed nowhere else, in catalog order");
            assert!(fine.contains(&"input:kb_rules") && fine.contains(&"input:kb_model"));
            assert!(says(advanced(m), "Layout rules") && says(advanced(m), "Keyboard model") && says(advanced(m), "Focus follows the pointer"));
        });
    }

    #[test]
    fn a_device_section_appears_only_while_that_device_is_plugged_in() {
        with_temp_config(|m| {
            plugged(m, false, false, false);
            for section in ["Touchpad", "Touchscreen", "Drawing tablet and pen"] {
                assert!(!says(more(m), section), "{section} with nothing plugged in");
            }
            assert!(says(more(m), "Keyboard") && says(more(m), "Mouse"));
            plugged(m, true, false, false);
            assert!(says(more(m), "Touchpad") && !says(more(m), "Touchscreen"));
            plugged(m, false, true, false);
            assert!(says(more(m), "Touchscreen") && says(more(m), "Use the touchscreen") && !says(more(m), "Touchpad"));
            plugged(m, false, false, true);
            assert!(says(more(m), "Drawing tablet and pen") && says(more(m), "Move like a mouse"));
            plugged(m, false, false, false);
            assert!(!says(more(m), "Move like a mouse") && !says(more(m), "Use the touchscreen"));
        });
    }

    #[test]
    fn every_input_key_is_drawn_on_exactly_one_of_the_two_pages() {
        with_temp_config(|m| {
            for unknown in [Reading::Pending, Reading::Silent] {
                m.plugged = unknown;
                // Rows by key, not by row: three keys are drawn as several (the
                // layouts, and the options), and each is one key on one page.
                let rows = |page, sections: &[Option<Section>]| {
                    sections
                        .iter()
                        .map(|s| {
                            placement::drawn_keys(page, *s, &m.plugged)
                                .into_iter()
                                .filter(|key| !m.rows_for_key(key, 0, FontScale::default(), Instant::now()).is_empty())
                                .count()
                        })
                        .sum::<usize>()
                };
                let on_first = rows(Page::KeyboardAndMouse, &[None]);
                let sections: Vec<Option<Section>> = Section::ALL.iter().map(|s| Some(*s)).collect();
                let on_more = rows(Page::MoreKeyboardAndMouse, &sections);
                let on_advanced = rows(Page::Advanced, &[Some(Section::Focus), Some(Section::FineTuning)]);
                assert_eq!(on_first + on_more + on_advanced, CATALOG.settings.len(), "the rows the three pages build are the catalog, once");
            }
            plugged(m, false, false, false);
            let rows = |page, section| {
                placement::drawn_keys(page, section, &m.plugged)
                    .into_iter()
                    .filter(|key| !m.rows_for_key(key, 0, FontScale::default(), Instant::now()).is_empty())
                    .count()
            };
            let drawn_here: usize = rows(Page::KeyboardAndMouse, None)
                + Section::ALL.iter().map(|s| rows(Page::MoreKeyboardAndMouse, Some(*s))).sum::<usize>()
                + rows(Page::Advanced, Some(Section::Focus))
                + rows(Page::Advanced, Some(Section::FineTuning));
            let hidden = CATALOG
                .settings
                .iter()
                .filter(|s| placement::input_place(s.key, &m.plugged).needs.is_some_and(|d| !placement::has_device(Some(d), &m.plugged)))
                .count();
            assert_eq!(drawn_here + hidden, CATALOG.settings.len(), "with nothing plugged in, only absent devices' rows are not drawn");
        });
    }

    #[test]
    fn the_more_page_has_no_filter_field_no_import_button_and_no_category_caption() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::EveryDevice);
            for gone in [
                "Filter settings\u{2026}",
                "Import from Hyprland",
                "Keyboard & pointer",
                "Applies to every input device unless a per-device setting overrides it.",
                "Only affects devices Hyprland recognizes as touchpads.",
            ] {
                assert!(!says(more(m), gone), "{gone:?} on More keyboard and mouse settings");
                assert!(!says(first(m, 0), gone), "{gone:?} on Keyboard and mouse");
            }
        });
    }

    #[test]
    fn an_unreadable_input_file_is_one_row_on_both_pages_and_apply_never_writes_over_it() {
        with_temp_config(|m| {
            running(m);
            let path = hyprforge_core::paths::input_toml_path();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "this is not = = toml").unwrap();
            m.reload_store();
            assert!(m.store_unreadable.is_some());
            for page in [first(m, 0), more(m)] {
                assert!(says(page, "Couldn't read your keyboard and mouse settings"));
            }
            for label in ["Keyboard layout", "Pointer speed", "Fine-tuning", "Touchpad gestures"] {
                assert!(!says(first(m, 0), label) && !says(more(m), label), "{label}: nothing can be staged over it");
            }
            assert!(m.placed_search_entries().is_empty(), "and nothing arrives at a row that is not there");
            // Even if something were somehow staged, Apply refuses.
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(30)));
            let task = m.update(Message::ApplyDrafts);
            assert_eq!(task.units(), 0);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "this is not = = toml", "the file is untouched");
        });
    }

    #[test]
    fn the_touchpad_gestures_link_says_how_many_and_is_absent_without_a_touchpad() {
        with_temp_config(|m| {
            plugged(m, true, false, false);
            assert!(says(first(m, 2), "Touchpad gestures") && says(first(m, 2), "2 gestures"));
            assert!(says(first(m, 1), "1 gesture"));
            assert!(says(first(m, 0), "Touchpad gestures") && !says(first(m, 0), "0 gestures"), "nothing when there are none");
            plugged(m, false, false, false);
            assert!(!says(first(m, 2), "Touchpad gestures"), "answered no touchpad: no link");
            assert!(says(first(m, 2), "More keyboard and mouse settings"), "the other link stays");
            m.plugged = Reading::Silent;
            assert!(says(first(m, 2), "Touchpad gestures"), "could not tell: it stays");
        });
    }

    /// The owner's call, 2026-12-15: the page reads the way a person comes
    /// to it — the keyboard, the pointer, the touchpad with its gestures —
    /// each under its label, and the link to everything else last.
    #[test]
    fn the_first_view_is_keyboard_then_pointer_then_touchpad_and_the_more_link_is_last() {
        with_temp_config(|m| {
            plugged(m, true, false, false);
            let at = |text| y_of(first(m, 2), text);
            let order = [
                "Keyboard",
                "Keyboard layout",
                "Other layouts",
                "Mouse and touchpad",
                "Pointer speed",
                "Touchpad",
                "Tap to click",
                "Right-click with two fingers",
                "Touchpad gestures",
                "More keyboard and mouse settings",
            ];
            let ys: Vec<f32> = order.iter().map(|t| at(t)).collect();
            assert!(ys.windows(2).all(|w| w[0] < w[1]), "in this order: {:?}", order.iter().zip(&ys).collect::<Vec<_>>());
            // A desk: one list for the mouse, and no touchpad's.
            plugged(m, false, false, false);
            assert!(says(first(m, 0), "Mouse") && !says(first(m, 0), "Mouse and touchpad") && !says(first(m, 0), "Touchpad"));
            assert!(y_of(first(m, 0), "Swap left and right buttons") < y_of(first(m, 0), "More keyboard and mouse settings"));
        });
    }

    #[test]
    fn the_dot_on_the_more_link_lights_only_for_a_change_that_is_on_that_page() {
        with_temp_config(|m| {
            plugged(m, true, false, false);
            assert!(!m.more_page_has_changes());
            // On this page: its own bar says so, and the link does not.
            let _ = m.update(Message::Set("input:touchpad:tap_to_click", Value::Bool(false)));
            assert!(m.pending().is_some() && !m.more_page_has_changes());
            // Typed text for a key on the other page lights it, and so does a staged one.
            let _ = m.update(Message::DraftChanged("input:repeat_delay", "450".into()));
            assert!(m.more_page_has_changes(), "a typed draft for a key on More");
            let _ = m.update(Message::DiscardDrafts);
            let _ = m.update(Message::Set("input:numlock_by_default", Value::Bool(true)));
            assert!(m.more_page_has_changes(), "a staged change on More");
            // The mouse pair moves with the touchpad: on a desk it is this page's.
            let _ = m.update(Message::DiscardDrafts);
            plugged(m, false, false, false);
            let _ = m.update(Message::Set("input:left_handed", Value::Bool(true)));
            assert!(!m.more_page_has_changes(), "a desk's Swap buttons is on the first page");
            plugged(m, true, false, false);
            assert!(m.more_page_has_changes(), "a laptop's is on More");
        });
    }

    /// A failed put-back is a failure of its own. What is on disk is then read,
    /// not assumed: here the file's name has become a directory, so there is no
    /// file to read, and that is the unreadable row — nothing says a refused
    /// value is stored, and nothing can be written over it.
    #[test]
    fn a_put_back_that_leaves_nothing_to_read_is_the_unreadable_row_and_never_a_stored_claim() {
        with_temp_config(|m| {
            running(m);
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(30)));
            apply_and_hear(m, Ok(()));
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(99)));
            let _ = m.update(Message::ApplyDrafts);
            let path = hyprforge_core::paths::input_toml_path();
            std::fs::remove_file(&path).unwrap();
            std::fs::create_dir(&path).unwrap();
            let _ = m.update(Message::Reloaded(Err("bad value".into())));
            assert!(m.store_unreadable.is_some(), "re-read: there is nothing readable");
            for page in [first(m, 0), more(m)] {
                assert!(says(page, "Couldn't read your keyboard and mouse settings"));
            }
            assert!(m.pending().is_none() && m.applied().is_none(), "no bar over the unreadable row");
            assert_eq!(m.update(Message::ApplyDrafts).units(), 0, "and nothing can be written over it");
        });
    }

    /// The put-back fails but the file reads: what is there is what is stored
    /// (the refused value), and the settings from before the Apply are what
    /// waits, so the bar's Apply is the way back.
    #[test]
    fn a_readable_refused_file_leaves_apply_offering_the_old_values() {
        use std::os::unix::fs::PermissionsExt;
        with_temp_config(|m| {
            running(m);
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(30)));
            apply_and_hear(m, Ok(()));
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(99)));
            let _ = m.update(Message::ApplyDrafts);
            // A real failing write: the directory will not take a new file, so the
            // atomic rename that would put the old value back cannot happen, while
            // the file itself still reads.
            let dir = hyprforge_core::paths::input_toml_path().parent().unwrap().to_path_buf();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
            let _ = m.update(Message::Reloaded(Err("bad value".into())));
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(matches!(m.failure, Some(Failure::Unrestored(_))), "{:?}", m.failure);
            assert!(m.store_unreadable.is_none());
            assert_eq!(m.staged.applied().get("input:repeat_rate"), Some(&Value::Int(99)), "what the file really holds");
            assert_eq!(m.settings().get("input:repeat_rate"), Some(&Value::Int(30)), "and what waits is what was there before");
            assert!(m.pending().is_some());
            apply_and_hear(m, Ok(()));
            assert_eq!(on_disk().get("input:repeat_rate"), Some(&Value::Int(30)), "Apply puts it back");
        });
    }

    #[test]
    fn both_pages_say_so_when_the_config_is_not_a_lua_one_and_a_save_says_what_is_true() {
        with_temp_config(|m| {
            m.config = hyprforge_core::lua_setup::HyprConfig::ConfOnly(PathBuf::from("hyprland.conf"));
            for page in [first(m, 0), more(m)] {
                assert!(says(page, "Hyprland isn't using these settings yet"));
            }
            assert!(!says(first(m, 0), "Setup required"), "no heading over it, and no paragraph under it");
            let hint = "You're using Hyprland's hyprland.conf format. Hyprforge generates Lua input settings and sources them with require(), which only the Lua config supports \u{2014} so it won't modify your .conf.";
            assert!(!says(first(m, 0), hint), "config jargon is not on a page for people");
            crate::prefs::set_show_config_names(true);
            assert!(says(first(m, 0), hint), "it is there for someone who asked for config names");
            crate::prefs::set_show_config_names(false);
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(30)));
            let _ = m.update(Message::ApplyDrafts);
            let saved = m.applied().expect("written, so Saved");
            assert!(saved.summary.starts_with("Saved") && saved.summary.contains("won't use it"), "{}", saved.summary);
            assert!(!saved.summary.contains("starts"), "nothing is said to take effect when Hyprland starts");
            m.config = hyprforge_core::lua_setup::HyprConfig::Lua(PathBuf::from("hyprland.lua"));
            for page in [first(m, 0), more(m)] {
                assert!(!says(page, "Hyprland isn't using these settings yet"), "no row for a config that can take it");
            }
        });
    }

    /// Until D5 makes it an offer, Import stays reachable: the last row of the
    /// More page, and the review in place of the page while it is open.
    #[test]
    fn bring_in_settings_is_the_last_row_of_the_more_page_and_opens_the_review() {
        with_temp_config(|m| {
            assert!(says(more(m), "Bring in settings from your Hyprland config"));
            assert!(!says(first(m, 0), "Bring in settings from your Hyprland config"), "only on the long page");
            let task = m.update(Message::ImportOpen);
            assert!(task.units() > 0, "reading the config is started");
            assert!(m.import_review.is_some());
            assert!(says(more(m), "Reading your Hyprland config\u{2026}"), "the review is drawn in place of the page");
            assert!(!says(more(m), "Repeat delay"));
            let _ = m.update(Message::ImportCancel);
            assert!(says(more(m), "Repeat delay"));
        });
    }

    #[test]
    fn a_confirmed_import_is_refused_while_a_write_is_being_heard_back() {
        with_temp_config(|m| {
            running(m);
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(30)));
            let _ = m.update(Message::ApplyDrafts);
            let _ = m.update(Message::ImportEvaluated(config_result("hyprland.lua", serde_json::json!({ "input": { "kb_layout": "de" } }))));
            let _ = m.update(Message::ImportConfirm);
            assert!(m.import_review.is_some(), "the review stays: nothing was imported");
            assert!(m.status.is_none(), "and nothing says it was");
            let _ = m.update(Message::Reloaded(Ok(())));
            let _ = m.update(Message::ImportConfirm);
            assert!(m.import_review.is_none());
        });
    }

    #[test]
    fn no_row_on_the_two_pages_offers_reset_and_advanceds_keep_it() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            let _ = m.update(Message::Set("input:touchpad:tap_to_click", Value::Bool(false)));
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(40)));
            assert!(!says(first(m, 0), "Reset"), "a row is put back by choosing its value");
            assert!(!says(more(m), "Reset"));
            let _ = m.update(Message::Set("input:kb_rules", Value::Text("evdev".into())));
            assert!(says(advanced(m), "Reset"), "Advanced's rows keep it, as System's there do");
        });
    }

    /// What Advanced draws is counted, applied and discarded there: this
    /// module's own bar is the two pages' rows, and an Apply here leaves a
    /// change waiting on Advanced exactly where it is.
    #[test]
    fn a_change_on_advanced_is_not_this_bars_and_an_apply_here_leaves_it_waiting() {
        with_temp_config(|m| {
            running(m);
            let _ = m.update(Message::Set("input:kb_rules", Value::Text("evdev".into())));
            assert!(m.pending().is_none(), "Advanced's, not this page's");
            assert_eq!(m.changes_in(&placement::ON_ADVANCED), 1);
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(40)));
            assert!(m.pending().is_some_and(|p| p.summary == hyprforge_ui::widgets::pending_label(1)));
            apply_and_hear(m, Ok(()));
            assert_eq!(on_disk().get("input:repeat_rate"), Some(&Value::Int(40)));
            assert_eq!(on_disk().get("input:kb_rules"), None, "Advanced's waits for Advanced's Apply");
            assert_eq!(m.changes_in(&placement::ON_ADVANCED), 1, "and still waits");
            // Discard here leaves it too; Advanced's Discard takes it.
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(50)));
            let _ = m.update(Message::DiscardDrafts);
            assert_eq!(m.changes_in(&placement::ON_ADVANCED), 1);
            let _ = m.update(Message::DiscardKeys(placement::ON_ADVANCED.as_slice()));
            assert_eq!(m.changes_in(&placement::ON_ADVANCED), 0);
        });
    }

    /// The drawing's Repeat delay is a slider. Its range is 1 to 2000, too wide
    /// to slide a millisecond at a time, so it slides in the step chosen for it.
    #[test]
    fn repeat_delay_is_a_slider_and_the_default_is_one_of_its_places() {
        with_temp_config(|m| {
            let delay = catalog::get("input:repeat_delay").unwrap();
            // A field would show 600; the slider says it in milliseconds.
            assert!(says(m.rows().row(delay, 0, FontScale::default()), "600 ms"));
            let mut numbers = m.rows();
            numbers.plain_sliders = false;
            assert!(says(numbers.row(delay, 0, FontScale::default()), "600"), "with numbers on it is a slider reading 600");
            assert_eq!(super::super::setting_rows::coarse_step_for_test("input:repeat_delay"), Some(50));
            assert_eq!(600 % 50, 0);
        });
    }

    #[test]
    fn the_device_list_is_read_at_startup_so_search_never_offers_rows_for_a_device_that_is_not_there() {
        // `new()` batches the read (a task a unit test does not start); what the
        // read's answer does to the search is the half that can be asserted.
        with_temp_config(|m| {
            let _ = m.update(Message::PluggedRead(Ok(Plugged { keyboard: true, ..Plugged::default() })));
            let keys: Vec<&str> = m.placed_search_entries().iter().map(|(_, e)| e.key).collect();
            assert!(!keys.contains(&"input:touchpad:tap_to_click"), "answered: no touchpad, so none of its rows");
        });
    }

    /// An Undo pressed while an *Apply* is being written must not take the
    /// previous settings into the draft, only to have the write refused.
    #[test]
    fn an_undo_pressed_while_an_apply_is_being_heard_back_leaves_the_draft_alone() {
        with_temp_config(|m| {
            running(m);
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(30)));
            apply_and_hear(m, Ok(()));
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(60)));
            let _ = m.update(Message::ApplyDrafts);
            assert_eq!(m.update(Message::Undo).units(), 0);
            assert_eq!(m.settings().get("input:repeat_rate"), Some(&Value::Int(60)), "the choice is not taken back");
        });
    }

    // --- K2: the layouts, and three of the options -----------------------------------

    /// What `input.toml` holds for the keyboard: stored and applied, as if read at
    /// start, so a draft is a difference from it.
    fn store(m: &mut InputModule, layout: &str, variant: &str, options: &str) {
        let mut s = Settings::default();
        s.set(kb::LAYOUT, Value::Text(layout.into()));
        if !variant.is_empty() {
            s.set(kb::VARIANT, Value::Text(variant.into()));
        }
        if !options.is_empty() {
            s.set(kb::OPTIONS, Value::Text(options.into()));
        }
        m.staged = crate::staged::Staged::new(s);
        m.rebuild_choices();
    }

    fn text_of(m: &InputModule, key: &str) -> Option<String> {
        m.settings().get(key).and_then(|v| v.as_text()).map(str::to_string)
    }

    fn card_says(m: &InputModule, names: bool, text: &str) -> bool {
        let scale = FontScale::default();
        says(m.dialog(scale, names).expect("the dialog is open").card.view(1100.0, scale), text)
    }

    fn pick(m: &mut InputModule, layout: &str, variant: &str) {
        let _ = m.update(Message::Keyboard(Edit::OpenPicker));
        let _ = m.update(Message::Keyboard(Edit::Choose(layout.into(), variant.into())));
        let _ = m.update(Message::Keyboard(Edit::Confirm));
    }

    #[test]
    fn a_layout_added_from_the_picker_waits_for_apply() {
        with_temp_config(|m| {
            running(m);
            m.render_fixture(InputFixture::Laptop);
            let task = m.update(Message::Keyboard(Edit::OpenPicker));
            assert!(task.units() > 0, "opening asks the search field for focus");
            assert!(m.dialog_open());
            let _ = m.update(Message::Keyboard(Edit::Choose("de".into(), "neo".into())));
            let _ = m.update(Message::Keyboard(Edit::Confirm));
            assert!(!m.dialog_open(), "Add closes the card");
            assert_eq!(text_of(m, kb::LAYOUT).as_deref(), Some("us,de"), "the second layout, after the first Hyprland is running");
            assert_eq!(text_of(m, kb::VARIANT).as_deref(), Some(",neo"), "and its variant in its own place");
            assert!(on_disk().is_empty(), "nothing is written by choosing");
            assert!(m.staged.applied().is_empty());
            let bar = m.pending().expect("the bar says so");
            assert_eq!(bar.summary, "2 pending changes", "a layout with its variant is one, and the switch key that comes with the first other layout the other");

            let task = m.update(Message::ApplyDrafts);
            assert!(task.units() > 0);
            assert_eq!(on_disk().get(kb::LAYOUT), Some(&Value::Text("us,de".into())));
            let lua = hyprforge_input::apply::generate(m.settings());
            assert!(lua.contains("us,de") && lua.contains(",neo"), "{lua}");
            let _ = m.update(Message::Reloaded(Ok(())));
            assert_eq!(m.staged.applied().get(kb::LAYOUT), Some(&Value::Text("us,de".into())));
            assert!(m.pending().is_none());
        });
    }

    #[test]
    fn cancelling_the_picker_leaves_the_draft_exactly_as_it_was() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            let _ = m.update(Message::Keyboard(Edit::Option(KbGroup::Caps, kb::Pick::Code("caps:escape".into()))));
            let before = m.settings().clone();
            let _ = m.update(Message::Keyboard(Edit::OpenPicker));
            let _ = m.update(Message::Keyboard(Edit::Search(Typed("ger".into()))));
            let _ = m.update(Message::Keyboard(Edit::Choose("de".into(), String::new())));
            let _ = m.update(Message::Keyboard(Edit::Cancel));
            assert!(!m.dialog_open());
            assert_eq!(m.settings(), &before, "what was typed and chosen in the card is not a draft");
            // And the card is new the next time.
            let _ = m.update(Message::Keyboard(Edit::OpenPicker));
            assert!(card_says(m, false, "Search layouts") && m.layout_picker.as_ref().is_some_and(|p| p.search.is_empty() && p.chosen.is_none()));
        });
    }

    #[test]
    fn the_add_button_does_nothing_until_a_layout_is_chosen_and_a_search_that_hides_it_unchooses_it() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            let _ = m.update(Message::Keyboard(Edit::OpenPicker));
            let scale = FontScale::default();
            assert!(m.dialog(scale, false).unwrap().card.confirm_message().is_none(), "Enter does nothing with none chosen");
            let _ = m.update(Message::Keyboard(Edit::Confirm));
            assert!(m.dialog_open(), "and Add with none chosen leaves the card where it is");
            assert!(m.pending().is_none());
            let _ = m.update(Message::Keyboard(Edit::Choose("de".into(), "neo".into())));
            assert!(m.dialog(scale, false).unwrap().card.confirm_message().is_some(), "now it can be pressed");
            let _ = m.update(Message::Keyboard(Edit::Search(Typed("neo".into()))));
            assert!(m.layout_picker.as_ref().unwrap().chosen.is_some(), "still in the list, still chosen");
            let _ = m.update(Message::Keyboard(Edit::Search(Typed("polish".into()))));
            assert!(m.layout_picker.as_ref().unwrap().chosen.is_none(), "no longer in the list: Enter would add what nobody can see");
            assert!(m.dialog(scale, false).unwrap().card.confirm_message().is_none());
        });
    }

    #[test]
    fn the_picker_lists_by_name_leaves_out_layouts_in_use_and_says_when_nothing_matches() {
        with_temp_config(|m| {
            store(m, "us,de", "", "");
            m.render_fixture(InputFixture::TwoLayouts);
            let _ = m.update(Message::Keyboard(Edit::OpenPicker));
            for word in ["French", "Polish", "Search layouts", "Standard"] {
                assert!(card_says(m, false, word), "{word}");
            }
            // Only the exact layout-and-variant pairs in use are left out.
            let listed: Vec<(String, String)> = m.picker_list().into_iter().map(|e| (e.layout, e.variant)).collect();
            assert!(!listed.contains(&("us".into(), String::new())), "English plain is in use");
            assert!(listed.contains(&("de".into(), String::new())), "German is used as Neo 2, so plain German can be added beside it");
            assert!(listed.contains(&("de".into(), "nodeadkeys".into())) && listed.contains(&("us".into(), "colemak".into())));
            assert!(!listed.contains(&("de".into(), "neo".into())), "German with Neo 2 is the very pair in use");
            assert!(card_says(m, false, "no dead keys") && !card_says(m, false, "Neo 2"));
            assert!(!card_says(m, false, "fr"), "no code without config names");
            assert!(card_says(m, true, "Standard \u{b7} fr"), "with them, the code is on the hint");
            let _ = m.update(Message::Keyboard(Edit::Search(Typed("klingon".into()))));
            assert!(card_says(m, false, "Nothing matches \u{201c}klingon\u{201d}."));
            assert!(!card_says(m, false, "French"));
        });
    }

    #[test]
    fn what_is_typed_in_the_dialog_is_never_shown_by_a_debug_line() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::AddLayoutSearch);
            let message = Message::Keyboard(Edit::Search(Typed("hunter2".into())));
            assert!(!format!("{message:?}").contains("hunter"));
            let _ = m.update(message);
            let shown = format!("{:?}", m.layout_picker);
            assert!(!shown.contains("hunter") && shown.contains("<7 chars>"), "{shown}");
        });
    }

    #[test]
    fn leaving_the_pages_closes_the_dialog_and_drops_what_was_typed() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::AddLayoutSearch);
            assert!(m.dialog_open());
            let _ = m.update(Message::Viewing(false));
            assert!(!m.dialog_open() && m.layout_picker.is_none());
            let _ = m.update(Message::Viewing(true));
            assert!(!m.dialog_open(), "and it does not come back on its own");
        });
    }

    #[test]
    fn removing_the_middle_layout_from_its_row_removes_its_variant_too_and_waits_for_apply() {
        with_temp_config(|m| {
            running(m);
            m.render_fixture(InputFixture::Laptop);
            store(m, "us,de,fr", ",neo,oss", "");
            let _ = m.update(Message::Keyboard(Edit::RemoveLayout(1)));
            assert_eq!(text_of(m, kb::LAYOUT).as_deref(), Some("us,fr"));
            assert_eq!(text_of(m, kb::VARIANT).as_deref(), Some(",oss"), "French keeps its own variant, in its new place");
            assert!(m.pending().is_some() && m.staged.applied().get(kb::LAYOUT) == Some(&Value::Text("us,de,fr".into())));
        });
    }

    #[test]
    fn the_first_pages_dropdown_changes_only_the_first_layout() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::TwoLayouts);
            let _ = m.update(Message::Keyboard(Edit::FirstLayout("fr".into())));
            assert_eq!(text_of(m, kb::LAYOUT).as_deref(), Some("fr,de"), "German is still second");
            assert_eq!(text_of(m, kb::VARIANT).as_deref(), Some(",neo"), "and still Neo 2");
            // A layout with its variant chosen on the More page: the variant goes with it.
            let _ = m.update(Message::Keyboard(Edit::FirstVariant("oss".into())));
            assert_eq!(text_of(m, kb::VARIANT).as_deref(), Some("oss,neo"));
            let _ = m.update(Message::Keyboard(Edit::FirstLayout("us".into())));
            assert_eq!(text_of(m, kb::VARIANT).as_deref(), Some(",neo"), "French's variant did not follow the first slot to English");
        });
    }

    #[test]
    fn layout_variant_is_the_first_layouts_and_offers_default_and_its_variants_only() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::TwoLayouts);
            let variants = &m.choices[kb::VARIANT];
            assert!(variants.iter().any(|c| c.value.is_empty() && c.label == "Default"));
            assert!(variants.iter().any(|c| c.value == "colemak") && !variants.iter().any(|c| c.value == "neo"), "English's, not German's");
            assert!(says(more(m), "Layout variant"));
        });
    }

    #[test]
    fn the_other_layouts_dialog_lists_each_by_name_with_its_variant_as_the_hint() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::TwoLayouts);
            let _ = m.update(Message::Keyboard(Edit::OpenLayouts));
            for word in ["Other layouts", "Add a layout", "German", "Neo 2"] {
                assert!(card_says(m, false, word), "{word}");
            }
            assert!(!card_says(m, false, "de"), "no code in it");
            assert!(card_says(m, true, "de(neo)") || {
                crate::prefs::set_show_config_names(true);
                let said = card_says(m, true, "de(neo)");
                crate::prefs::set_show_config_names(false);
                said
            }, "with config names, the code is on the row");
            let _ = m.update(Message::Keyboard(Edit::LayoutsCancel));
            // The More page's Keyboard section, in the order a person reads it:
            // the first layout's variant, what the keys do, then how they repeat.
            assert!(!says(more(m), "Other layouts") && !says(more(m), "German"), "the first view's now");
            let y = |t: &str| y_of(more(m), t);
            assert!(y("Layout variant") < y("Switch layouts with") && y("Switch layouts with") < y("Caps Lock key"));
            assert!(y("Caps Lock key") < y("Compose key") && y("Compose key") < y("Repeat delay") && y("Repeat speed") < y("Num Lock on at startup"));
            assert!(!says(more(m), "Keyboard model"), "Advanced's");
        });
    }

    #[test]
    fn switch_layouts_with_appears_only_with_two_layouts() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            assert!(!says(more(m), "Switch layouts with"), "one layout has nothing to switch between");
            assert!(says(more(m), "Caps Lock key") && says(more(m), "Compose key"));
            m.render_fixture(InputFixture::TwoLayouts);
            assert!(says(more(m), "Switch layouts with"));
            let _ = m.update(Message::Keyboard(Edit::RemoveLayout(1)));
            assert!(!says(more(m), "Switch layouts with"), "and it goes with the second layout");
        });
    }

    #[test]
    fn the_other_layouts_hint_names_the_others_and_the_switch_key() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            assert!(!says(first(m, 0), "German"), "nothing under the row with one layout");
            m.render_fixture(InputFixture::TwoLayouts);
            assert!(says(first(m, 0), "German, switch with Super + Space"));
            let _ = m.update(Message::Keyboard(Edit::Option(KbGroup::Switch, kb::Pick::Code("grp:alt_shift_toggle".into()))));
            assert!(says(first(m, 0), "German, switch with Alt + Shift"), "it follows the switch key");
            let _ = m.update(Message::Keyboard(Edit::Option(KbGroup::Switch, kb::Pick::Unset)));
            assert!(says(first(m, 0), "German") && !says(first(m, 0), "switch with"), "no key chosen, none named");
            m.render_fixture(InputFixture::HandWritten);
            assert!(says(first(m, 0), "German, switch with Super + Space or Alt + Shift"), "a string with two keys says both");
        });
    }

    #[test]
    fn a_stored_comma_list_no_longer_turns_the_layout_into_a_text_field() {
        with_temp_config(|m| {
            // The instrument first: a text field holding "us,de" is something this
            // simulator can see — the unreadable-rules fallback is one.
            m.render_fixture(InputFixture::RulesUnreadable);
            assert!(says(first(m, 0), "us,de"), "with no list to choose from the row is the catalog's text field");
            // With the rules read, the same stored value is a dropdown of names.
            m.render_fixture(InputFixture::TwoLayouts);
            assert!(!says(first(m, 0), "us,de"), "no text field holding the whole list");
            assert!(says(first(m, 0), "Keyboard layout"));
            let first_layout = m.layouts().first().cloned().unwrap();
            assert_eq!(first_layout.0, "us");
            assert!(m.choices[kb::LAYOUT].iter().any(|c| c.value == "us" && c.label == "English (US)"));
        });
    }

    #[test]
    fn lists_that_do_not_line_up_are_shown_as_xkb_reads_them_and_drawing_them_changes_nothing() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            // Fewer variants than layouts, as a hand-written file has them.
            store(m, "us,de,fr", "colemak", "");
            let (layout, variant) = (text_of(m, kb::LAYOUT), text_of(m, kb::VARIANT));
            assert_eq!(m.layouts().list, [("us".into(), "colemak".into()), ("de".into(), "".into()), ("fr".into(), "".into())]);
            assert!(says(first(m, 0), "German and French"), "Other layouts names both, with no switch key chosen");
            let _ = m.update(Message::Keyboard(Edit::OpenLayouts));
            assert!(card_says(m, false, "German") && card_says(m, false, "French"), "both other layouts are listed, by name");
            assert!(!card_says(m, false, "Colemak"), "colemak is the first layout's, in the Layout variant row, and not a hint on German's");
            let _ = m.update(Message::Keyboard(Edit::LayoutsCancel));
            let _ = m.update(Message::Viewing(true));
            assert!(m.pending().is_none() && !m.staged.is_dirty(), "opening and drawing never write the lists");
            assert_eq!((text_of(m, kb::LAYOUT), text_of(m, kb::VARIANT)), (layout, variant));
            // The person's own change is what aligns them.
            pick(m, "pl", "");
            assert_eq!(text_of(m, kb::LAYOUT).as_deref(), Some("us,de,fr,pl"));
            assert_eq!(text_of(m, kb::VARIANT).as_deref(), Some("colemak,,,"), "four slots, four variants");
            // More variants than layouts: the extra belongs to no layout, and is not carried onto the new one.
            store(m, "us", ",neo", "");
            assert_eq!(m.layouts().list, [("us".to_string(), String::new())]);
            pick(m, "fr", "");
            assert_eq!(text_of(m, kb::VARIANT).as_deref(), Some(""), "neo never applied to anything and does not now apply to French: the list is empty, and written so");
        });
    }

    #[test]
    fn an_options_string_written_by_hand_is_shown_as_itself_and_survives_a_change_to_one_row() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::HandWritten);
            let written = text_of(m, kb::OPTIONS).unwrap();
            let words = |m: &InputModule, g: KbGroup| kb::choices(g, &m.kb_options().get(g), &m.installed.xkb.options).1.label;
            assert_eq!(words(m, KbGroup::Switch), "Super + Space or Alt + Shift", "two keys are two keys, not one of them");
            assert_eq!(words(m, KbGroup::Caps), "Swap Esc and Caps Lock", "the rules file's own words");
            assert_eq!(words(m, KbGroup::Compose), "Caps Lock", "compose:caps is the Caps Lock key as Compose");
            // Drawing is not rewriting.
            let _ = says(more(m), "Switch layouts with");
            assert!(m.pending().is_none() && text_of(m, kb::OPTIONS).as_deref() == Some(written.as_str()));
            // Changing Compose changes Compose and nothing else, in the same place.
            let _ = m.update(Message::Keyboard(Edit::Option(KbGroup::Compose, kb::Pick::Code("compose:ralt".into()))));
            assert_eq!(
                text_of(m, kb::OPTIONS).as_deref(),
                Some("terminate:ctrl_alt_bksp,grp:win_space_toggle,grp:alt_shift_toggle,caps:swapescape,compose:ralt,lv3:ralt_switch")
            );
            // Choosing what is shown again changes nothing at all.
            let before = m.settings().clone();
            let _ = m.update(Message::Keyboard(Edit::Option(KbGroup::Switch, kb::Pick::Keep)));
            assert_eq!(m.settings(), &before, "the hand-written pair is not rewritten by being chosen");
            // Choosing a key for the row replaces both of that kind and keeps the rest.
            let _ = m.update(Message::Keyboard(Edit::Option(KbGroup::Switch, kb::Pick::Code("grp:ctrl_shift_toggle".into()))));
            assert_eq!(
                text_of(m, kb::OPTIONS).as_deref(),
                Some("terminate:ctrl_alt_bksp,grp:ctrl_shift_toggle,caps:swapescape,compose:ralt,lv3:ralt_switch")
            );
        });
    }

    #[test]
    fn options_no_row_models_keep_a_text_row_with_config_names_and_survive_apply_without_it() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::HandWritten);
            assert!(!says(more(m), "Layout options"), "raw codes are config: not on the page for people");
            assert!(!says(more(m), "terminate:ctrl_alt_bksp,grp:win_space_toggle"));
            crate::prefs::set_show_config_names(true);
            assert!(says(more(m), "Layout options"), "terminate: and lv3: are in the string and in no row");
            m.render_fixture(InputFixture::TwoLayouts);
            assert!(!says(more(m), "Layout options"), "nothing left over: no row for it");
            m.render_fixture(InputFixture::Laptop);
            assert!(!says(more(m), "Layout options"));
            crate::prefs::set_show_config_names(false);
        });
    }

    #[test]
    fn choosing_a_row_back_to_where_it_started_is_no_change_at_all() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            let _ = m.update(Message::Keyboard(Edit::Option(KbGroup::Caps, kb::Pick::Code("caps:escape".into()))));
            assert!(m.pending().is_some());
            assert_eq!(text_of(m, kb::OPTIONS).as_deref(), Some("caps:escape"));
            let _ = m.update(Message::Keyboard(Edit::Option(KbGroup::Caps, kb::Pick::Unset)));
            assert!(m.pending().is_none(), "Caps Lock as it was");
            assert!(m.settings().get(kb::OPTIONS).is_none(), "and no `kb_options = \"\"` is left in the draft to be written");
        });
    }

    #[test]
    fn an_option_a_users_own_config_sets_is_turned_off_by_writing_nothing_over_it_not_by_leaving_it() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            m.live.insert(kb::OPTIONS, Live { key: kb::OPTIONS, value: Value::Text("caps:escape".into()), set: true });
            assert_eq!(m.kb_options().get(KbGroup::Caps), Current::One("caps:escape".into()), "what is running is what the row shows");
            let _ = m.update(Message::Keyboard(Edit::Option(KbGroup::Caps, kb::Pick::Unset)));
            assert_eq!(text_of(m, kb::OPTIONS).as_deref(), Some(""), "an explicit empty string, which wins over the user's own config");
            assert!(m.pending().is_some());
        });
    }

    #[test]
    fn the_rules_that_could_not_be_read_are_one_row_and_nothing_is_staged_from_an_empty_list() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::RulesUnreadable);
            assert!(says(first(m, 0), "de \u{b7} Couldn't read the keyboard list"), "said, once, on Other layouts — and the stored layout, by its code: there are no words for it");
            assert!(!says(more(m), "Couldn't read the keyboard options"), "not said again on every row");
            for gone in ["Switch layouts with", "Caps Lock key", "Compose key", "Remove"] {
                assert!(!says(more(m), gone), "{gone} is not drawn from a list that is not there");
            }
            let before = m.settings().clone();
            for edit in [
                Edit::OpenPicker,
                Edit::RemoveLayout(1),
                Edit::FirstLayout("fr".into()),
                Edit::FirstVariant("x".into()),
                Edit::Option(KbGroup::Caps, kb::Pick::Unset),
                Edit::Option(KbGroup::Compose, kb::Pick::Code("compose:ralt".into())),
            ] {
                let _ = m.update(Message::Keyboard(edit));
            }
            let _ = m.update(Message::Keyboard(Edit::OpenLayouts));
            let _ = m.update(Message::Keyboard(Edit::LayoutsCancel));
            assert!(!m.dialog_open(), "a picker of nothing is not opened");
            assert_eq!(m.settings(), &before, "what is stored is untouched");
            assert!(m.pending().is_none());
            // Nothing read is not "no layouts": the stored list is still shown, as its own text.
            assert!(says(first(m, 0), "us,de"));
            // And the rules not yet read are not the rules unreadable.
            m.xkb_scanned = false;
            assert!(!says(first(m, 0), "Couldn't read the keyboard list"), "not yet is not could not");
        });
    }

    #[test]
    fn a_dropdown_choice_is_offered_only_if_this_machines_rules_list_it() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            m.installed.xkb.options.retain(|e| e.code != "caps:none");
            let (offered, _) = kb::choices(KbGroup::Caps, &Current::Nothing, &m.installed.xkb.options);
            assert!(!offered.iter().any(|c| c.label == "Nothing"));
            assert!(offered.iter().any(|c| c.label == "Another Escape"));
        });
    }

    #[test]
    fn the_dot_on_the_more_link_lights_for_another_layout_and_not_for_the_first() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            let _ = m.update(Message::Keyboard(Edit::FirstLayout("de".into())));
            assert!(m.pending().is_some() && !m.more_page_has_changes(), "the first layout is the first page's row");
            let _ = m.update(Message::DiscardDrafts);
            m.installed.xkb.options.clear();
            pick(m, "de", "neo");
            assert!(m.pending().is_some() && !m.more_page_has_changes(), "another layout, variant and all, is the first page's too");
            let _ = m.update(Message::DiscardDrafts);
            m.render_fixture(InputFixture::Laptop);
            let _ = m.update(Message::Keyboard(Edit::FirstVariant("dvorak".into())));
            assert!(m.more_page_has_changes(), "the first layout's variant is the More page's");
            let _ = m.update(Message::DiscardDrafts);
            let _ = m.update(Message::Keyboard(Edit::Option(KbGroup::Compose, kb::Pick::Code("compose:menu".into()))));
            assert!(m.more_page_has_changes(), "and so are the option rows");
        });
    }

    #[test]
    fn a_refused_apply_keeps_the_new_layout_waiting_and_puts_the_stored_ones_back() {
        with_temp_config(|m| {
            running(m);
            m.render_fixture(InputFixture::Laptop);
            let _ = m.update(Message::Set(kb::LAYOUT, Value::Text("us".into())));
            apply_and_hear(m, Ok(()));
            pick(m, "de", "neo");
            let _ = m.update(Message::ApplyDrafts);
            assert_eq!(on_disk().get(kb::LAYOUT), Some(&Value::Text("us,de".into())), "written while Hyprland decides");
            let _ = m.update(Message::Reloaded(Err("bad value".into())));
            assert_eq!(on_disk().get(kb::LAYOUT), Some(&Value::Text("us".into())), "the file is put back to what it held");
            assert_eq!(on_disk().get(kb::VARIANT), None);
            assert_eq!(text_of(m, kb::LAYOUT).as_deref(), Some("us,de"), "and the choice waits, for Apply to be pressed again");
            assert_eq!(text_of(m, kb::VARIANT).as_deref(), Some(",neo"));
            assert!(m.pending().is_some() && matches!(m.failure, Some(Failure::Refused(_))));
        });
    }

    #[test]
    fn undo_after_adding_a_layout_puts_back_exactly_what_was_stored() {
        with_temp_config(|m| {
            running(m);
            m.render_fixture(InputFixture::Laptop);
            let _ = m.update(Message::Set(kb::LAYOUT, Value::Text("us".into())));
            let _ = m.update(Message::Set(kb::OPTIONS, Value::Text("caps:escape,terminate:ctrl_alt_bksp".into())));
            apply_and_hear(m, Ok(()));
            let stored = on_disk();
            assert!(!stored.is_empty());
            pick(m, "de", "neo");
            let _ = m.update(Message::Keyboard(Edit::Option(KbGroup::Compose, kb::Pick::Code("compose:ralt".into()))));
            apply_and_hear(m, Ok(()));
            assert_ne!(on_disk(), stored);
            let _ = m.update(Message::Undo);
            let _ = m.update(Message::Reloaded(Ok(())));
            assert_eq!(on_disk(), stored, "the file as it was, the unmodelled option too");
        });
    }

    #[test]
    fn every_keyboard_row_is_found_by_search_on_its_page_and_only_while_it_is_drawn() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            let entries = |m: &InputModule| m.placed_search_entries();
            let by = |m: &InputModule, label: &str| entries(m).into_iter().find(|(_, e)| e.label == label);
            assert!(by(m, "Switch layouts with").is_none(), "one layout: no such row, so no such entry");
            assert_eq!(by(m, "Other layouts").map(|(page, _)| page), Some(Page::KeyboardAndMouse), "the first view's");
            for label in ["Other layouts", "Caps Lock key", "Compose key"] {
                let (page, entry) = by(m, label).unwrap_or_else(|| panic!("{label}"));
                if label != "Other layouts" {
                    assert_eq!(page, Page::MoreKeyboardAndMouse, "{label}");
                }
                assert!(matches!(entry.reveal.as_slice(), [Message::Highlight(_)]), "{label} outlines its row");
            }
            assert!(!entries(m).iter().any(|(_, e)| e.label == "Layout options"), "kb_options is three rows now, not one");
            m.render_fixture(InputFixture::TwoLayouts);
            let (page, switch) = by(m, "Switch layouts with").expect("two layouts");
            assert_eq!(page, Page::MoreKeyboardAndMouse);
            assert_eq!(switch.shown.as_deref(), Some("Super + Space"), "the choice's words");
            assert_eq!(switch.key, kb::OPTIONS, "found by its config name too");
            let (_, other) = by(m, "Other layouts").unwrap();
            assert_eq!(other.shown.as_deref(), Some("German"));
            let (_, caps) = by(m, "Caps Lock key").unwrap();
            assert_eq!(caps.shown, None, "not set here is not a value");
            // A layout variant row is an entry only where the row is drawn.
            let variant_entries = |m: &InputModule| entries(m).iter().filter(|(_, e)| e.key == kb::VARIANT).count();
            assert_eq!(variant_entries(m), 1);
            store(m, "nonesuch", "", "");
            assert_eq!(variant_entries(m), 0, "a layout with no variants has no row to find");
        });
    }

    #[test]
    fn no_keyboard_row_offers_reset_and_a_stored_value_is_put_back_by_choosing() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::HandWritten);
            store(m, "us,de", ",neo", "terminate:ctrl_alt_bksp,grp:win_space_toggle");
            for page in [first(m, 0), more(m)] {
                assert!(!says(page, "Reset"));
            }
            // …and the variant is put back by choosing Default.
            let _ = m.update(Message::Keyboard(Edit::FirstVariant("colemak".into())));
            let _ = m.update(Message::Keyboard(Edit::FirstVariant(String::new())));
            assert!(m.pending().is_none(), "back where it was: nothing waits");
        });
    }


    // --- K2 review: going back, typed text, order, limits ----------------------------

    /// A key the person's own `hyprland.lua` sets, running, with nothing stored.
    fn running_value(m: &mut InputModule, key: &'static str, value: &str) {
        m.live.insert(key, Live { key, value: Value::Text(value.into()), set: true });
    }

    #[test]
    fn adding_a_layout_and_removing_it_again_when_hyprland_runs_the_key_leaves_nothing_waiting() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            // A switch key of their own already: adding the layout stages nothing else.
            running_value(m, kb::OPTIONS, "grp:alt_shift_toggle");
            assert!(m.live.get(kb::LAYOUT).is_some_and(|l| l.set), "the key is the person's own, in hyprland.lua");
            assert!(m.staged.applied().get(kb::LAYOUT).is_none());
            pick(m, "de", "");
            assert!(m.pending().is_some());
            let _ = m.update(Message::Keyboard(Edit::RemoveLayout(1)));
            assert!(m.pending().is_none(), "back where it was: no change");
            assert!(m.settings().get(kb::LAYOUT).is_none(), "and Apply would not take the key over");
            assert!(m.settings().get(kb::VARIANT).is_none());
        });
    }

    #[test]
    fn the_first_layout_chosen_and_chosen_back_leaves_nothing_waiting() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            let _ = m.update(Message::Keyboard(Edit::FirstLayout("de".into())));
            assert!(m.pending().is_some());
            let _ = m.update(Message::Keyboard(Edit::FirstLayout("us".into())));
            assert!(m.pending().is_none() && m.settings().get(kb::LAYOUT).is_none());
            // A stored key goes back to exactly its stored value, not to "not set".
            m.render_fixture(InputFixture::TwoLayouts);
            let _ = m.update(Message::Keyboard(Edit::FirstLayout("fr".into())));
            let _ = m.update(Message::Keyboard(Edit::FirstLayout("us".into())));
            assert!(m.pending().is_none(), "{:?}", m.settings());
            assert_eq!(text_of(m, kb::LAYOUT).as_deref(), Some("us,de"));
        });
    }

    #[test]
    fn an_options_row_chosen_and_chosen_back_to_what_runs_leaves_nothing_waiting() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            running_value(m, kb::OPTIONS, "caps:escape");
            let _ = m.update(Message::Keyboard(Edit::Option(KbGroup::Caps, kb::Pick::Unset)));
            assert!(m.pending().is_some(), "turning off what the person's config sets is a change");
            let _ = m.update(Message::Keyboard(Edit::Option(KbGroup::Caps, kb::Pick::Code("caps:escape".into()))));
            assert!(m.pending().is_none() && m.settings().get(kb::OPTIONS).is_none());
        });
    }

    #[test]
    fn text_typed_in_the_options_row_is_kept_when_a_dropdown_is_chosen_after_it() {
        with_temp_config(|m| {
            running(m);
            m.render_fixture(InputFixture::Laptop);
            let _ = m.update(Message::DraftChanged(kb::OPTIONS, "terminate:ctrl_alt_bksp,caps:escape".into()));
            let _ = m.update(Message::Keyboard(Edit::Option(KbGroup::Compose, kb::Pick::Code("compose:ralt".into()))));
            apply_and_hear(m, Ok(()));
            assert_eq!(
                on_disk().get(kb::OPTIONS),
                Some(&Value::Text("terminate:ctrl_alt_bksp,caps:escape,compose:ralt".into())),
                "the typed parts and the chosen one"
            );
        });
    }

    #[test]
    fn remove_is_always_drawn_on_each_other_layouts_row_and_not_only_under_the_pointer() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::TwoLayouts);
            let _ = m.update(Message::Keyboard(Edit::OpenLayouts));
            assert!(card_says(m, false, "Remove"));
            let _ = m.update(Message::Keyboard(Edit::LayoutsCancel));
            m.render_fixture(InputFixture::Laptop);
            let _ = m.update(Message::Keyboard(Edit::OpenLayouts));
            assert!(!card_says(m, false, "Remove") && card_says(m, false, "No other layouts"), "no other layout, nothing to remove");
        });
    }

    /// The owner's rule (2026-12-14): adding to a list never pushes the rows
    /// below it down. Other layouts is one row on the first view however many
    /// there are; the list is in its dialog, where a layout added lands at
    /// the end, under the button.
    #[test]
    fn other_layouts_is_one_row_however_many_and_adding_one_moves_nothing_under_it() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            assert!(says(first(m, 0), "Other layouts") && says(first(m, 0), "Add a layout"));
            let speed = y_of(first(m, 0), "Pointer speed");
            pick(m, "de", "");
            assert_eq!(y_of(first(m, 0), "Pointer speed"), speed, "nothing under it moved");
            assert!(says(first(m, 0), "German, switch with Super + Space") && says(first(m, 0), "Change"));
            pick(m, "fr", "");
            assert_eq!(y_of(first(m, 0), "Pointer speed"), speed);
            assert!(says(first(m, 0), "German and French, switch with Super + Space"));
        });
    }

    /// Change opens Other layouts; what it adds or removes waits for Apply,
    /// Done keeps it waiting, and Cancel puts the layouts back as they were
    /// when it opened — the switch key that came with a first other layout
    /// with them. The picker opened from it comes back to it.
    #[test]
    fn the_other_layouts_dialog_stages_its_changes_and_cancel_puts_them_all_back() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::TwoLayouts);
            let stored = (text_of(m, kb::LAYOUT), text_of(m, kb::VARIANT), text_of(m, kb::OPTIONS));
            let _ = m.update(Message::Keyboard(Edit::OpenLayouts));
            assert!(m.dialog_open() && card_says(m, false, "German") && card_says(m, false, "Neo 2"));
            let _ = m.update(Message::Keyboard(Edit::RemoveLayout(1)));
            assert!(card_says(m, false, "No other layouts"));
            pick(m, "fr", "");
            assert!(m.layout_picker.is_none() && m.layouts_dialog.is_some(), "the picker came back to the dialog");
            assert!(card_says(m, false, "French"));
            let _ = m.update(Message::Keyboard(Edit::LayoutsCancel));
            assert!(!m.dialog_open());
            assert_eq!((text_of(m, kb::LAYOUT), text_of(m, kb::VARIANT), text_of(m, kb::OPTIONS)), stored, "as it was");
            assert!(m.pending().is_none());
            // Done: the change waits for Apply.
            let _ = m.update(Message::Keyboard(Edit::OpenLayouts));
            let _ = m.update(Message::Keyboard(Edit::RemoveLayout(1)));
            let _ = m.update(Message::Keyboard(Edit::LayoutsDone));
            assert!(!m.dialog_open() && m.pending().is_some());
            assert!(says(first(m, 0), "Add a layout"), "no other layout now");
            // Leaving the pages is a Cancel.
            let _ = m.update(Message::DiscardDrafts);
            let _ = m.update(Message::Keyboard(Edit::OpenLayouts));
            let _ = m.update(Message::Keyboard(Edit::RemoveLayout(1)));
            let _ = m.update(Message::Viewing(false));
            assert!(!m.dialog_open() && m.pending().is_none());
        });
    }

    #[test]
    fn choosing_as_first_a_layout_that_is_another_slot_swaps_them_and_never_lists_it_twice() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            store(m, "us,de", "", "");
            let _ = m.update(Message::Keyboard(Edit::FirstLayout("de".into())));
            assert_eq!(text_of(m, kb::LAYOUT).as_deref(), Some("de,us"));
            store(m, "us,de,fr", "colemak,,", "");
            let _ = m.update(Message::Keyboard(Edit::FirstLayout("fr".into())));
            assert_eq!(m.layouts().list.iter().filter(|(l, _)| l == "fr").count(), 1, "{:?}", m.layouts());
            assert_eq!(m.layouts().list.len(), 3);
        });
    }

    #[test]
    fn adding_the_first_other_layout_with_no_switch_key_stages_super_space_and_counts_it() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            pick(m, "de", "");
            assert_eq!(text_of(m, kb::OPTIONS).as_deref(), Some("grp:win_space_toggle"), "in the draft, before Apply");
            assert_eq!(m.pending().unwrap().summary, "2 pending changes", "counted");
            assert!(says(more(m), "Switch layouts with"));
            assert_eq!(m.switch_words().as_deref(), Some("Super + Space"));
            // A second other layout leaves the key alone, and so does taking it away…
            pick(m, "fr", "");
            let _ = m.update(Message::Keyboard(Edit::RemoveLayout(2)));
            assert_eq!(text_of(m, kb::OPTIONS).as_deref(), Some("grp:win_space_toggle"), "two layouts still need a key");
            // …but with one layout left the row that shows it is gone, so the key that
            // came with the layout goes too: nothing waits that the page does not show.
            let _ = m.update(Message::Keyboard(Edit::RemoveLayout(1)));
            assert!(m.pending().is_none(), "add and remove is no change at all");
            assert!(m.settings().get(kb::OPTIONS).is_none() && m.settings().get(kb::LAYOUT).is_none());
            // A switch key already chosen is not replaced, and without it in the rules nothing is staged.
            m.render_fixture(InputFixture::Laptop);
            let _ = m.update(Message::Keyboard(Edit::Option(KbGroup::Switch, kb::Pick::Code("grp:alt_shift_toggle".into()))));
            pick(m, "de", "");
            assert_eq!(text_of(m, kb::OPTIONS).as_deref(), Some("grp:alt_shift_toggle"));
            m.render_fixture(InputFixture::Laptop);
            m.installed.xkb.options.retain(|e| e.code != "grp:win_space_toggle");
            pick(m, "de", "");
            assert!(m.settings().get(kb::OPTIONS).is_none(), "a key this machine does not have is not invented");
        });
    }

    #[test]
    fn a_fifth_layout_is_refused_and_the_row_says_why() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            store(m, "us,de,fr", "", "");
            let _ = m.update(Message::Keyboard(Edit::OpenLayouts));
            assert!(!card_says(m, false, "Four layouts is the most"));
            let _ = m.update(Message::Keyboard(Edit::LayoutsCancel));
            store(m, "us,de,fr,pl", "", "");
            let _ = m.update(Message::Keyboard(Edit::OpenLayouts));
            assert!(card_says(m, false, "Four layouts is the most") && card_says(m, false, "Add a layout"), "drawn, and not pressable");
            let _ = m.update(Message::Keyboard(Edit::OpenPicker));
            assert!(m.layout_picker.is_none(), "no picker over the dialog");
            let _ = m.update(Message::Keyboard(Edit::LayoutsCancel));
            assert!(!m.dialog_open());
            // A picker left open across the fourth being added adds nothing more.
            store(m, "us,de,fr", "", "");
            let _ = m.update(Message::Keyboard(Edit::OpenPicker));
            let _ = m.update(Message::Keyboard(Edit::Choose("pl".into(), String::new())));
            store(m, "us,de,fr,it", "", "");
            let _ = m.update(Message::Keyboard(Edit::Confirm));
            assert_eq!(text_of(m, kb::LAYOUT).as_deref(), Some("us,de,fr,it"));
        });
    }

    /// One keystroke in the picker's search field draws the card again. This
    /// prints how long that takes with this machine's own ~730 layouts and
    /// variants; it asserts no number.
    #[test]
    fn one_keystroke_in_the_picker_with_the_real_list_is_timed() {
        with_temp_config(|m| {
            let xkb = hyprforge_input::xkb::catalogue();
            if xkb.layouts.is_empty() {
                eprintln!("HYPRFORGE-SKIP: no XKB rules on this machine");
                return;
            }
            m.render_fixture(InputFixture::Laptop);
            m.installed.xkb = xkb;
            let _ = m.update(Message::Keyboard(Edit::OpenPicker));
            let scale = FontScale::default();
            let entries = m.picker_list().len();
            let started = Instant::now();
            let _ = m.update(Message::Keyboard(Edit::Search(Typed("e".into()))));
            let card = m.dialog(scale, false).expect("open").card.view(1100.0, scale);
            let built = started.elapsed();
            drop(card);
            eprintln!("picker: {entries} entries, one keystroke built the card in {built:?}");
        });
    }


    #[test]
    fn removing_the_last_other_layout_keeps_every_other_choice_made_in_between() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            pick(m, "de", "");
            let _ = m.update(Message::Keyboard(Edit::Option(KbGroup::Compose, kb::Pick::Code("compose:ralt".into()))));
            let _ = m.update(Message::Keyboard(Edit::RemoveLayout(1)));
            assert_eq!(text_of(m, kb::OPTIONS).as_deref(), Some("compose:ralt"), "only the Compose change waits");
            assert!(m.settings().get(kb::LAYOUT).is_none());
            assert_eq!(m.pending().unwrap().summary, "1 pending change");
        });
    }

    #[test]
    fn a_switch_key_that_was_stored_or_running_survives_removing_the_last_other_layout() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::TwoLayouts);
            let _ = m.update(Message::Keyboard(Edit::RemoveLayout(1)));
            assert_eq!(text_of(m, kb::OPTIONS).as_deref(), Some("grp:win_space_toggle"), "stored: untouched");
            assert!(m.pending().is_some(), "only the layout lists wait");
            let _ = m.update(Message::DiscardDrafts);
            m.render_fixture(InputFixture::Laptop);
            running_value(m, kb::OPTIONS, "grp:alt_shift_toggle,caps:escape");
            pick(m, "de", "");
            let _ = m.update(Message::Keyboard(Edit::RemoveLayout(1)));
            assert!(m.pending().is_none() && m.settings().get(kb::OPTIONS).is_none(), "running: nothing waits");
        });
    }

}
