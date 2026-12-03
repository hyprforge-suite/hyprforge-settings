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
use super::reveal;
use super::setting_rows::DynChoice;
use crate::module::SearchEntry;
#[cfg(test)]
use crate::module::SettingsModule;
use crate::placement::{self, Section};
use crate::places::Page;
use crate::states::plural;
#[cfg(test)]
use crate::states::Reading;
use hyprforge_core::hlconfig::import::Live;
use hyprforge_core::hlconfig::{Catalog, Settings};
use hyprforge_core::lua_setup::{Placement, SetupError, SetupPlan};
use hyprforge_input::catalog::CATALOG;
#[cfg(test)]
use hyprforge_input::devices::Plugged;
use hyprforge_ui::theme::{spacing, FontScale};
use hyprforge_ui::widgets::{config_line, hint_text, secondary_button, section_heading, setting_list, LinkRow, SettingRow};
use iced::widget::column;
use iced::{Element, Length};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub type InputModule = CatalogScreen<Input>;

pub struct Input;

/// What both pages say, in place of every row, when `input.toml` will not
/// parse. Apply never writes over it.
const UNREADABLE: &str = "Couldn't read your keyboard and mouse settings";

/// The row over a config Hyprland cannot take these settings through.
const NOT_IN_USE: &str = "Hyprland isn't using these settings yet";

impl Catalogued for Input {
    const SUBJECT: &'static str = "input settings";
    const STORE: &'static str = "input.toml";
    const READS_DEVICES: bool = true;
    const PLAIN_SLIDERS: bool = true;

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
        let variants = installed.xkb.variants_for(layout.trim());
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
    pub(crate) fn more_page_has_changes(&self) -> bool {
        self.any_change_where(|key| placement::input_place(key, &self.plugged).page == Page::MoreKeyboardAndMouse)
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
        // A row is put back by choosing its value; "Reset" is Fine-tuning's.
        rows.show_reset = placement::input_place(key, &self.plugged).section == Some(Section::FineTuning);
        let row = rows.row(setting, index, scale);
        Some(reveal::outline(row, reveal::is_outlined(&self.highlight, key, now)))
    }

    /// The rows of `page`'s `section` that are drawn: every key the tables
    /// place there whose device is not known to be absent.
    fn placed_rows(&self, page: Page, section: Option<Section>, scale: FontScale, now: Instant) -> Vec<Element<'_, Message>> {
        placement::drawn_keys(page, section, &self.plugged)
            .into_iter()
            .enumerate()
            .filter_map(|(at, key)| self.placed_row(key, at, scale, now))
            .collect()
    }

    /// Keyboard and mouse: the two links under the title, a gap, then the
    /// everyday rows — the layout, the pointer's speed, and the touchpad's
    /// four (a computer with no touchpad has the wheel and the buttons in
    /// their place). `gestures` is how many are set, for the first link.
    ///
    /// No filter, no import button, no caption: whatever else there is lives
    /// on More keyboard and mouse settings.
    pub(crate) fn keyboard_and_mouse_page(&self, scale: FontScale, gestures: usize, now: Instant) -> Element<'_, Message> {
        if let Some(unreadable) = self.unreadable_row(scale) {
            return stacked_lists(vec![unreadable], scale);
        }
        let mut blocks: Vec<Element<'_, Message>> = Vec::new();
        blocks.extend(self.failure_row(scale));
        blocks.extend(self.setup_row(scale));
        let mut links: Vec<Element<'_, Message>> = Vec::new();
        // A touchpad that is known not to be there has no gestures to set.
        // Not known is not absent: the link stays.
        if !placement::known_to_have_no_touchpad(&self.plugged) {
            let mut link = LinkRow::new(Page::TouchpadGestures.title(), Message::Open(Page::TouchpadGestures), scale);
            if gestures > 0 {
                link = link.value(plural(gestures as u64, "gesture"));
            }
            links.push(link.into());
        }
        links.push(
            LinkRow::new(Page::MoreKeyboardAndMouse.title(), Message::Open(Page::MoreKeyboardAndMouse), scale)
                // Only a change that is *on* that page: one on this page is
                // already this page's bar. (The one bar counts both.)
                .waiting(self.more_page_has_changes())
                .into(),
        );
        blocks.push(setting_list(links).into());
        blocks.push(setting_list(self.placed_rows(Page::KeyboardAndMouse, None, scale, now)).into());
        stacked_lists(blocks, scale)
    }

    /// More keyboard and mouse settings: a section for each device that is
    /// not known to be absent, then Fine-tuning with every key placed
    /// nowhere else. Generated from the catalogue (`placement.rs`): this has
    /// no row of its own.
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

    /// What the search can bring into view on the two pages: every key the
    /// tables place, tagged with the page that draws it, and revealed by
    /// outlining its row. A key whose device is known to be absent is not
    /// drawn, so it is not offered — nothing arrives at a row that is not
    /// there. Nothing while the file will not read, for the same reason.
    pub(crate) fn placed_search_entries(&self) -> Vec<(Page, SearchEntry<Message>)> {
        if self.store_unreadable.is_some() {
            return Vec::new();
        }
        let mut all = Vec::new();
        for setting in CATALOG.settings {
            let place = placement::input_place(setting.key, &self.plugged);
            if !placement::has_device(place.needs, &self.plugged) {
                continue;
            }
            let entries = self.entries_for(std::iter::once(setting), |s| vec![Message::Highlight(s.key)]);
            all.extend(entries.into_iter().map(|entry| (place.page, entry)));
        }
        all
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
        self.installed = Installed {
            xkb: hyprforge_input::xkb::parse(
                "! layout\n  us  English (US)\n  de  German\n\
                 ! variant\n  colemak  us: English (Colemak)\n  neo  de: German (Neo 2)\n\
                 ! model\n  pc105  Generic 105-key PC\n",
            ),
            monitors: vec!["Built-in screen".into()],
        };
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
            InputFixture::Laptop | InputFixture::Desk | InputFixture::CouldNotTell | InputFixture::EveryDevice => {}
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
        m.keyboard_and_mouse_page(FontScale::default(), gestures, Instant::now())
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
                for section in ["Touchpad", "Touchscreen", "Drawing tablet and pen", "Fine-tuning"] {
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

    #[test]
    fn pointer_speed_is_a_slider_with_no_number_on_it() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            assert!(says(first(m, 0), "Pointer speed"));
            assert!(!says(first(m, 0), "0.00"), "no number beside it");
            // The same row with numbers on is a slider showing one: the
            // readout is what was taken away, not the slider.
            let mut numbers = m.rows();
            numbers.plain_sliders = false;
            let setting = catalog::get("input:sensitivity").unwrap();
            assert!(says(numbers.row(setting, 0, FontScale::default()), "0.00"));
            // The drawing shows the keyboard's repeat sliders with none either.
            let rate = catalog::get("input:repeat_rate").unwrap();
            assert!(!says(m.rows().row(rate, 0, FontScale::default()), "25"));
            // A whole number elsewhere keeps its number: it is its meaning.
            let button = catalog::get("input:scroll_button").unwrap();
            assert!(says(m.rows().row(button, 0, FontScale::default()), "0"));
        });
    }

    #[test]
    fn acceleration_reads_default_adaptive_flat() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            for word in ["Default", "Adaptive", "Flat"] {
                assert!(says(more(m), word), "{word}");
            }
            for raw in ["adaptive", "flat"] {
                assert!(!says(more(m), raw), "{raw} is config");
            }
        });
    }

    #[test]
    fn fine_tuning_is_the_last_section_and_holds_every_key_placed_nowhere_else() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::EveryDevice);
            let heading = |page: Element<'_, Message>, text| y_of(page, text);
            let order = ["Keyboard", "Mouse", "Touchpad", "Touchscreen", "Drawing tablet and pen", "Fine-tuning"];
            let ys: Vec<f32> = order.iter().map(|t| heading(more(m), t)).collect();
            assert!(ys.windows(2).all(|w| w[0] < w[1]), "in this order, Fine-tuning last: {ys:?}");

            let mut placed: Vec<&str> = placement::input_keys(Page::KeyboardAndMouse, None, &m.plugged);
            for section in Section::ALL.iter().filter(|s| **s != Section::FineTuning) {
                placed.extend(placement::input_keys(Page::MoreKeyboardAndMouse, Some(*section), &m.plugged));
            }
            let fine = placement::input_keys(Page::MoreKeyboardAndMouse, Some(Section::FineTuning), &m.plugged);
            let rest: Vec<&str> = CATALOG.settings.iter().map(|s| s.key).filter(|k| !placed.contains(k)).collect();
            assert_eq!(fine, rest, "every key placed nowhere else, in catalogue order");
            assert!(fine.contains(&"input:kb_rules") && fine.contains(&"input:resolve_binds_by_sym"));
        });
    }

    #[test]
    fn a_device_section_appears_only_while_that_device_is_plugged_in() {
        with_temp_config(|m| {
            plugged(m, false, false, false);
            for section in ["Touchpad", "Touchscreen", "Drawing tablet and pen"] {
                assert!(!says(more(m), section), "{section} with nothing plugged in");
            }
            assert!(says(more(m), "Keyboard") && says(more(m), "Mouse") && says(more(m), "Fine-tuning"));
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
                let rows = |page, sections: &[Option<Section>]| {
                    sections.iter().map(|s| m.placed_rows(page, *s, FontScale::default(), Instant::now()).len()).sum::<usize>()
                };
                let on_first = rows(Page::KeyboardAndMouse, &[None]);
                let sections: Vec<Option<Section>> = Section::ALL.iter().map(|s| Some(*s)).collect();
                let on_more = rows(Page::MoreKeyboardAndMouse, &sections);
                assert_eq!(on_first + on_more, CATALOG.settings.len(), "the rows the two pages build are the catalogue, once");
            }
            plugged(m, false, false, false);
            let rows = |page, section| m.placed_rows(page, section, FontScale::default(), Instant::now()).len();
            let drawn_here: usize = rows(Page::KeyboardAndMouse, None)
                + Section::ALL.iter().map(|s| rows(Page::MoreKeyboardAndMouse, Some(*s))).sum::<usize>();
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
                "Only affects devices Hyprland recognises as touchpads.",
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

    #[test]
    fn the_sub_page_links_lead_the_page_under_its_title() {
        with_temp_config(|m| {
            plugged(m, true, false, false);
            let link = y_of(first(m, 2), "Touchpad gestures");
            let more_link = y_of(first(m, 2), "More keyboard and mouse settings");
            let layout = y_of(first(m, 2), "Keyboard layout");
            assert!(link < more_link && more_link < layout, "links {link} {more_link}, then rows from {layout}");
            // …and a gap clear of the rows under them.
            let speed = y_of(first(m, 2), "Pointer speed");
            assert!(layout - more_link > speed - layout, "the gap between the lists is wider than between rows");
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
            assert!(!says(more(m), "Fine-tuning"));
            let _ = m.update(Message::ImportCancel);
            assert!(says(more(m), "Fine-tuning"));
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
    fn no_row_above_fine_tuning_offers_reset_and_fine_tuning_keeps_it() {
        with_temp_config(|m| {
            m.render_fixture(InputFixture::Laptop);
            let _ = m.update(Message::Set("input:touchpad:tap_to_click", Value::Bool(false)));
            let _ = m.update(Message::Set("input:repeat_rate", Value::Int(40)));
            assert!(!says(first(m, 0), "Reset"), "a row is put back by choosing its value");
            assert!(!says(more(m), "Reset"));
            let _ = m.update(Message::Set("input:kb_rules", Value::Text("evdev".into())));
            assert!(says(more(m), "Reset"), "Fine-tuning's rows keep it");
        });
    }

    /// The drawing's Repeat delay is a slider. Its range is 1 to 2000, too wide
    /// to slide a millisecond at a time, so it slides in the step chosen for it.
    #[test]
    fn repeat_delay_is_a_slider_with_no_number_and_the_default_is_one_of_its_places() {
        with_temp_config(|m| {
            let delay = catalog::get("input:repeat_delay").unwrap();
            // A field would show 600; a slider with no number shows nothing.
            assert!(!says(m.rows().row(delay, 0, FontScale::default()), "600"));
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
}
