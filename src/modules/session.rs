//! What starts with the session, what environment it runs in, what the
//! touchpad does, and what applications are allowed to do.
//!
//! Four lists over four `hl.*` call types that share a generated file,
//! each a page of its own in the sidebar (the shell picks the list with
//! `Message::TabSelected`; this module draws no tab row). Two of them
//! behave unlike anything else in the app, and the page is shaped around
//! those differences:
//!
//! - **Gestures** can't be resolved by ordering. Hyprland *refuses* a
//!   gesture that duplicates one already declared, and a refused call
//!   aborts the whole file — so a clash is caught before writing and
//!   reported, not written and rolled back.
//!
//!   Touchpad gestures is the one list here that **waits for Apply**
//!   (`settings-staged.md` step 10, for this tab only): its switch, a
//!   dialog's Add or Save and Remove edit a draft ([`Staged`]), one Apply
//!   writes it, and one Undo follows. Startup, Environment variables and
//!   Privacy keep what they have always done — each keeps its own list in
//!   `stored` and writes it whole — until their own passes. The two do not
//!   share a write: Apply on Touchpad gestures reads `session.toml` as it is
//!   *now* and replaces only its `gestures`, so a value another tab saved
//!   since this page opened is never written back from a stale copy (the
//!   37-binds failure, arriving through a shared file).
//! - **Environment** holds the most dangerous settings in the app. A
//!   wrong `AQ_DRM_DEVICES` is a session that won't start, edited from a
//!   settings app that is no longer running. Those names are flagged.

use super::catalog_screen::{NOT_ACCEPTED, NOT_PUT_BACK, SAVED, SAVED_FOR_LATER};
use super::gesture_form::{self as form, Edit, Form, GestureRow, Refusal};
use super::kb_layouts::Typed;
use super::reveal::{self, Highlighted};
use super::setting_rows::DynChoice;
use crate::dialog::OpenDialog;
use crate::module::{Applied, SettingsModule};
use crate::modules::setting_rows::labelled;
use crate::modules::setup_notice::setup_notice;
use crate::placement::known_to_have_no_touchpad;
use crate::staged::{Staged, UNDO_WINDOW};
use crate::states::Reading;
use hyprforge_core::lua_setup;
use hyprforge_input::devices::Plugged;
use hyprforge_session::setup::{HyprConfig, SetupPlan};
use hyprforge_session::storage::Session;
use hyprforge_session::{autostart, environment, gestures, permissions};
use hyprforge_ui::density::{self, ControlWidth};
use hyprforge_ui::theme::{self, spacing, FontScale};
use hyprforge_ui::widgets::{
    config_line, dropdown, hint_text, meta_text, scaled_text, secondary_button, section, segmented_choice, setting_list,
    text_field, toggle, FormDialog, LinkRow, SettingRow,
};
use iced::widget::{column, container, row, Space};
use iced::{Element, Length, Task};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tab {
    Autostart,
    Environment,
    Gestures,
    Permissions,
}

impl Tab {
    /// Every list, for tests that walk them all. Nothing else lists them:
    /// each is a sidebar page now, and the shell names the one it wants
    /// (`Message::TabSelected`), the way Appearance's and Desktop's tabs
    /// became pages.
    #[cfg(test)]
    const ALL: [Tab; 4] = [Tab::Autostart, Tab::Environment, Tab::Gestures, Tab::Permissions];
}

/// A text field somewhere in the four lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Field {
    Command,
    Note,
    Name,
    Value,
    Binary,
}

impl Field {
    fn tab(self) -> Tab {
        match self {
            Field::Command | Field::Note => Tab::Autostart,
            Field::Name | Field::Value => Tab::Environment,
            Field::Binary => Tab::Permissions,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    TabSelected(Tab),
    Added(Tab),
    Removed(Tab, usize),
    Changed(usize, Field, String),
    Toggled(Tab, usize, bool),
    /// A dropdown: complete the moment it changes, so it saves.
    Chose(Tab, usize, &'static str, String),
    Commit,
    /// The user's own config, evaluated — for the gestures already
    /// declared there, which ours must not shadow.
    Evaluated(hyprforge_lua_import::ImportResult),
    Reloaded(Result<(), String>),
    /// One of the Touchpad gestures page's controls or its dialog's. Edits
    /// the draft or the card; writes nothing.
    Gesture(Edit),
    /// The bar's Apply on Touchpad gestures.
    ApplyGestures,
    /// The bar's Discard on Touchpad gestures.
    DiscardGestures,
    /// The bar's Undo after an Apply on Touchpad gestures.
    Undo,
    /// The window for the Apply numbered so has passed.
    UndoExpired(u64),
    /// Hyprland's answer to the reload an Apply on Touchpad gestures asked for.
    GesturesReloaded(Result<(), String>),
    /// Outline a row for a moment: a search result opened on it, or a dialog
    /// closed that came from it.
    Highlight(GestureRow),
    HighlightEnded(Instant),
    /// Touchpad gestures is on screen (`true`) or has been left: a dialog
    /// belongs to the page it opened on.
    Viewing(bool),
}

/// Why an Apply on Touchpad gestures did not take, for the one row the page
/// draws at its top.
#[derive(Debug, Clone, PartialEq)]
enum GestureFailure {
    /// The file could not be written, or would not be written over.
    Unsaved(String),
    /// Written, and Hyprland would not take it: the file has been put back.
    Refused(String),
    /// Written, Hyprland would not take it, **and the previous gestures could
    /// not be written back**: the file holds what was refused.
    Unrestored(String),
}

/// What an Apply on Touchpad gestures that could not be taken says.
const NOT_SAVED: &str = "Couldn't save your gesture settings";
/// The one row the page is while `session.toml` will not parse.
const UNREADABLE: &str = "Couldn't read your gesture settings";
/// The one row the page is on a machine with no touchpad.
const NO_TOUCHPAD: &str = "This computer has no touchpad";
/// The warning above the lists while part of the person's own Hyprland config
/// could not be read, so a gesture there may be missing from the clash check.
const CONFIG_UNREAD: &str = "Some gestures set up outside Settings couldn't be read, so one of these may clash";
/// On a gesture, a switch or a dialog's Movement that Hyprland would refuse.
const CLASH: &str = "Already used by a gesture set up outside Settings";
/// Under the switch while the person's own config already sets that swipe to
/// switch workspaces: it works, and it is theirs.
const SET_IN_CONFIG: &str = "Set up outside Settings";
/// Beside the dialog's verb while it cannot be pressed for a clash or a
/// repeat: what to do about it, where the person is about to press.
const PICK_ANOTHER: &str = "Choose a movement no other gesture uses";
/// The heading over the gestures the person made.
const YOUR_GESTURES: &str = "Your gestures";
/// Under that heading while there are none.
const NONE_YET: &str = "None yet";
/// The value of a removed gesture's row until Apply.
const REMOVED: &str = "Removed";
/// Under a value that is not a number, where the action takes one.
const NEEDS_NUMBER: &str = "Needs a number";
/// On a gesture the list already has.
const REPEAT: &str = "You already have a gesture for this";
/// The switch's row, and its words in the search.
pub(crate) const SWITCH_LABEL: &str = "Swipe with three fingers to switch workspaces";

pub struct SessionModule {
    tab: Tab,
    stored: Session,
    drafts: BTreeMap<(usize, Field), String>,
    /// Gestures declared in the user's own config. Ours must not
    /// duplicate one, because Hyprland refuses rather than overrides.
    existing_gestures: Vec<gestures::Gesture>,
    config: HyprConfig,
    setup_plan: SetupPlan,
    error: Option<String>,
    status: Option<String>,
    store_unreadable: Option<String>,
    /// Touchpad gestures: what the page shows (`draft`) against what was last
    /// written (`applied`). `stored.gestures` is what the file holds: `applied`,
    /// or what is being applied from the moment it is written until Hyprland answers
    /// (a refusal puts both back), so a save from another list never writes a gesture
    /// that was not on its way to being applied, nor the old ones over new.
    gestures: Staged<Vec<gestures::Gesture>>,
    /// The applied gestures the page's Remove took away, so they are shown
    /// removed rather than read as edited into whatever was added next
    /// (`gesture_form::waiting`). Only a record: what is drawn is checked
    /// against the lists each time, so an Apply or a Discard leaves nothing
    /// stale to show.
    removed_gestures: Vec<gestures::Gesture>,
    /// The gesture dialog, while it is open: a working copy, in the draft only
    /// when its verb is pressed.
    form: Option<Form>,
    /// What the last Apply that did not take said.
    failure: Option<GestureFailure>,
    /// The gestures an Apply has written and is waiting to hear Hyprland take.
    /// While it is, a second Apply or Undo does nothing: a second reload would
    /// race the first.
    writing: Option<Vec<gestures::Gesture>>,
    /// The store changed while a write was waiting to be heard back. Taking it
    /// then would be undone by the answer, so it waits for the answer.
    reload_held: bool,
    /// What the bar says after a successful Apply.
    saved_words: &'static str,
    /// Which parts of the person's own config could not be read, if any: where
    /// a clash may be hiding. Only for the config-names line.
    config_unread: Option<Vec<String>>,
    highlight: Option<Highlighted<GestureRow>>,
    /// The row the dialog that has just closed came from.
    closed_on: Option<GestureRow>,
}

impl SessionModule {
    /// What the offscreen render shows of one Session list: a single
    /// finished entry, typed into the entry just added and stored (not
    /// saved — nothing reaches disk). The lists read from this machine's
    /// config are cleared first, so the entry is the only one.
    #[cfg(test)]
    pub(crate) fn render_fixture(&mut self, tab: Tab, fields: &[(Field, &str)]) {
        // Touchpad gestures has fixtures of its own (`render_fixture_gestures`).
        if tab == Tab::Gestures {
            return;
        }
        self.stored = Session::default();
        self.drafts.clear();
        self.tab = tab;
        let _ = self.update(Message::Added(tab));
        let index = match tab {
            Tab::Autostart => self.stored.autostart.programs.len(),
            Tab::Environment => self.stored.environment.variables.len(),
            Tab::Gestures => 0,
            Tab::Permissions => self.stored.permissions.rules.len(),
        } - 1;
        for (field, value) in fields {
            self.apply_draft(index, *field, value);
        }
    }

    /// How many touchpad gestures are set up, for Keyboard and mouse's link
    /// to them: what is **stored**, as every phrase outside a page is.
    pub(crate) fn gesture_count(&self) -> usize {
        self.gestures.applied().len()
    }

    /// Whether the stored settings would not parse.
    pub(crate) fn settings_unreadable(&self) -> bool {
        self.store_unreadable.is_some()
    }

    /// Whether `tab`'s list is unreadable. The four lists are one file, so a
    /// file that will not parse is every list's problem.
    pub(crate) fn unreadable_in(&self, _tab: Tab) -> bool {
        self.settings_unreadable()
    }

    /// Whether this list has changes not yet applied. Touchpad gestures has a
    /// draft; the other three share one map of typed fields, each knowing its
    /// list.
    ///
    /// Not while the file will not read: the page is one row saying so, and
    /// nothing can be applied. What was waiting is kept for when it reads again.
    pub(crate) fn has_pending(&self, tab: Tab) -> bool {
        match tab {
            Tab::Gestures => self.store_unreadable.is_none() && self.gestures.is_dirty(),
            _ => self.drafts.keys().any(|(_, field)| field.tab() == tab),
        }
    }

    /// Whether the gesture dialog is open. The shell reads this on every key.
    pub(crate) fn dialog_open(&self) -> bool {
        self.form.is_some()
    }

    /// Whether `row` is outlined now: a search result opened on it, or the
    /// dialog that came from it has just closed. For the shell's tests.
    #[cfg(test)]
    pub(crate) fn is_outlined(&self, row: GestureRow) -> bool {
        reveal::is_outlined(&self.highlight, row, Instant::now())
    }

    /// The gestures the page shows now. For the shell's tests.
    #[cfg(test)]
    pub(crate) fn draft_gestures(&self) -> &[gestures::Gesture] {
        self.gestures.draft()
    }

    /// Which list this module draws now. For the shell's tests: nothing
    /// else asks, because the shell is what tells it.
    #[cfg(test)]
    pub(crate) fn current_tab(&self) -> Tab {
        self.tab
    }

    pub fn new() -> (Self, Task<Message>) {
        let (stored, store_unreadable) = match hyprforge_session::storage::load(&session_toml()) {
            Ok(stored) => (stored, None),
            Err(e) => (Session::default(), Some(e.to_string())),
        };
        let setup = lua_setup::bootstrap(
            &hyprforge_core::paths::hypr_config_dir(),
            &hyprforge_core::paths::hyprland_lua_path(),
            lua_setup::ModuleSetup {
                require_line: hyprforge_session::setup::REQUIRE_LINE,
                placement: hyprforge_session::setup::PLACEMENT,
                generated: (
                    session_lua(),
                    hyprforge_session::apply::generate(&Session::default(), &[]),
                ),
            },
        );
        (
            SessionModule {
                tab: Tab::Autostart,
                gestures: Staged::new(stored.gestures.gestures.clone()),
                removed_gestures: Vec::new(),
                stored,
                drafts: BTreeMap::new(),
                existing_gestures: Vec::new(),
                config: setup.config,
                setup_plan: setup.plan,
                error: setup.error,
                status: None,
                store_unreadable,
                form: None,
                failure: None,
                writing: None,
                reload_held: false,
                saved_words: SAVED,
                config_unread: None,
                highlight: None,
                closed_on: None,
            },
            // Read the user's own gestures so a clash can be reported
            // before it's written rather than after Hyprland refuses it.
            Task::perform(super::evaluate_user_config(), Message::Evaluated),
        )
    }

    fn draft(&self, index: usize, field: Field, current: impl std::fmt::Display) -> String {
        self.drafts
            .get(&(index, field))
            .cloned()
            .unwrap_or_else(|| current.to_string())
    }

    /// Re-reads `session.toml` after the Set up page changed it — its
    /// `GTK_USE_PORTAL` item adds an environment variable, and a save
    /// from here writes the whole file from what was loaded. Unreadable
    /// refuses every save, as in `new`.
    ///
    /// Drafts are keyed on a row's position, and Set up's Undo removes a
    /// row from the middle of a list, so each draft is moved to wherever
    /// its row is now and dropped if the row is gone. Keeping them as they
    /// were put a half-typed value onto whichever row slid into the slot.
    ///
    /// **Held while a write on Touchpad gestures waits for Hyprland's answer**,
    /// and read after it: the answer would otherwise put `applied` back to what
    /// was written, without whatever the other writer added. The gestures draft
    /// is carried over the file as read ([`Staged::rebase`]). A dialog that was
    /// open keeps what was typed: an Add stays as it is, an Edit stays when its
    /// gesture is still in the list unchanged (found again wherever it moved to),
    /// and closes when it is not — what it edits is gone or was changed under it.
    /// A file that will not read closes it.
    pub fn reload_store(&mut self) {
        if self.writing.is_some() {
            self.reload_held = true;
            return;
        }
        let before = std::mem::take(&mut self.stored);
        match hyprforge_session::storage::load(&session_toml()) {
            Ok(stored) => {
                self.stored = stored;
                self.store_unreadable = None;
                let file = self.stored.gestures.gestures.clone();
                self.gestures.rebase(file, |old, draft, new| form::replay(old, draft, new));
                self.form = self.form.take().and_then(|mut card| {
                    if card.editing.is_none() {
                        return Some(card);
                    }
                    let at = self.gestures.draft().iter().position(|g| Some(g) == card.original.as_ref())?;
                    card.editing = Some(at);
                    Some(card)
                });
            }
            Err(e) => {
                self.stored = Session::default();
                self.store_unreadable = Some(e.to_string());
                self.gestures.withdraw_offer();
                self.form = None;
            }
        }
        let drafts = std::mem::take(&mut self.drafts);
        for ((index, field), value) in drafts {
            let moved = match field.tab() {
                Tab::Autostart => follow(
                    &before.autostart.programs,
                    &self.stored.autostart.programs,
                    index,
                ),
                Tab::Environment => follow(
                    &before.environment.variables,
                    &self.stored.environment.variables,
                    index,
                ),
                // No typed field belongs to Touchpad gestures: its draft is
                // rebased above.
                Tab::Gestures => None,
                Tab::Permissions => follow(
                    &before.permissions.rules,
                    &self.stored.permissions.rules,
                    index,
                ),
            };
            if let Some(index) = moved {
                self.drafts.insert((index, field), value);
            }
        }
    }

    fn persist(&mut self) -> Result<(), String> {
        if let Some(reason) = &self.store_unreadable {
            let message = format!(
                "Not saving — your session.toml couldn't be read, and overwriting \
                 it would lose whatever is in it. ({reason})"
            );
            self.error = Some(message.clone());
            return Err(message);
        }
        hyprforge_session::storage::save(&session_toml(), &self.stored).map_err(|e| {
            self.error = Some(e.to_string());
            e.to_string()
        })
    }

    fn save(&mut self) -> Task<Message> {
        if self.persist().is_err() {
            return Task::none();
        }
        self.status = None;
        if !matches!(self.config, HyprConfig::Lua(_)) {
            self.error = None;
            self.status = Some(
                "Saved. Takes effect once Hyprland setup is finished — see above.".into(),
            );
            return Task::none();
        }
        if self.setup_plan != SetupPlan::AlreadyPresent {
            match hyprforge_session::setup::install(&hyprforge_core::paths::hyprland_lua_path()) {
                Ok(plan) => self.setup_plan = plan,
                Err(e) => {
                    self.error = Some(e.to_string());
                    return Task::none();
                }
            }
        }
        Task::perform(
            regenerate_and_reload(self.stored.clone(), self.existing_gestures.clone()),
            Message::Reloaded,
        )
    }

    fn commit(&mut self) -> Task<Message> {
        let pending: Vec<((usize, Field), String)> =
            self.drafts.iter().map(|(k, v)| (*k, v.clone())).collect();
        let mut bad = Vec::new();
        for ((index, field), raw) in pending {
            if self.apply_draft(index, field, &raw) {
                self.drafts.remove(&(index, field));
            } else {
                bad.push(raw.trim().to_string());
            }
        }
        self.error = (!bad.is_empty())
            .then(|| format!("Couldn't read: {}. Everything else was saved.", bad.join(", ")));
        self.save()
    }

    /// `true` if the value was understood and stored.
    fn apply_draft(&mut self, index: usize, field: Field, raw: &str) -> bool {
        let text = raw.trim().to_string();
        match field {
            // Commands and values are shell and environment content, kept
            // exactly as typed.
            Field::Command => {
                if let Some(p) = self.stored.autostart.programs.get_mut(index) {
                    p.command = text;
                }
                true
            }
            Field::Note => {
                if let Some(p) = self.stored.autostart.programs.get_mut(index) {
                    p.note = text;
                }
                true
            }
            Field::Name => {
                if let Some(v) = self.stored.environment.variables.get_mut(index) {
                    v.name = text;
                }
                true
            }
            Field::Value => {
                if let Some(v) = self.stored.environment.variables.get_mut(index) {
                    // Not trimmed: trailing space can matter in a path list.
                    v.value = raw.to_string();
                }
                true
            }
            Field::Binary => {
                if let Some(r) = self.stored.permissions.rules.get_mut(index) {
                    r.binary = text;
                }
                true
            }
        }
    }

    /// Drops a removed row's drafts and shifts later ones down.
    fn reindex_drafts(&mut self, tab: Tab, removed: usize) {
        let moved: Vec<((usize, Field), String)> = self
            .drafts
            .iter()
            .filter(|((index, field), _)| field.tab() == tab && *index > removed)
            .map(|((index, field), value)| ((*index - 1, *field), value.clone()))
            .collect();
        self.drafts
            .retain(|(index, field), _| field.tab() != tab || *index < removed);
        self.drafts.extend(moved);
    }

    fn problems(&self, tab: Tab) -> Vec<(usize, String)> {
        match tab {
            Tab::Autostart => self.stored.autostart.invalid(),
            Tab::Environment => self.stored.environment.invalid(),
            Tab::Gestures => {
                gestures::Settings { gestures: self.gestures.draft().clone() }.invalid(&self.existing_gestures)
            }
            Tab::Permissions => self.stored.permissions.invalid(),
        }
    }
}

impl SettingsModule for SessionModule {
    type Message = Message;

    /// Touchpad gestures: the gestures that differ from what is stored, with
    /// Discard. The other three lists: no preview and no Discard, for the same
    /// reason as Desktop's — the drafts are fields of list entries, and these
    /// pages have never offered to take them back.
    fn pending(&self) -> Option<crate::module::Pending<Message>> {
        if self.tab == Tab::Gestures {
            if !self.has_pending(Tab::Gestures) {
                return None;
            }
            return Some(crate::module::Pending {
                summary: hyprforge_ui::widgets::pending_label(form::changes(self.gestures.applied(), self.gestures.draft(), &self.removed_gestures)),
                preview: None,
                apply: Message::ApplyGestures,
                discard: Some(Message::DiscardGestures),
            });
        }
        (!self.drafts.is_empty()).then(|| crate::module::Pending {
            summary: hyprforge_ui::widgets::pending_label(self.drafts.len()),
            preview: None,
            apply: Message::Commit,
            discard: None,
        })
    }

    /// "Saved", and Undo while it is on offer: Touchpad gestures only. The
    /// bar shows this only when nothing is waiting.
    fn applied(&self) -> Option<Applied<Message>> {
        if self.tab != Tab::Gestures || self.store_unreadable.is_some() {
            return None;
        }
        let offer = self.gestures.offer()?;
        Some(Applied {
            summary: self.saved_words.to_string(),
            undo: offer.refused.is_none().then_some(Message::Undo),
            why_not: offer.refused.map(str::to_string),
        })
    }

    fn search_entries(&self) -> Vec<crate::module::SearchEntry<Message>> {
        // Touchpad gestures' own entries need to know whether there is a
        // touchpad, which this module is not told: the shell asks
        // [`SessionModule::gesture_search_entries`] with it.
        Vec::new()
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::TabSelected(tab) => {
                self.tab = tab;
                Task::none()
            }
            Message::Evaluated(result) => {
                let hyprforge_dir = hyprforge_core::paths::hypr_hyprforge_dir();
                self.existing_gestures = result
                    .calls
                    .iter()
                    // Hyprforge's own generated file is required from
                    // hyprland.lua too. Counting our own gestures as
                    // "already taken" would make every one of them clash
                    // with itself.
                    .filter(|c| !c.source_path.starts_with(&hyprforge_dir))
                    .filter_map(|c| gesture_from_call(&c.kind, &c.args))
                    .filter_map(|g| g.ok())
                    .collect();

                // A gesture call that couldn't be read is not one that
                // isn't there. Reported alongside the file-level failures
                // below, because from the user's side they are the same
                // problem: something in their config is in effect and this
                // screen isn't counting it.
                let unreadable: Vec<String> = result
                    .calls
                    .iter()
                    .filter(|c| !c.source_path.starts_with(&hyprforge_dir))
                    .filter_map(|c| match gesture_from_call(&c.kind, &c.args) {
                        Some(Err(why)) => {
                            Some(format!("{} ({why})", c.source_path.display()))
                        }
                        _ => None,
                    })
                    .collect();
                // The gestures page says so once, in words; what could not be
                // read is only for the config-names line.
                let mut unread = unreadable.clone();
                unread.extend(result.failures.iter().map(|(p, why)| format!("{} ({why})", p.display())));
                self.config_unread = (!unread.is_empty()).then_some(unread);
                // Said on this page only, as its own warning row: a clash check
                // that could not see part of the config is this page's problem,
                // and Startup, Environment variables and Privacy have no use for it.
                Task::none()
            }
            Message::Added(tab) => {
                match tab {
                    Tab::Autostart => self.stored.autostart.programs.push(Default::default()),
                    Tab::Environment => self.stored.environment.variables.push(Default::default()),
                    // Touchpad gestures adds through its dialog.
                    Tab::Gestures => return Task::none(),
                    Tab::Permissions => self.stored.permissions.rules.push(permissions::Rule {
                        r#type: "screencopy".into(),
                        enabled: true,
                        ..Default::default()
                    }),
                }
                Task::none()
            }
            Message::Removed(tab, i) => {
                match tab {
                    Tab::Autostart if i < self.stored.autostart.programs.len() => {
                        self.stored.autostart.programs.remove(i);
                    }
                    Tab::Environment if i < self.stored.environment.variables.len() => {
                        self.stored.environment.variables.remove(i);
                    }
                    Tab::Permissions if i < self.stored.permissions.rules.len() => {
                        self.stored.permissions.rules.remove(i);
                    }
                    _ => return Task::none(),
                }
                self.reindex_drafts(tab, i);
                self.save()
            }
            Message::Changed(i, field, value) => {
                self.drafts.insert((i, field), value);
                Task::none()
            }
            Message::Toggled(tab, i, on) => {
                match tab {
                    Tab::Autostart => {
                        if let Some(p) = self.stored.autostart.programs.get_mut(i) {
                            p.enabled = on;
                        }
                    }
                    Tab::Environment => {
                        if let Some(v) = self.stored.environment.variables.get_mut(i) {
                            v.enabled = on;
                        }
                    }
                    Tab::Gestures => return Task::none(),
                    Tab::Permissions => {
                        if let Some(r) = self.stored.permissions.rules.get_mut(i) {
                            r.enabled = on;
                        }
                    }
                }
                self.save()
            }
            Message::Chose(tab, i, what, value) => {
                match (tab, what) {
                    (Tab::Autostart, "when") => {
                        if let Some(p) = self.stored.autostart.programs.get_mut(i) {
                            p.when = if value.contains("ends") {
                                autostart::When::Shutdown
                            } else {
                                autostart::When::Start
                            };
                        }
                    }
                    (Tab::Permissions, "type") => {
                        if let Some(r) = self.stored.permissions.rules.get_mut(i) {
                            r.r#type = value;
                        }
                    }
                    (Tab::Permissions, "mode") => {
                        if let (Some(r), Some(mode)) = (
                            self.stored.permissions.rules.get_mut(i),
                            permissions::Mode::parse(&value),
                        ) {
                            r.mode = mode;
                        }
                    }
                    _ => {}
                }
                self.save()
            }
            Message::Commit => self.commit(),
            Message::Reloaded(Ok(())) => {
                self.error = None;
                self.status = Some("Saved.".into());
                Task::none()
            }
            Message::Reloaded(Err(e)) => {
                self.status = None;
                self.error = Some(e);
                Task::none()
            }
            Message::Gesture(edit) => {
                self.gesture_edit(edit);
                Task::none()
            }
            Message::ApplyGestures => {
                if !self.has_pending(Tab::Gestures) {
                    return Task::none();
                }
                let list = self.gestures.to_apply();
                self.write_gestures(list)
            }
            Message::DiscardGestures => {
                self.gestures.discard();
                self.failure = None;
                Task::none()
            }
            Message::Undo => {
                // No busy check of its own: an Undo is offered only while nothing
                // has been edited since the Apply, and `Staged::take_undo`
                // refuses a second press while the first is being written.
                match self.gestures.take_undo() {
                    Some(previous) => self.write_gestures(previous),
                    None => Task::none(),
                }
            }
            Message::UndoExpired(generation) => {
                self.gestures.expire(generation);
                Task::none()
            }
            Message::GesturesReloaded(answer) => self.gestures_answered(answer),
            Message::Highlight(row) => {
                let row = if row == GestureRow::Closed {
                    match self.closed_on.take() {
                        Some(row) => row,
                        None => return Task::none(),
                    }
                } else {
                    row
                };
                reveal::start(&mut self.highlight, row, Message::HighlightEnded)
            }
            Message::HighlightEnded(at) => {
                reveal::end(&mut self.highlight, at);
                Task::none()
            }
            Message::Viewing(on) => {
                // A dialog belongs to the page it opened on, and what was typed
                // in it is not kept across a visit elsewhere.
                if !on {
                    self.form = None;
                }
                Task::none()
            }
        }
    }

    fn view(&self, scale: FontScale) -> Element<'_, Message> {
        let mut content = column![].spacing(spacing::LG).width(Length::Fill);

        if let Some(notice) = setup_notice(&self.config, "session settings", scale) {
            content = content.push(notice);
        }
        if let Some(reason) = &self.store_unreadable {
            content = content.push(section(
                "Your settings file couldn't be read",
                scale,
                column![
                    scaled_text(
                        "Nothing will be saved until this is fixed — writing over it \
                         would lose whatever it contains.",
                        13.0,
                        scale,
                    ),
                    meta_text(reason.clone(), 12.0, scale),
                ]
                .spacing(spacing::SM),
            ));
        }
        if let Some(e) = &self.error {
            content = content.push(section(
                "Something went wrong",
                scale,
                scaled_text(e.clone(), 13.0, scale),
            ));
        }
        if let Some(s) = &self.status {
            content = content.push(meta_text(s.clone(), 12.0, scale));
        }

        // No tab row: the four lists share one generated file but are four
        // pages in the sidebar, and the shell says which one it wants.
        content = content.push(match self.tab {
            Tab::Autostart => self.autostart_view(scale),
            Tab::Environment => self.environment_view(scale),
            // Drawn by the shell as a composed page (`gestures_page`); this is
            // only what a view of the module alone shows.
            Tab::Gestures => self.gestures_page(scale, &Reading::Pending, Instant::now()),
            Tab::Permissions => self.permissions_view(scale),
        });

        // No scrollable of its own: the shell owns the page's one scroll
        // area, and a second one inside it scrolled the page twice.
        container(content).padding(spacing::LG).width(Length::Fill).into()
    }
}

impl SessionModule {
    fn autostart_view(&self, scale: FontScale) -> Element<'_, Message> {
        let problems = self.problems(Tab::Autostart);
        let mut body = column![meta_text(
            "Run once when you log in. Hyprforge stores these and never runs them \
             itself — Hyprland does, on the session start event.",
            12.0,
            scale,
        )]
        .spacing(spacing::SM);

        for (i, program) in self.stored.autostart.programs.iter().enumerate() {
            let whens: Vec<String> =
                autostart::When::ALL.iter().map(|w| w.label().to_string()).collect();
            let fields = column![
                entry_head(Tab::Autostart, i, title_or(&program.command, "New program"), program.enabled, &problems, scale),
                labelled(
                    "Command",
                    text_field("waybar", &self.draft(i, Field::Command, &program.command), ControlWidth::L, scale)
                        .on_input(move |v| Message::Changed(i, Field::Command, v))
                        .on_submit(Message::Commit)
                        .into(),
                    scale,
                ),
                labelled(
                    "Note",
                    text_field("why this is here", &self.draft(i, Field::Note, &program.note), ControlWidth::L, scale)
                        .on_input(move |v| Message::Changed(i, Field::Note, v))
                        .on_submit(Message::Commit)
                        .into(),
                    scale,
                ),
                labelled(
                    "When",
                    dropdown(whens, Some(program.when.label().to_string()), move |v: String| {
                        Message::Chose(Tab::Autostart, i, "when", v)
                    }, ControlWidth::M, scale),
                    scale,
                ),
            ]
            .spacing(spacing::SM);
            body = body.push(fields);
        }
        body = body.push(secondary_button("Add a program").on_press(Message::Added(Tab::Autostart)));
        hyprforge_ui::widgets::section_card(body)
    }

    fn environment_view(&self, scale: FontScale) -> Element<'_, Message> {
        let problems = self.problems(Tab::Environment);
        let mut body = column![meta_text(
            "Set for everything Hyprland launches. Some of these decide whether the \
             session starts at all — those are marked.",
            12.0,
            scale,
        )]
        .spacing(spacing::SM);

        for (i, variable) in self.stored.environment.variables.iter().enumerate() {
            let mut fields = column![
                entry_head(Tab::Environment, i, title_or(&variable.name, "New variable"), variable.enabled, &problems, scale),
                labelled(
                    "Name",
                    text_field("GTK_THEME", &self.draft(i, Field::Name, &variable.name), ControlWidth::M, scale)
                        .on_input(move |v| Message::Changed(i, Field::Name, v))
                        .on_submit(Message::Commit)
                        .into(),
                    scale,
                ),
                labelled(
                    "Value",
                    text_field("", &self.draft(i, Field::Value, &variable.value), ControlWidth::L, scale)
                        .on_input(move |v| Message::Changed(i, Field::Value, v))
                        .on_submit(Message::Commit)
                        .into(),
                    scale,
                ),
            ]
            .spacing(spacing::SM);
            // The warning that makes a change to a GPU variable
            // deliberate rather than incidental.
            if let Some(why) = environment::danger(&variable.name) {
                fields = fields.push(scaled_text(why, 12.0, scale));
            }
            body = body.push(fields);
        }
        body = body.push(secondary_button("Add a variable").on_press(Message::Added(Tab::Environment)));
        hyprforge_ui::widgets::section_card(body)
    }

    fn permissions_view(&self, scale: FontScale) -> Element<'_, Message> {
        let problems = self.problems(Tab::Permissions);
        let mut body = column![meta_text(
            "What applications may do without asking. The binary is a pattern matched \
             against the program's full path, so it keeps working across package \
             updates. Order matters: the first matching rule wins.",
            12.0,
            scale,
        )]
        .spacing(spacing::SM);

        for (i, rule) in self.stored.permissions.rules.iter().enumerate() {
            let types: Vec<String> = permissions::TYPES.iter().map(|(t, _, _)| t.to_string()).collect();
            let modes: Vec<String> = permissions::Mode::ALL.iter().map(|m| m.to_string()).collect();
            let mut fields = column![
                entry_head(Tab::Permissions, i, title_or(&rule.binary, "New rule"), rule.enabled, &problems, scale),
                labelled(
                    "Program",
                    text_field("/usr/bin/grim", &self.draft(i, Field::Binary, &rule.binary), ControlWidth::L, scale)
                        .on_input(move |v| Message::Changed(i, Field::Binary, v))
                        .on_submit(Message::Commit)
                        .into(),
                    scale,
                ),
                labelled(
                    "May",
                    dropdown(types, Some(rule.r#type.clone()), move |v: String| {
                        Message::Chose(Tab::Permissions, i, "type", v)
                    }, ControlWidth::M, scale),
                    scale,
                ),
                labelled(
                    "Answer",
                    dropdown(modes, Some(rule.mode.to_string()), move |v: String| {
                        Message::Chose(Tab::Permissions, i, "mode", v)
                    }, ControlWidth::M, scale),
                    scale,
                ),
            ]
            .spacing(spacing::SM);
            if let Some((_, _, why)) = permissions::TYPES.iter().find(|(t, _, _)| *t == rule.r#type) {
                fields = fields.push(meta_text(*why, 12.0, scale));
            }
            body = body.push(fields);
        }
        body = body.push(secondary_button("Add a rule").on_press(Message::Added(Tab::Permissions)));
        hyprforge_ui::widgets::section_card(body)
    }
}

// --- Touchpad gestures -------------------------------------------------------

impl SessionModule {
    /// One edit of the page or its dialog. Nothing here writes: the draft
    /// changes, and the bar's Apply is what reaches the file.
    fn gesture_edit(&mut self, edit: Edit) {
        // After an Apply or a Discard nothing is waiting, and what was removed
        // before is history: kept, it would show a later edit as a removal.
        if !self.gestures.is_dirty() {
            self.removed_gestures.clear();
        }
        match edit {
            Edit::Switch(on) => {
                // Nothing is staged over a file that will not read.
                if self.store_unreadable.is_some() {
                    return;
                }
                // The everyday swipe the person's own config already declares is
                // not added a second time: Hyprland would refuse it, and take the
                // chunk of the generated file it is in along with it.
                if on && !form::switch_on(self.gestures.draft()) && self.config_has_the_switch() {
                    return;
                }
                let applied = self.gestures.applied().clone();
                self.gestures.edit(|list| form::set_switch(list, on, &applied));
                self.settle();
            }
            Edit::Open(at) => {
                if self.store_unreadable.is_some() {
                    return;
                }
                self.form = match at {
                    Some(at) => Form::editing(self.gestures.draft(), at),
                    None => Some(Form::adding(self.gestures.draft(), &self.existing_gestures)),
                };
            }
            Edit::Fingers(_) | Edit::Movement(_) | Edit::Does(_) | Edit::Argument(_) | Edit::Holding(_) => {
                if let Some(card) = &mut self.form {
                    card.change(&edit);
                }
            }
            // Cancel, Escape and the dim layer: the draft is exactly what it was.
            Edit::Cancel => self.closed_on = self.form.take().map(|card| row_of(&card)),
            Edit::Confirm => {
                let Some(card) = &self.form else { return };
                // The verb is not pressable while it is refused, and a message that
                // arrives anyway does nothing either.
                if form::refusal(card, self.gestures.draft(), &self.existing_gestures).is_some() {
                    return;
                }
                let Some(card) = self.form.take() else { return };
                let mut landed = None;
                let applied = self.gestures.applied().clone();
                self.gestures.edit(|list| match card.editing {
                    Some(at) if at < list.len() => {
                        list[at] = card.gesture.clone();
                        landed = Some(at);
                    }
                    _ => {
                        // One that was stored and was taken away goes back where it
                        // was, so taking it away and adding it again is no change.
                        let was = applied.iter().position(|a| *a == card.gesture).filter(|_| !list.contains(&card.gesture));
                        let at = was.map_or(list.len(), |was| was.min(list.len()));
                        list.insert(at, card.gesture.clone());
                        landed = Some(at);
                    }
                });
                self.settle();
                self.closed_on = landed.map(GestureRow::Gesture);
            }
            Edit::PutBack(gone) => {
                if self.store_unreadable.is_some() {
                    return;
                }
                self.removed_gestures.retain(|g| *g != gone);
                let applied = self.gestures.applied().clone();
                let mut landed = None;
                self.gestures.edit(|list| {
                    if list.contains(&gone) {
                        return;
                    }
                    // Where it was among what is applied, as Add puts it back.
                    let at = applied.iter().position(|a| *a == gone).map_or(list.len(), |was| was.min(list.len()));
                    list.insert(at, gone.clone());
                    landed = Some(at);
                });
                self.settle();
                self.closed_on = landed.map(GestureRow::Gesture);
            }
            Edit::Remove => {
                let Some(card) = self.form.take() else { return };
                if let Some(at) = card.editing {
                    let applied = self.gestures.applied().clone();
                    let mut gone = None;
                    self.gestures.edit(|list| {
                        if at < list.len() {
                            gone = Some(list.remove(at));
                        }
                    });
                    // What was applied is what was removed: the dialog's own
                    // value if it was never edited, or else the applied one it
                    // was edited from — what is applied and no longer anywhere
                    // in the draft.
                    let original = card.original.clone().filter(|o| applied.contains(o));
                    let from_edit = || applied.iter().find(|a| !self.gestures.draft().contains(a) && !self.removed_gestures.contains(a)).cloned();
                    if let Some(was) = gone.filter(|g| applied.contains(g)).or(original).or_else(from_edit) {
                        self.removed_gestures.push(was);
                    }
                }
                self.settle();
                // The row it came from is gone: the one beside it is where to look.
                self.closed_on = Some(GestureRow::Add);
            }
        }
    }

    /// The draft is the stored list in another order and nothing else: that is no
    /// change, and the bar must not be drawn over "0 pending changes". Put back
    /// exactly what is stored.
    fn settle(&mut self) {
        if form::changes(self.gestures.applied(), self.gestures.draft(), &self.removed_gestures) == 0 && self.gestures.is_dirty() {
            let applied = self.gestures.applied().clone();
            self.gestures.edit(|list| *list = applied);
        }
    }

    /// Whether the person's own config already declares the switch's gesture.
    fn config_has_the_switch(&self) -> bool {
        form::clashes_with_config(&gestures::Gesture::default(), &self.existing_gestures)
    }

    /// Writes `list` as the file's gestures and asks Hyprland to take it: the
    /// whole of Apply and of Undo, which differ only in which list they pass.
    /// The one write path.
    ///
    /// **Only the gestures are this page's.** The file is read as it is now and
    /// every other list in it is written back exactly as read, so a value another
    /// tab saved since this page opened is not overwritten from a stale copy.
    /// A file that will not read now is not written over, whatever the page
    /// believed a moment ago.
    ///
    /// Nothing counts as applied until Hyprland has answered
    /// ([`Message::GesturesReloaded`]); a refusal puts the file back.
    fn write_gestures(&mut self, list: Vec<gestures::Gesture>) -> Task<Message> {
        if self.writing.is_some() {
            return Task::none();
        }
        if self.store_unreadable.is_some() {
            self.gestures.applied_err();
            return Task::none();
        }
        let mut file = match hyprforge_session::storage::load(&session_toml()) {
            Ok(file) => file,
            Err(e) => {
                self.gestures.applied_err();
                self.store_unreadable = Some(e.to_string());
                self.gestures.withdraw_offer();
                return Task::none();
            }
        };
        file.gestures.gestures = list.clone();
        if let Err(e) = hyprforge_session::storage::save(&session_toml(), &file) {
            self.gestures.applied_err();
            self.failure = Some(GestureFailure::Unsaved(e.to_string()));
            return Task::none();
        }
        // The file now has `list`, and every other list's save writes the whole of
        // `stored`: if it still held the old gestures, a toggle on Startup while
        // Hyprland is deciding would write them back over these, in the file and in
        // `session.lua`, and "Saved" would then be said of a state the file does not
        // have. A refusal puts `stored` back with the file (`take_back`).
        self.stored.gestures.gestures = list.clone();
        // Without a Lua config there is nothing to source the generated file
        // from, so reloading would be a no-op dressed up as success. The file is
        // saved, and takes effect once setup is resolved.
        if !matches!(self.config, HyprConfig::Lua(_)) {
            self.failure = None;
            self.saved_words = SAVED_FOR_LATER;
            let generation = self.gestures.applied_ok(list, None);
            return undo_expires(generation);
        }
        if self.setup_plan != SetupPlan::AlreadyPresent {
            match hyprforge_session::setup::install(&hyprforge_core::paths::hyprland_lua_path()) {
                Ok(plan) => self.setup_plan = plan,
                Err(e) => {
                    self.take_back(list, GestureFailure::Refused(e.to_string()));
                    return Task::none();
                }
            }
        }
        self.writing = Some(list);
        Task::perform(regenerate_and_reload(file, self.existing_gestures.clone()), Message::GesturesReloaded)
    }

    /// Hyprland's answer to the reload an Apply asked for.
    fn gestures_answered(&mut self, answer: Result<(), String>) -> Task<Message> {
        match answer {
            Ok(()) => {
                self.failure = None;
                self.saved_words = SAVED;
                let Some(written) = self.writing.take() else {
                    self.run_held_reload();
                    return Task::none();
                };
                self.stored.gestures.gestures = written.clone();
                let generation = self.gestures.applied_ok(written, None);
                // After the answer, so an outside write that arrived meanwhile is
                // taken on top of what was just stored.
                self.run_held_reload();
                undo_expires(generation)
            }
            Err(why) => {
                match self.writing.take() {
                    Some(written) => self.take_back(written, GestureFailure::Refused(why)),
                    None => self.failure = Some(GestureFailure::Refused(why)),
                }
                self.run_held_reload();
                Task::none()
            }
        }
    }

    /// What follows Hyprland refusing `written`: the gestures from before the
    /// Apply are put back in the file, so a refused list is not re-read as the
    /// stored state at the next start, and `said` is the row.
    ///
    /// The file is **read first**: unreadable now, it is not written over (the
    /// unreadable row says so); readable, only this Apply's own change is
    /// undone in it, so another list's value saved meanwhile stays. When even
    /// the write back fails, the file is read again and believed.
    fn take_back(&mut self, written: Vec<gestures::Gesture>, said: GestureFailure) {
        let path = session_toml();
        let before = self.gestures.applied().clone();
        let on_disk = match hyprforge_session::storage::load(&path) {
            Ok(on_disk) => on_disk,
            Err(e) => {
                self.gestures.applied_err();
                self.store_unreadable = Some(e.to_string());
                self.gestures.withdraw_offer();
                self.failure = Some(said);
                return;
            }
        };
        let mut restore = on_disk;
        form::replay(&written, &before, &mut restore.gestures.gestures);
        match hyprforge_session::storage::save(&path, &restore) {
            Ok(()) => {
                self.gestures.applied_err();
                if restore.gestures.gestures != before {
                    let file = restore.gestures.gestures.clone();
                    self.gestures.rebase(file, |old, draft, new| form::replay(old, draft, new));
                }
                self.stored.gestures.gestures = restore.gestures.gestures;
                self.failure = Some(said);
            }
            Err(e) => {
                // Said by variant, never with a value: nothing typed is logged.
                tracing::warn!(error = %e, "could not put the previous gestures back after a refused apply");
                self.failure = Some(GestureFailure::Unrestored(e.to_string()));
                match hyprforge_session::storage::load(&path) {
                    Ok(file) => {
                        // What is there is what is stored; what the person had
                        // before the Apply is what waits.
                        let mut back = file.gestures.gestures.clone();
                        form::replay(&written, &before, &mut back);
                        self.store_unreadable = None;
                        self.stored.gestures.gestures = file.gestures.gestures.clone();
                        self.gestures.rebase(file.gestures.gestures, |_, _, new| *new = back);
                    }
                    Err(e) => {
                        self.gestures.applied_err();
                        self.store_unreadable = Some(e.to_string());
                        self.gestures.withdraw_offer();
                    }
                }
            }
        }
    }

    /// Runs the reload that was held while a write waited, now that it has
    /// been heard.
    fn run_held_reload(&mut self) {
        if std::mem::take(&mut self.reload_held) {
            self.reload_store();
        }
    }

    // --- the page ---

    /// The page: one row when there is nothing to draw (the file will not
    /// read, or there is no touchpad); otherwise the switch, then the other
    /// gestures with Add a gesture last. No card and no sentence.
    ///
    /// `plugged` is what Keyboard and mouse knows of the machine: `Silent`
    /// — could not tell — hides nothing.
    pub(crate) fn gestures_page(&self, scale: FontScale, plugged: &Reading<Plugged>, now: Instant) -> Element<'_, Message> {
        let names = crate::prefs::show_config_names();
        if let Some(why) = &self.store_unreadable {
            let mut line = SettingRow::new(UNREADABLE, scale);
            if names {
                line = line.hint(config_line(why.lines().next().unwrap_or_default().to_string(), scale));
            }
            return stacked(vec![setting_list(vec![line.into()]).into()], scale);
        }
        if known_to_have_no_touchpad(plugged) {
            return stacked(vec![setting_list(vec![SettingRow::new(NO_TOUCHPAD, scale).into()]).into()], scale);
        }
        let mut blocks: Vec<Element<'_, Message>> = Vec::new();
        if let Some(failure) = &self.failure {
            let (said, reason) = match failure {
                GestureFailure::Unsaved(reason) => (NOT_SAVED, reason),
                GestureFailure::Refused(reason) => (NOT_ACCEPTED, reason),
                GestureFailure::Unrestored(reason) => (NOT_PUT_BACK, reason),
            };
            let mut line = SettingRow::new(said, scale);
            if names {
                line = line.hint(config_line(reason.lines().next().unwrap_or_default().to_string(), scale));
            }
            blocks.push(setting_list(vec![line.into()]).into());
        }
        // A gesture in a part of the config that could not be read is one this
        // page cannot see, so a clash may be hiding: said first, in the warning
        // colour, and the files only on the config-names line.
        if let Some(unread) = &self.config_unread {
            let mut lines = column![scaled_text(CONFIG_UNREAD, density::ROW_TEXT_BASE, scale).color(theme::warning())].spacing(2.0);
            if names {
                lines = lines.push(config_line(unread.join("; "), scale));
            }
            blocks.push(
                container(lines)
                    .padding(iced::Padding { left: density::row_gutter(scale) + scale.apply(4.0), ..iced::Padding::ZERO })
                    .into(),
            );
        }
        blocks.push(setting_list(vec![self.switch_row(scale, now)]).into());
        let waiting = form::waiting(self.gestures.applied(), self.gestures.draft(), &self.removed_gestures);
        let mut rows: Vec<Element<'_, Message>> = self
            .gestures
            .draft()
            .iter()
            .enumerate()
            .filter(|(_, g)| !form::is_switch(g))
            .map(|(at, g)| self.gesture_row(at, g, waiting.rows.get(at).copied().unwrap_or(false), scale, now))
            .collect();
        // A removed gesture stays in view until Apply, so the change is seen
        // and Discard is seen to bring it back. Put back is a verb: it acts.
        for gone in waiting.removed {
            let name = form::name(&gone);
            let line = SettingRow::new(name, scale)
                .waiting(true)
                .hint(hint_text(REMOVED, scale))
                .control(secondary_button("Put back").on_press(Message::Gesture(Edit::PutBack(gone))));
            rows.push(line.into());
        }
        if rows.is_empty() {
            rows.push(SettingRow::new(NONE_YET, scale).into());
        }
        let add = SettingRow::new("Add a gesture", scale)
            .control(secondary_button("Add").on_press(Message::Gesture(Edit::Open(None))));
        rows.push(reveal::outline(add.into(), reveal::is_outlined(&self.highlight, GestureRow::Add, now)));
        blocks.push(column![hyprforge_ui::widgets::section_heading(YOUR_GESTURES, scale), setting_list(rows)].spacing(spacing::SM).into());
        stacked(blocks, scale)
    }

    /// "Swipe with three fingers to switch workspaces": on while that gesture
    /// is in the draft. Not pressable to turn on while the person's own config
    /// already has it, and says why where Movement says it in the dialog.
    fn switch_row(&self, scale: FontScale, now: Instant) -> Element<'_, Message> {
        let in_draft = form::switch_on(self.gestures.draft());
        let config_same = form::config_sets_the_switch(&self.existing_gestures);
        let config_any = self.config_has_the_switch();
        // Four ways to stand, because the person's own config can declare this very
        // swipe: nothing there (a plain switch); both there and here (on, and the
        // warning: ours is written and Hyprland would refuse it); there with
        // another action (off and locked, with the warning); there with the action
        // the switch means (on, locked, and said to be theirs — the swipe works).
        let (on, locked, hint): (bool, bool, Option<Element<'_, Message>>) = if in_draft {
            (true, false, config_any.then(|| hint_text(CLASH, scale).color(theme::warning()).into()))
        } else if config_same {
            (true, true, Some(hint_text(SET_IN_CONFIG, scale).into()))
        } else if config_any {
            (false, true, Some(hint_text(CLASH, scale).color(theme::warning()).into()))
        } else {
            (false, false, None)
        };
        let waiting = form::switch_on(self.gestures.applied()) != in_draft;
        let mut line = SettingRow::new(SWITCH_LABEL, scale)
            .waiting(waiting)
            .control(toggle(on, scale).on_toggle_maybe((!locked).then_some(|on| Message::Gesture(Edit::Switch(on)))));
        if let Some(hint) = hint {
            line = line.hint(hint);
        }
        reveal::outline(line.into(), reveal::is_outlined(&self.highlight, GestureRow::Switch, now))
    }

    /// One gesture that is not the switch: what it is, and what it does at the
    /// right — "Off", dim, when the file has it switched off. Pressing the row
    /// anywhere opens its dialog, which is where it is edited and removed.
    fn gesture_row<'a>(
        &'a self,
        at: usize,
        gesture: &'a gestures::Gesture,
        waiting: bool,
        scale: FontScale,
        now: Instant,
    ) -> Element<'a, Message> {
        let value = if gesture.enabled { form::does_label(&gesture.action) } else { "Off".to_string() };
        let mut hints: Vec<Element<'a, Message>> = Vec::new();
        if form::clashes_with_config(gesture, &self.existing_gestures) {
            hints.push(hint_text(CLASH, scale).color(theme::warning()).into());
        } else if let Some((_, problem)) = self.problems(Tab::Gestures).into_iter().find(|(i, _)| *i == at) {
            // The library says "already taken — Hyprland refuses a second one" of a
            // repeat; the page has its own words for that. Anything else it will not
            // write (a hand-written file) is said in its words, in the warning colour.
            let words = if problem.contains("already taken") { REPEAT.to_string() } else { problem };
            hints.push(hint_text(words, scale).color(theme::warning()).into());
        }
        if crate::prefs::show_config_names() {
            hints.push(config_line(gestures::render_one(gesture).trim().to_string(), scale).into());
        }
        // A row that opens something wears the library's chevron, the value
        // beside it where it always was.
        let mut row = LinkRow::new(form::name(gesture), Message::Gesture(Edit::Open(Some(at))), scale).value(value).waiting(waiting);
        if !hints.is_empty() {
            row = row.hint(column(hints).spacing(2.0));
        }
        let row: Element<'a, Message> = row.into();
        reveal::outline(row, reveal::is_outlined(&self.highlight, GestureRow::Gesture(at), now))
    }

    /// What the search can bring into view on the page: the switch, which is
    /// the one row with a name of its own. A row that is not drawn is not
    /// offered — nothing arrives at a row that is not there. It reports what is
    /// **applied**, as every entry does.
    pub(crate) fn gesture_search_entries(&self, plugged: &Reading<Plugged>) -> Vec<crate::module::SearchEntry<Message>> {
        if self.store_unreadable.is_some() || known_to_have_no_touchpad(plugged) {
            return Vec::new();
        }
        // On while it is stored — or while the person's own config sets the swipe to
        // do this, which is the switch drawn on and locked.
        let on = form::switch_on(self.gestures.applied()) || form::config_sets_the_switch(&self.existing_gestures);
        vec![crate::module::SearchEntry {
            label: SWITCH_LABEL,
            key: "",
            value: Some(on.to_string()),
            shown: Some(if on { "On" } else { "Off" }.to_string()),
            reveal: vec![Message::Highlight(GestureRow::Switch)],
        }]
    }

    // --- the dialog ---

    /// The gesture dialog: Fingers, Movement, Does, the one value the action
    /// takes, and While holding when the gesture has one (or config names are
    /// shown); Cancel, and Add or Save — **not pressable while the gesture
    /// clashes**, the clash said as Movement's hint in the warning colour. A
    /// gesture that is already there gets Remove at the foot's left. Nothing is
    /// in the draft until the verb.
    pub(crate) fn dialog(&self, scale: FontScale, names: bool) -> Option<OpenDialog<'_, Message>> {
        let card = self.form.as_ref()?;
        let gesture = &card.gesture;
        let refused = form::refusal(card, self.gestures.draft(), &self.existing_gestures);
        // Three, four or five; a hand-written file's own count is shown too.
        let mut counts = vec![3_u32, 4, 5];
        if !counts.contains(&gesture.fingers) {
            counts.push(gesture.fingers);
            counts.sort_unstable();
        }
        let fingers = segmented_choice(
            &counts,
            Some(&gesture.fingers),
            |n| n.to_string(),
            |n| Message::Gesture(Edit::Fingers(n)),
            scale,
        );

        let movements = choices(
            gestures::DIRECTIONS.iter().map(|(d, label)| ((*d).to_string(), (*label).to_string())),
            &gesture.direction,
        );
        let movement_hint: Option<Element<'_, Message>> = refused.and_then(|why| {
            let words = match why {
                Refusal::Config => CLASH,
                Refusal::Repeat => REPEAT,
                // Said on the value's own row.
                Refusal::Number => return None,
            };
            Some(hint_text(words, scale).color(theme::warning()).into())
        });
        let movement = dropdown(
            movements.0,
            Some(movements.1),
            |c: DynChoice| Message::Gesture(Edit::Movement(c.value)),
            ControlWidth::M,
            scale,
        );

        let actions = choices(
            gestures::ACTIONS.iter().map(|(a, label, _)| ((*a).to_string(), (*label).to_string())),
            &gesture.action,
        );
        let does = dropdown(actions.0, Some(actions.1), |c: DynChoice| Message::Gesture(Edit::Does(c.value)), ControlWidth::M, scale);

        let mut dialog = FormDialog::new(card.title.clone(), Message::Gesture(Edit::Cancel))
            .row(dialog_row("Fingers", with_name(None, format!("fingers = {}", gesture.fingers), names, scale), fingers, scale))
            .row(dialog_row(
                "Movement",
                with_name(movement_hint, format!("direction = {}", gesture.direction.trim()), names, scale),
                movement,
                scale,
            ))
            .row(dialog_row("What it does", with_name(None, format!("action = {}", gesture.action.trim()), names, scale), does, scale));
        // The action's value only when it is needed, or has been set, or config names
        // are shown — an optional one that is empty is not asked for.
        if let (true, Some(label), Some(key)) =
            (card.shows_value(names), form::argument_label(&gesture.action), gestures::action_argument(&gesture.action))
        {
            // How far to zoom is a choice of a few, never a number to type; a
            // workspace's name is typed.
            let value: Element<'_, Message> = if key == "zoom_level" {
                let zooms = choices(
                    form::ZOOMS.iter().map(|z| ((*z).to_string(), form::zoom_label(z))),
                    &gesture.argument,
                );
                let held = DynChoice { label: form::zoom_label(&zooms.1.value), ..zooms.1 };
                let list: Vec<DynChoice> = zooms.0.into_iter().map(|c| DynChoice { label: form::zoom_label(&c.value), ..c }).collect();
                dropdown(list, Some(held), |c: DynChoice| Message::Gesture(Edit::Argument(Typed(c.value))), ControlWidth::S, scale)
            } else {
                text_field("", &gesture.argument, ControlWidth::S, scale)
                    .on_input(|text| Message::Gesture(Edit::Argument(Typed(text))))
                    .into()
            };
            let hint = form::bad_number(gesture).then(|| hint_text(NEEDS_NUMBER, scale).color(theme::warning()).into());
            dialog = dialog.row(dialog_row(label, with_name(hint, key.to_string(), names, scale), value, scale));
        }
        if !gesture.mods.trim().is_empty() || names {
            // A modifier written by hand that is not one of the four is shown as itself.
            let held = choices(
                form::HOLDING.iter().map(|(m, label)| ((*m).to_string(), (*label).to_string())),
                &gesture.mods.trim().to_uppercase(),
            );
            let holding = dropdown(held.0, Some(held.1), |c: DynChoice| Message::Gesture(Edit::Holding(c.value)), ControlWidth::M, scale);
            dialog = dialog.row(dialog_row("While holding", with_name(None, format!("mods = {}", gesture.mods.trim()), names, scale), holding, scale));
        }
        if card.editing.is_some() {
            dialog = dialog.remove("Remove", Message::Gesture(Edit::Remove));
        }
        // The verb is greyed out for a clash or a repeat: the reason is on
        // Movement, and what to do about it is here, by the verb.
        if matches!(refused, Some(Refusal::Config | Refusal::Repeat)) {
            dialog = dialog.danger(PICK_ANOTHER);
        }
        let dialog = dialog.verb(card.verb(), refused.is_none().then_some(Message::Gesture(Edit::Confirm)));
        Some(OpenDialog::new(dialog))
    }

    /// The states the offscreen render draws the page in.
    #[cfg(test)]
    pub(crate) fn render_fixture_gestures(&mut self, fixture: GestureFixture) {
        *self = SessionModule::new().0;
        self.tab = Tab::Gestures;
        let g = |fingers: u32, direction: &str, action: &str| gestures::Gesture {
            fingers,
            direction: direction.into(),
            action: action.into(),
            ..gestures::Gesture::default()
        };
        let stored = match fixture {
            GestureFixture::Empty | GestureFixture::NoTouchpad | GestureFixture::Unreadable | GestureFixture::SwitchInConfig => Vec::new(),
            // The approved picture's page behind the dialog: the switch and one gesture.
            GestureFixture::Two | GestureFixture::AddingClash => vec![gestures::Gesture::default(), g(4, "up", "fullscreen")],
            _ => vec![
                gestures::Gesture::default(),
                g(4, "up", "fullscreen"),
                gestures::Gesture { argument: "2".into(), ..g(4, "pinchin", "cursor_zoom") },
            ],
        };
        self.stored.gestures.gestures = stored.clone();
        self.gestures = Staged::new(stored);
        // The person's own config uses four fingers pinching in, as the picture has it.
        if matches!(fixture, GestureFixture::Clash | GestureFixture::AddingClash | GestureFixture::EditingClash) {
            self.existing_gestures = vec![g(4, "pinchin", "cursor_zoom")];
        }
        match fixture {
            GestureFixture::Draft => {
                // As the page's Remove and Add would leave it.
                self.removed_gestures.push(g(4, "up", "fullscreen"));
                self.gestures.edit(|list| {
                    list.remove(1);
                    list.push(g(5, "down", "close"));
                });
            }
            GestureFixture::SwitchOff => {
                let applied = self.gestures.applied().clone();
                self.gestures.edit(|list| form::set_switch(list, false, &applied));
            }
            GestureFixture::AfterApply => {
                self.gestures.edit(|list| list.push(g(5, "down", "close")));
                let written = self.gestures.to_apply();
                let _ = self.gestures.applied_ok(written, None);
            }
            GestureFixture::Adding => {
                let _ = self.update(Message::Gesture(Edit::Open(None)));
            }
            GestureFixture::AddingClash => {
                let _ = self.update(Message::Gesture(Edit::Open(None)));
                for edit in [Edit::Fingers(4), Edit::Movement("pinchin".into()), Edit::Does("cursor_zoom".into()), Edit::Argument(Typed("2".into()))] {
                    let _ = self.update(Message::Gesture(edit));
                }
            }
            GestureFixture::Editing => {
                let _ = self.update(Message::Gesture(Edit::Open(Some(1))));
            }
            GestureFixture::EditingZoom => {
                let _ = self.update(Message::Gesture(Edit::Open(Some(2))));
            }
            GestureFixture::EditingClash => {
                let _ = self.update(Message::Gesture(Edit::Open(Some(1))));
                let _ = self.update(Message::Gesture(Edit::Movement("pinchin".into())));
            }
            GestureFixture::SwitchInConfig => {
                self.existing_gestures = vec![g(3, "horizontal", "workspace")];
            }
            GestureFixture::ConfigUnread => {
                self.config_unread = Some(vec!["hyprland.conf (it would not run)".to_string()]);
            }
            GestureFixture::Unreadable => {
                self.store_unreadable = Some("session.toml: expected a table".to_string());
            }
            GestureFixture::NotSaved => {
                self.gestures.edit(|list| list.push(g(5, "down", "close")));
                self.failure = Some(GestureFailure::Unsaved("could not write session.toml".to_string()));
            }
            GestureFixture::NotAccepted => {
                self.gestures.edit(|list| list.push(g(5, "down", "close")));
                self.failure = Some(GestureFailure::Refused("hl.gesture: bad direction".to_string()));
            }
            _ => {}
        }
    }
}

/// The states the offscreen render draws Touchpad gestures in.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GestureFixture {
    /// The switch on and two gestures of their own, as the picture has it.
    Plain,
    /// Nothing set: the switch off and Add a gesture.
    Empty,
    /// The switch on and one gesture of its own: the two the Keyboard and mouse
    /// picture's link counts.
    Two,
    /// The switch off with the others left as they are.
    SwitchOff,
    /// One gesture removed and one added, waiting for Apply.
    Draft,
    /// After Apply: "Saved" and Undo.
    AfterApply,
    /// A gesture of the person's own config is the same as one here.
    Clash,
    /// Add a gesture, nothing chosen yet.
    Adding,
    /// Add a gesture, on a movement the person's config already uses.
    AddingClash,
    /// A gesture's own dialog, with Remove.
    Editing,
    /// A gesture that takes a value: its dialog.
    EditingZoom,
    /// A gesture's dialog after its movement was changed to one the config uses.
    EditingClash,
    /// Part of the person's config could not be read.
    ConfigUnread,
    /// The person's own config already sets the three-finger swipe to switch
    /// workspaces: the switch reads on and cannot be pressed.
    SwitchInConfig,
    /// No touchpad is plugged in.
    NoTouchpad,
    /// `session.toml` will not parse.
    Unreadable,
    /// An Apply the file refused.
    NotSaved,
    /// An Apply Hyprland refused.
    NotAccepted,
}

/// Lists a gap apart, as every composed page stacks them.
fn stacked<'a>(blocks: Vec<Element<'a, Message>>, scale: FontScale) -> Element<'a, Message> {
    column(blocks).spacing(scale.apply(24.0)).width(Length::Fill).into()
}

/// One row of the gesture dialog: its label, an optional hint under it, and
/// its control at the right.
fn dialog_row<'a>(
    label: &'static str,
    hint: Option<Element<'a, Message>>,
    control: Element<'a, Message>,
    scale: FontScale,
) -> Element<'a, Message> {
    let mut line = SettingRow::new(label, scale);
    if let Some(hint) = hint {
        line = line.hint(hint);
    }
    line.control(control).into()
}

/// A row's hint with the config name under it while config names are shown.
fn with_name<'a>(hint: Option<Element<'a, Message>>, code: String, names: bool, scale: FontScale) -> Option<Element<'a, Message>> {
    match (hint, names) {
        (Some(hint), true) => Some(column![hint, config_line(code, scale)].spacing(2.0).into()),
        (Some(hint), false) => Some(hint),
        (None, true) => Some(config_line(code, scale).into()),
        (None, false) => None,
    }
}

/// Where the dialog was opened from, as the row to outline when it closes.
fn row_of(card: &Form) -> GestureRow {
    card.editing.map_or(GestureRow::Add, GestureRow::Gesture)
}

/// A dropdown's entries and the one chosen, from `(value, label)` pairs: a
/// value held that the list does not have is added as itself at the top, so
/// the box never shows a blank where the file holds something.
fn choices(all: impl Iterator<Item = (String, String)>, held: &str) -> (Vec<DynChoice>, DynChoice) {
    let mut list: Vec<DynChoice> = all.map(|(value, label)| DynChoice { value, label }).collect();
    let chosen = match list.iter().find(|c| c.value == held.trim()) {
        Some(found) => found.clone(),
        None => {
            let own = DynChoice { value: held.to_string(), label: held.trim().to_string() };
            list.insert(0, own.clone());
            own
        }
    };
    (list, chosen)
}

/// The one-shot that ends an Undo offer: sleeps the window and answers with
/// the generation of the apply it was started for, so a timer from an earlier
/// apply withdraws nothing of a newer one.
fn undo_expires(generation: u64) -> Task<Message> {
    Task::perform(
        async move {
            tokio::time::sleep(UNDO_WINDOW).await;
            generation
        },
        Message::UndoExpired,
    )
}

/// The head of one entry in any of the four lists: what it is, a switch
/// for whether it is on, and a quiet Remove — then whatever the validator
/// said about it, in the warning colour.
///
/// At the top rather than the foot, so an entry reads name-first; and
/// Remove is quiet because it only edits a list the page's Apply still
/// has to write — it was a red button under every entry.
fn entry_head<'a>(
    tab: Tab,
    index: usize,
    title: String,
    enabled: bool,
    problems: &[(usize, String)],
    scale: FontScale,
) -> Element<'a, Message> {
    let mut head = column![row![
        scaled_text(title, 14.0, scale)
            .font(iced::Font { weight: iced::font::Weight::Semibold, ..iced::Font::DEFAULT }),
        Space::new().width(Length::Fill),
        hint_text("Enabled", scale),
        toggle(enabled, scale).on_toggle(move |v| Message::Toggled(tab, index, v)),
        secondary_button("Remove").on_press(Message::Removed(tab, index)),
    ]
    .spacing(spacing::SM)
    .align_y(iced::Alignment::Center)]
    .spacing(spacing::XS);
    if let Some((_, problem)) = problems.iter().find(|(i, _)| *i == index) {
        head = head.push(hint_text(problem.clone(), scale).color(hyprforge_ui::theme::warning()));
    }
    head.into()
}

/// An entry's title, or what to call it while it is still blank.
fn title_or(value: &str, blank: &str) -> String {
    match value.trim() {
        "" => blank.to_string(),
        v => v.to_string(),
    }
}


/// Recovers a gesture from a recorded `hl.gesture({...})` call.
/// `None` when this isn't a gesture call at all; `Some(Err)` when it is
/// one and could not be read.
///
/// The distinction is what stops an unreadable gesture counting as an
/// absent one. `existing_gestures` is the clash check, so a gesture that
/// silently failed to parse left its three-finger swipe looking free, and
/// the next one the user added quietly fought with it.
fn gesture_from_call(
    kind: &str,
    args: &[serde_json::Value],
) -> Option<Result<gestures::Gesture, String>> {
    if kind != "gesture" {
        return None;
    }
    let Some(table) = args.first().and_then(|v| v.as_object()) else {
        return Some(Err("its argument isn't a table".to_string()));
    };
    let Some(fingers) = table.get("fingers").and_then(|v| v.as_u64()) else {
        return Some(Err("it has no readable finger count".to_string()));
    };
    let Some(direction) = table.get("direction").and_then(|v| v.as_str()) else {
        return Some(Err(format!("the {fingers}-finger gesture has no readable direction")));
    };
    Some(Ok(gestures::Gesture {
        fingers: fingers as u32,
        direction: direction.to_string(),
        action: table
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("workspace")
            .to_string(),
        mods: table.get("mods").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        argument: String::new(),
        scale: table.get("scale").and_then(|v| v.as_f64()),
        enabled: true,
    }))
}

async fn regenerate_and_reload(
    session: Session,
    existing: Vec<gestures::Gesture>,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        hyprforge_session::apply::apply(&session_lua(), &session, &existing)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn session_toml() -> PathBuf {
    hyprforge_core::paths::hyprforge_config_dir().join("session.toml")
}

fn session_lua() -> PathBuf {
    hyprforge_core::paths::hypr_hyprforge_dir().join("session.lua")
}

#[cfg(test)]
mod gesture_reading {
    use super::*;
    use serde_json::json;

    fn read(args: serde_json::Value) -> Option<Result<gestures::Gesture, String>> {
        gesture_from_call("gesture", args.as_array().unwrap())
    }

    #[test]
    fn a_call_that_is_not_a_gesture_is_not_an_unreadable_gesture() {
        assert!(gesture_from_call("bind", &[json!("SUPER + Q")]).is_none());
    }

    /// `existing_gestures` is the clash check. A gesture that silently
    /// failed to parse left its swipe looking unclaimed, so the next one
    /// the user added quietly fought with a gesture already in effect.
    #[test]
    fn a_gesture_missing_its_direction_is_reported_not_dropped() {
        let out = read(json!([{ "fingers": 3 }]));
        let why = out
            .expect("still a gesture call")
            .expect_err("a gesture with no direction must not read as absent");
        assert!(why.contains("direction"), "{why}");
    }

    #[test]
    fn a_gesture_with_no_readable_finger_count_is_reported() {
        let out = read(json!([{ "direction": "left" }]));
        assert!(out.expect("still a gesture call").is_err());
    }

    #[test]
    fn an_ordinary_gesture_still_reads_cleanly() {
        let g = read(json!([{ "fingers": 3, "direction": "left" }]))
            .expect("a gesture call")
            .expect("should read");
        assert_eq!(g.fingers, 3);
        assert_eq!(g.direction, "left");
    }
}

/// Where row `index` of `before` is in `after`: the same position if it
/// is still there, else the first equal row, else nowhere.
fn follow<T: PartialEq>(before: &[T], after: &[T], index: usize) -> Option<usize> {
    let row = before.get(index)?;
    if after.get(index) == Some(row) {
        return Some(index);
    }
    after.iter().position(|r| r == row)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh SessionModule against an isolated config home and greeter
    /// export dir — see [`crate::modules::with_temp_env`].
    fn with_temp_config<T>(f: impl FnOnce(&mut SessionModule) -> T) -> T {
        crate::modules::with_temp_env(|_dir| {
            let (mut module, _) = SessionModule::new();
            f(&mut module)
        })
    }

    fn call(kind: &str, body: serde_json::Value, file: &str) -> hyprforge_lua_import::RecordedCall {
        hyprforge_lua_import::RecordedCall {
            kind: kind.to_string(),
            source_path: hyprforge_core::paths::hypr_config_dir().join(file),
            line: Some(1),
            args: vec![body],
        }
    }

    /// The four lists are four pages in the sidebar, so the page itself
    /// draws no row of tabs above them. Proved the only way that does not
    /// depend on how such a row is drawn: press the left button all over
    /// the top of each list's view and see whether anything answers with
    /// `TabSelected` — which only a tab row ever sent.
    #[test]
    fn the_session_page_draws_no_tab_row_of_its_own() {
        use iced_runtime::user_interface::{Cache, UserInterface};
        with_temp_config(|m| {
            for tab in Tab::ALL {
                let _ = m.update(Message::Added(tab));
            }
            for tab in Tab::ALL {
                let _ = m.update(Message::TabSelected(tab));
                let mut renderer = iced::Renderer::Secondary(iced_tiny_skia::Renderer::new(
                    iced::Font::DEFAULT,
                    iced::Pixels(14.0),
                ));
                let mut ui = UserInterface::build(
                    m.view(FontScale::default()),
                    iced::Size::new(900.0, 1600.0),
                    Cache::default(),
                    &mut renderer,
                );
                let mut sent = Vec::new();
                let press = [
                    iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)),
                    iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)),
                ];
                // Every 16 across and 4 down the first 300: no control is
                // narrower or shorter than that, and a tab row lives at the
                // top of the page.
                for y in (0..300).step_by(4) {
                    for x in (0..900).step_by(16) {
                        let _ = ui.update(
                            &press,
                            iced::mouse::Cursor::Available(iced::Point::new(x as f32, y as f32)),
                            &mut renderer,
                            &mut iced_runtime::core::clipboard::Null,
                            &mut sent,
                        );
                    }
                }
                assert!(
                    !sent.iter().any(|message| matches!(message, Message::TabSelected(_))),
                    "{tab:?}: something on the page still switches lists"
                );
            }
        });
    }

    #[test]
    fn a_new_module_has_nothing_configured() {
        with_temp_config(|m| assert!(m.stored.is_empty()));
    }

    #[test]
    fn a_program_is_added_edited_and_written() {
        with_temp_config(|m| {
            let _ = m.update(Message::Added(Tab::Autostart));
            let _ = m.update(Message::Changed(0, Field::Command, "waybar".into()));
            let _ = m.update(Message::Commit);
            assert_eq!(m.stored.autostart.programs[0].command, "waybar");
            let lua = hyprforge_session::apply::generate(&m.stored, &[]);
            assert!(lua.contains("hl.exec_cmd([[waybar]])"), "{lua}");
        });
    }

    /// The user's own gestures come from evaluating their config, and
    /// ours must not duplicate one — Hyprland refuses rather than
    /// overriding, and a refused call aborts the whole file.
    #[test]
    fn a_gesture_clashing_with_the_users_own_is_reported() {
        with_temp_config(|m| {
            let _ = m.update(Message::Evaluated(hyprforge_lua_import::ImportResult {
                calls: vec![call(
                    "gesture",
                    serde_json::json!({ "fingers": 3, "direction": "horizontal", "action": "workspace" }),
                    "hyprland.lua",
                )],
                failures: Vec::new(),
            }));
            assert_eq!(m.existing_gestures.len(), 1);

            // The everyday swipe is 3-finger horizontal — exactly what their
            // config already has.
            m.gestures.edit(|list| list.push(gestures::Gesture::default()));
            let problems = m.problems(Tab::Gestures);
            assert_eq!(problems.len(), 1);
            assert!(problems[0].1.contains("already taken"), "{}", problems[0].1);

            let mut session = Session::default();
            session.gestures.gestures = m.gestures.draft().clone();
            let lua = hyprforge_session::apply::generate(&session, &m.existing_gestures);
            assert!(!lua.contains("hl.gesture"), "it must not be written: {lua}");
        });
    }

    /// Hyprforge's own generated file is required from hyprland.lua too.
    /// Counting our own gestures as "already taken" would make every one
    /// of them clash with itself.
    #[test]
    fn our_own_generated_gestures_are_not_counted_as_taken() {
        with_temp_config(|m| {
            let mut result = hyprforge_lua_import::ImportResult::default();
            result.calls.push(call(
                "gesture",
                serde_json::json!({ "fingers": 3, "direction": "horizontal" }),
                "hyprland.lua",
            ));
            result.calls.push(hyprforge_lua_import::RecordedCall {
                kind: "gesture".into(),
                source_path: session_lua(),
                line: Some(1),
                args: vec![serde_json::json!({ "fingers": 4, "direction": "up" })],
            });
            let _ = m.update(Message::Evaluated(result));
            assert_eq!(m.existing_gestures.len(), 1, "only the user's own counts");
            assert_eq!(m.existing_gestures[0].fingers, 3);
        });
    }

    /// The most dangerous settings in the app get flagged so a change is
    /// deliberate.
    #[test]
    fn gpu_variables_are_flagged_in_the_editor() {
        with_temp_config(|m| {
            let _ = m.update(Message::Added(Tab::Environment));
            let _ = m.update(Message::Changed(0, Field::Name, "AQ_DRM_DEVICES".into()));
            let _ = m.update(Message::Commit);
            assert!(environment::danger(&m.stored.environment.variables[0].name).is_some());
            let _ = m.view(FontScale::default());
        });
    }

    /// A trailing space can matter in a path list, so the value is stored
    /// exactly as typed.
    #[test]
    fn an_environment_value_is_stored_verbatim() {
        with_temp_config(|m| {
            let _ = m.update(Message::Added(Tab::Environment));
            let _ = m.update(Message::Changed(0, Field::Name, "PATHS".into()));
            let _ = m.update(Message::Changed(0, Field::Value, "/a:/b ".into()));
            let _ = m.update(Message::Commit);
            assert_eq!(m.stored.environment.variables[0].value, "/a:/b ");
        });
    }

    /// Permissions default to ask, never allow — defaulting to allow
    /// would quietly widen a security setting.
    #[test]
    fn a_new_permission_defaults_to_ask() {
        with_temp_config(|m| {
            let _ = m.update(Message::Added(Tab::Permissions));
            assert_eq!(m.stored.permissions.rules[0].mode, permissions::Mode::Ask);
        });
    }

    #[test]
    fn removing_a_row_shifts_later_drafts_down() {
        with_temp_config(|m| {
            for _ in 0..3 {
                let _ = m.update(Message::Added(Tab::Autostart));
            }
            let _ = m.update(Message::Changed(2, Field::Command, "third".into()));
            let _ = m.update(Message::Removed(Tab::Autostart, 0));
            assert_eq!(
                m.drafts.get(&(1, Field::Command)).map(String::as_str),
                Some("third")
            );
        });
    }

    /// Set up's Undo rewrites session.toml under a half-typed edit. The
    /// draft is keyed on a row's position, so after a reload it follows its
    /// row — and a row that is gone takes its draft with it, rather than
    /// the draft landing on whatever slid into that position.
    #[test]
    fn a_reload_moves_each_draft_with_its_row() {
        with_temp_config(|m| {
            let var = |name: &str| environment::Variable {
                name: name.into(),
                value: "1".into(),
                enabled: true,
            };
            m.stored.environment.variables = vec![var("GONE"), var("STAYS")];
            let _ = m.update(Message::Changed(0, Field::Value, "for gone".into()));
            let _ = m.update(Message::Changed(1, Field::Value, "for stays".into()));

            let mut on_disk = Session::default();
            on_disk.environment.variables = vec![var("STAYS")];
            hyprforge_session::storage::save(&session_toml(), &on_disk).unwrap();
            m.reload_store();

            assert_eq!(
                m.drafts.get(&(0, Field::Value)).map(String::as_str),
                Some("for stays"),
                "the surviving row's draft follows it"
            );
            assert_eq!(m.drafts.len(), 1, "the removed row's draft goes with it");
        });
    }

    /// The four lists share one draft map but have separate indices.
    #[test]
    fn removing_a_row_leaves_other_tabs_drafts_alone() {
        with_temp_config(|m| {
            let _ = m.update(Message::Added(Tab::Autostart));
            let _ = m.update(Message::Added(Tab::Environment));
            let _ = m.update(Message::Changed(0, Field::Name, "KEEP".into()));
            let _ = m.update(Message::Removed(Tab::Autostart, 0));
            assert_eq!(m.drafts.get(&(0, Field::Name)).map(String::as_str), Some("KEEP"));
        });
    }

    /// The rule that keeps the data-loss bug from returning.
    #[test]
    fn an_unreadable_store_blocks_saving() {
        with_temp_config(|m| {
            m.store_unreadable = Some("bad toml".into());
            let _ = m.update(Message::Added(Tab::Autostart));
            let _ = m.update(Message::Toggled(Tab::Autostart, 0, false));
            assert!(m.error.is_some());
        });
    }

    #[test]
    fn the_screen_builds_in_every_state() {
        with_temp_config(|m| {
            let scale = FontScale::default();
            for tab in Tab::ALL {
                let _ = m.update(Message::TabSelected(tab));
                let _ = m.view(scale);
            }
            for tab in Tab::ALL {
                let _ = m.update(Message::Added(tab));
            }
            m.error = Some("failed".into());
            m.status = Some("saved".into());
            m.store_unreadable = Some("bad toml".into());
            for tab in Tab::ALL {
                let _ = m.update(Message::TabSelected(tab));
                let _ = m.view(scale);
            }
        });
    }
}

/// Touchpad gestures: the page, its dialog, and the one write behind its bar.
/// Every test that writes does so to the real files of a temporary config
/// home, and none starts a task — Hyprland's answer to a reload is fed by hand.
#[cfg(test)]
mod gestures_page {
    use super::*;

    fn g(fingers: u32, direction: &str, action: &str) -> gestures::Gesture {
        gestures::Gesture { fingers, direction: direction.into(), action: action.into(), ..gestures::Gesture::default() }
    }

    fn the_switch() -> gestures::Gesture {
        gestures::Gesture::default()
    }

    /// A module over a temp config home whose `session.toml` already holds
    /// `stored`, on the Touchpad gestures page, with a Lua config running (so
    /// an Apply waits for the reload's answer).
    fn with_stored<T>(stored: Vec<gestures::Gesture>, f: impl FnOnce(&mut SessionModule) -> T) -> T {
        hyprforge_ui::density::init(hyprforge_ui::density::Density::Comfortable);
        crate::modules::with_temp_env(|_dir| {
            let mut session = Session::default();
            session.gestures.gestures = stored;
            if !session.is_empty() {
                hyprforge_session::storage::save(&session_toml(), &session).unwrap();
            }
            let (mut m, _) = SessionModule::new();
            m.tab = Tab::Gestures;
            m.config = HyprConfig::Lua(PathBuf::from("hyprland.lua"));
            m.setup_plan = SetupPlan::AlreadyPresent;
            let out = f(&mut m);
            crate::prefs::set_show_config_names(false);
            out
        })
    }

    fn on_disk() -> Session {
        hyprforge_session::storage::load(&session_toml()).unwrap()
    }

    fn on_disk_gestures() -> Vec<gestures::Gesture> {
        on_disk().gestures.gestures
    }

    /// Whether something in `element` says exactly `text`.
    fn says(element: Element<'_, Message>, text: &str) -> bool {
        hyprforge_ui::density::init(hyprforge_ui::density::Density::Comfortable);
        let mut sim = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1100.0, 4000.0), element);
        sim.find(text).is_ok()
    }

    fn page(m: &SessionModule) -> Element<'_, Message> {
        m.gestures_page(FontScale::default(), &Reading::Pending, Instant::now())
    }

    fn page_says(m: &SessionModule, text: &str) -> bool {
        says(page(m), text)
    }

    fn card_says(m: &SessionModule, text: &str) -> bool {
        let scale = FontScale::default();
        says(m.dialog(scale, crate::prefs::show_config_names()).expect("the dialog is open").card.view(1100.0, scale), text)
    }

    fn can_press_the_verb(m: &SessionModule) -> bool {
        m.dialog(FontScale::default(), false).expect("the dialog is open").card.confirm_message().is_some()
    }

    fn edit(m: &mut SessionModule, edit: Edit) {
        let _ = m.update(Message::Gesture(edit));
    }

    /// The person's own config declares these.
    fn config_has(m: &mut SessionModule, list: Vec<gestures::Gesture>) {
        m.existing_gestures = list;
    }

    fn plugged(touchpad: bool) -> Reading<Plugged> {
        Reading::Ready(Plugged { keyboard: true, mouse: true, touchpad, touchscreen: false, tablet: false })
    }

    fn variable(name: &str) -> environment::Variable {
        environment::Variable { name: name.into(), value: "1".into(), enabled: true }
    }

    // --- the switch --------------------------------------------------------

    #[test]
    fn the_three_finger_switch_is_on_exactly_when_that_gesture_exists_and_is_on() {
        for (stored, on) in [
            (vec![], false),
            (vec![the_switch()], true),
            (vec![gestures::Gesture { enabled: false, ..the_switch() }], false),
            (vec![gestures::Gesture { mods: "SUPER".into(), ..the_switch() }], false),
            (vec![g(3, "horizontal", "move")], false),
            (vec![g(4, "up", "fullscreen"), the_switch()], true),
        ] {
            with_stored(stored.clone(), |m| {
                assert_eq!(form::switch_on(m.gestures.draft()), on, "{stored:?}");
            });
        }
    }

    #[test]
    fn switching_it_off_removes_the_gesture_and_on_adds_it_back_waiting_for_apply() {
        with_stored(vec![the_switch(), g(4, "up", "fullscreen")], |m| {
            let before = std::fs::read_to_string(session_toml()).unwrap();
            edit(m, Edit::Switch(false));
            assert_eq!(m.gestures.draft(), &vec![g(4, "up", "fullscreen")], "off takes it away and leaves the others");
            assert_eq!(std::fs::read_to_string(session_toml()).unwrap(), before, "and nothing is written by touching it");
            assert_eq!(m.pending().expect("the bar says so").summary, "1 pending change");

            edit(m, Edit::Switch(true));
            assert_eq!(m.gestures.draft(), &vec![the_switch(), g(4, "up", "fullscreen")], "on puts it back where it was");
            assert!(m.pending().is_none(), "there and back leaves nothing waiting");

            edit(m, Edit::Switch(false));
            let task = m.update(Message::ApplyGestures);
            assert!(task.units() > 0, "Apply asks Hyprland to take it");
            assert_eq!(on_disk_gestures(), vec![g(4, "up", "fullscreen")]);
            let _ = m.update(Message::GesturesReloaded(Ok(())));
            assert!(m.pending().is_none() && !form::switch_on(m.gestures.applied()));
        });
    }

    #[test]
    fn a_switch_turned_on_and_off_from_nothing_leaves_nothing_waiting() {
        with_stored(vec![], |m| {
            edit(m, Edit::Switch(true));
            assert!(m.pending().is_some());
            assert_eq!(on_disk(), Session::default(), "nothing reaches the file");
            edit(m, Edit::Switch(false));
            assert!(m.pending().is_none());
        });
    }

    fn switch_is_pressable(m: &SessionModule) -> bool {
        // A switch with no handler is the library's disabled one: pressing the row's
        // control sends nothing.
        use iced_runtime::user_interface::{Cache, UserInterface};
        let mut renderer = iced::Renderer::Secondary(iced_tiny_skia::Renderer::new(iced::Font::DEFAULT, iced::Pixels(14.0)));
        let mut ui = UserInterface::build(m.switch_row(FontScale::default(), Instant::now()), iced::Size::new(900.0, 200.0), Cache::default(), &mut renderer);
        let mut sent = Vec::new();
        let at = iced::Point::new(860.0, 32.0);
        let _ = ui.update(
            &[
                iced::Event::Mouse(iced::mouse::Event::CursorMoved { position: at }),
                iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)),
                iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)),
            ],
            iced::mouse::Cursor::Available(at),
            &mut renderer,
            &mut iced_runtime::core::clipboard::Null,
            &mut sent,
        );
        !sent.is_empty()
    }

    /// (ii) The person's own config uses the swipe for something else: the switch
    /// is off and cannot be turned on, with the warning.
    #[test]
    fn the_switch_is_off_and_locked_with_the_warning_while_your_config_uses_that_swipe_for_something_else() {
        with_stored(vec![], |m| {
            config_has(m, vec![g(3, "horizontal", "move")]);
            edit(m, Edit::Switch(true));
            assert!(m.pending().is_none(), "Hyprland would refuse a second one");
            assert!(page_says(m, CLASH) && !page_says(m, SET_IN_CONFIG));
            assert!(!switch_is_pressable(m));
        });
    }

    /// (i) The person's own config sets that swipe to switch workspaces: it works,
    /// so the switch reads on, cannot be pressed, and says whose it is — dim, not
    /// the warning colour.
    #[test]
    fn the_switch_reads_on_and_locked_when_your_config_already_sets_that_swipe_to_switch_workspaces() {
        with_stored(vec![], |m| {
            config_has(m, vec![g(3, "horizontal", "workspace")]);
            assert!(page_says(m, SET_IN_CONFIG) && !page_says(m, CLASH));
            assert!(!switch_is_pressable(m), "nothing here to turn on or off");
            edit(m, Edit::Switch(true));
            edit(m, Edit::Switch(false));
            assert!(m.pending().is_none() && m.gestures.draft().is_empty(), "and nothing is staged");
            assert_eq!(m.gesture_search_entries(&Reading::Pending)[0].shown.as_deref(), Some("On"), "the palette says what is so");
        });
    }

    /// (iii) Both the store and the config have it: ours is written, Hyprland would
    /// refuse it, and the warning says so; it can still be turned off.
    #[test]
    fn a_switch_that_is_stored_and_also_in_your_config_keeps_the_warning_and_can_be_turned_off() {
        with_stored(vec![the_switch()], |m| {
            config_has(m, vec![g(3, "horizontal", "workspace")]);
            assert!(page_says(m, CLASH) && !page_says(m, SET_IN_CONFIG));
            assert!(switch_is_pressable(m));
            edit(m, Edit::Switch(false));
            assert!(m.gestures.draft().is_empty());
        });
    }

    // --- the rows ----------------------------------------------------------

    #[test]
    fn a_gesture_reads_as_fingers_and_movement_and_does_what_in_the_librarys_words() {
        with_stored(
            vec![the_switch(), g(4, "up", "fullscreen"), g(4, "pinchin", "cursor_zoom"), gestures::Gesture { enabled: false, ..g(5, "down", "close") }],
            |m| {
                for text in [
                    SWITCH_LABEL,
                    "Four fingers, swipe up",
                    "Fullscreen the active window",
                    "Four fingers, pinch in",
                    "Zoom into the cursor",
                    "Five fingers, swipe down",
                    "Off",
                    "Add a gesture",
                ] {
                    assert!(page_says(m, text), "{text}");
                }
                for raw in ["fullscreen", "cursor_zoom", "pinchin", "Close the active window"] {
                    assert!(!page_says(m, raw), "{raw:?} is the library's name or hidden by Off, not what the row says");
                }
                assert!(!page_says(m, "Three fingers, swipe left or right"), "the switch's own gesture is the switch, not a row");
            },
        );
    }

    #[test]
    fn a_clash_is_said_on_the_row_that_clashes_in_the_warning_colour_and_nowhere_else() {
        with_stored(vec![g(4, "up", "fullscreen"), g(4, "down", "close")], |m| {
            config_has(m, vec![g(4, "up", "workspace")]);
            assert!(page_says(m, CLASH));
            let one = m.problems(Tab::Gestures);
            assert_eq!(one.len(), 1, "only the row that clashes: {one:?}");
        });
        with_stored(vec![g(4, "up", "fullscreen")], |m| {
            assert!(!page_says(m, CLASH), "no clash, no sentence");
        });
    }

    #[test]
    fn with_no_gestures_the_page_is_the_switch_and_the_add_row_and_no_sentence() {
        with_stored(vec![], |m| {
            assert!(page_says(m, SWITCH_LABEL) && page_says(m, "Add a gesture") && page_says(m, "Add"));
            for sentence in ["Touchpad swipes and pinches", "Hyprland refuses", "Your own config", "Nothing here yet"] {
                assert!(!page_says(m, sentence), "{sentence}");
            }
            assert!(m.pending().is_none() && m.applied().is_none(), "and no bar");
        });
    }

    #[test]
    fn without_a_touchpad_the_page_says_so_in_one_row() {
        with_stored(vec![the_switch(), g(4, "up", "fullscreen")], |m| {
            let none = m.gestures_page(FontScale::default(), &plugged(false), Instant::now());
            assert!(says(none, NO_TOUCHPAD));
            for text in [SWITCH_LABEL, "Add a gesture", "Four fingers, swipe up"] {
                let none = m.gestures_page(FontScale::default(), &plugged(false), Instant::now());
                assert!(!says(none, text), "{text}: nothing else is drawn");
            }
            // Not knowing is not "none": every row stays.
            for reading in [Reading::Pending, Reading::Silent, plugged(true)] {
                let all = m.gestures_page(FontScale::default(), &reading, Instant::now());
                assert!(says(all, SWITCH_LABEL), "{reading:?}");
            }
            assert!(m.gesture_search_entries(&plugged(false)).is_empty(), "nothing arrives at a row that is not there");
            assert_eq!(m.gesture_search_entries(&Reading::Silent).len(), 1);
        });
    }

    #[test]
    fn an_unreadable_config_is_one_warning_row_naming_no_file_unless_names_are_shown() {
        with_stored(vec![], |m| {
            let result = hyprforge_lua_import::ImportResult {
                calls: Vec::new(),
                failures: vec![(PathBuf::from("/home/x/.config/hypr/gestures.lua"), "unexpected symbol".into())],
            };
            let _ = m.update(Message::Evaluated(result));
            assert!(page_says(m, CONFIG_UNREAD));
            assert!(!page_says(m, "/home/x/.config/hypr/gestures.lua (unexpected symbol)"), "no file name in plain words");
            crate::prefs::set_show_config_names(true);
            assert!(page_says(m, "/home/x/.config/hypr/gestures.lua (unexpected symbol)"), "the config-names line has it");
        });
        with_stored(vec![], |m| {
            let _ = m.update(Message::Evaluated(hyprforge_lua_import::ImportResult::default()));
            assert!(!page_says(m, CONFIG_UNREAD), "a config that read is not warned about");
        });
    }

    #[test]
    fn a_gesture_call_in_the_config_that_could_not_be_read_is_the_same_warning() {
        with_stored(vec![], |m| {
            let call = hyprforge_lua_import::RecordedCall {
                kind: "gesture".into(),
                source_path: hyprforge_core::paths::hypr_config_dir().join("hyprland.lua"),
                line: Some(1),
                args: vec![serde_json::json!({ "fingers": 3 })],
            };
            let _ = m.update(Message::Evaluated(hyprforge_lua_import::ImportResult { calls: vec![call], failures: Vec::new() }));
            assert!(page_says(m, CONFIG_UNREAD));
        });
    }

    // --- the dialog --------------------------------------------------------

    #[test]
    fn a_gesture_added_in_its_dialog_waits_in_the_page_until_applied() {
        with_stored(vec![the_switch()], |m| {
            let before = std::fs::read_to_string(session_toml()).unwrap();
            edit(m, Edit::Open(None));
            assert!(m.dialog_open() && card_says(m, "Add a gesture"));
            edit(m, Edit::Fingers(5));
            edit(m, Edit::Movement("pinchout".into()));
            edit(m, Edit::Does("cursor_zoom".into()));
            edit(m, Edit::Argument(Typed("2".into())));
            assert_eq!(m.gestures.draft().len(), 1, "what is in the card is not in the draft");
            assert!(m.pending().is_none());
            edit(m, Edit::Confirm);
            assert!(!m.dialog_open(), "the verb closes the card");
            let added = gestures::Gesture { argument: "2".into(), ..g(5, "pinchout", "cursor_zoom") };
            assert_eq!(m.gestures.draft(), &vec![the_switch(), added.clone()]);
            assert_eq!(std::fs::read_to_string(session_toml()).unwrap(), before, "and nothing is written");
            assert!(page_says(m, "Five fingers, pinch out") && page_says(m, "Zoom into the cursor"));
            assert_eq!(m.pending().unwrap().summary, "1 pending change");

            let task = m.update(Message::ApplyGestures);
            assert!(task.units() > 0);
            assert_eq!(on_disk_gestures(), vec![the_switch(), added.clone()]);
            let lua = hyprforge_session::apply::generate(&on_disk(), &[]);
            assert!(lua.contains("fingers = 5") && lua.contains("zoom_level = 2"), "{lua}");
            let _ = m.update(Message::GesturesReloaded(Ok(())));
            assert_eq!(m.gestures.applied(), &vec![the_switch(), added]);
            assert!(m.pending().is_none() && m.applied().is_some(), "Saved, and Undo");
        });
    }

    #[test]
    fn pressing_a_gesture_opens_its_dialog_and_cancel_leaves_the_draft_as_it_was() {
        with_stored(vec![the_switch(), g(4, "up", "fullscreen")], |m| {
            edit(m, Edit::Switch(false));
            let before = m.gestures.draft().clone();
            // The switch's gesture is gone from the draft, so the row's place is 0.
            edit(m, Edit::Open(Some(0)));
            assert!(m.dialog_open());
            assert!(card_says(m, "Four fingers, swipe up"), "titled with the gesture");
            assert!(card_says(m, "Fingers") && card_says(m, "Movement") && card_says(m, "What it does"));
            assert!(card_says(m, "Remove") && card_says(m, "Done") && card_says(m, "Cancel"));
            assert!(!card_says(m, "While holding"), "only when it holds one, or with config names");
            edit(m, Edit::Fingers(5));
            edit(m, Edit::Does("close".into()));
            edit(m, Edit::Cancel);
            assert!(!m.dialog_open());
            assert_eq!(m.gestures.draft(), &before, "what was changed in the card is not a draft");
            // And the card is new the next time.
            edit(m, Edit::Open(Some(0)));
            assert_eq!(m.form.as_ref().unwrap().gesture, g(4, "up", "fullscreen"));
        });
    }

    #[test]
    fn add_is_not_pressable_while_the_gesture_clashes_with_your_config() {
        with_stored(vec![], |m| {
            config_has(m, vec![g(4, "pinchin", "cursor_zoom")]);
            edit(m, Edit::Open(None));
            assert!(can_press_the_verb(m), "it opens on a movement nothing uses");
            edit(m, Edit::Fingers(4));
            edit(m, Edit::Movement("pinchin".into()));
            assert!(card_says(m, CLASH), "said as Movement's hint");
            assert!(!can_press_the_verb(m), "Enter does nothing either");
            edit(m, Edit::Confirm);
            assert!(m.dialog_open() && m.pending().is_none(), "a Confirm that arrives anyway adds nothing");
            edit(m, Edit::Movement("pinchout".into()));
            assert!(!card_says(m, CLASH) && can_press_the_verb(m));
        });
    }

    #[test]
    fn a_gesture_the_same_as_one_already_there_cannot_be_added_twice() {
        with_stored(vec![g(4, "up", "fullscreen")], |m| {
            edit(m, Edit::Open(None));
            edit(m, Edit::Fingers(4));
            edit(m, Edit::Movement("up".into()));
            assert!(card_says(m, REPEAT) && !can_press_the_verb(m));
            edit(m, Edit::Confirm);
            assert_eq!(m.gestures.draft().len(), 1);
            edit(m, Edit::Movement("down".into()));
            assert!(can_press_the_verb(m));
        });
    }

    #[test]
    fn a_gesture_being_saved_does_not_clash_with_itself() {
        with_stored(vec![g(4, "up", "fullscreen")], |m| {
            edit(m, Edit::Open(Some(0)));
            assert!(can_press_the_verb(m), "its own movement is not a repeat");
            edit(m, Edit::Does("close".into()));
            edit(m, Edit::Confirm);
            assert_eq!(m.gestures.draft(), &vec![g(4, "up", "close")], "saved in place");
        });
    }

    #[test]
    fn a_new_gesture_opens_on_a_movement_nothing_else_uses_so_the_card_is_not_refused_at_once() {
        with_stored(vec![g(4, "swipe", "workspace")], |m| {
            config_has(m, vec![g(4, "horizontal", "workspace")]);
            edit(m, Edit::Open(None));
            assert!(can_press_the_verb(m));
            assert!(!card_says(m, CLASH) && !card_says(m, REPEAT));
        });
    }

    #[test]
    fn adding_and_removing_a_gesture_and_editing_it_back_leave_nothing_waiting() {
        with_stored(vec![g(4, "up", "fullscreen")], |m| {
            edit(m, Edit::Open(None));
            edit(m, Edit::Confirm);
            assert!(m.pending().is_some());
            edit(m, Edit::Open(Some(1)));
            edit(m, Edit::Remove);
            assert!(m.pending().is_none(), "added, then removed: nothing");

            edit(m, Edit::Open(Some(0)));
            edit(m, Edit::Fingers(5));
            edit(m, Edit::Confirm);
            assert!(m.pending().is_some());
            edit(m, Edit::Open(Some(0)));
            edit(m, Edit::Fingers(4));
            edit(m, Edit::Confirm);
            assert!(m.pending().is_none(), "edited, then edited back: nothing");
        });
    }

    #[test]
    fn removing_a_gesture_waits_for_apply_and_discard_brings_it_back() {
        with_stored(vec![g(4, "up", "fullscreen"), g(4, "down", "close")], |m| {
            let before = std::fs::read_to_string(session_toml()).unwrap();
            edit(m, Edit::Open(Some(0)));
            edit(m, Edit::Remove);
            assert!(!m.dialog_open());
            assert_eq!(m.gestures.draft(), &vec![g(4, "down", "close")]);
            // Still in view until Apply, marked, with the way back beside it.
            assert!(page_says(m, "Four fingers, swipe up") && page_says(m, "Removed") && page_says(m, "Put back"));
            assert_eq!(std::fs::read_to_string(session_toml()).unwrap(), before, "nothing is written by removing");
            let bar = m.pending().expect("the bar says so");
            assert_eq!(bar.summary, "1 pending change");
            let _ = m.update(bar.discard.expect("Discard is offered"));
            assert_eq!(m.gestures.draft(), &vec![g(4, "up", "fullscreen"), g(4, "down", "close")]);
            assert!(page_says(m, "Four fingers, swipe up") && !page_says(m, "Removed") && m.pending().is_none());
        });
    }

    #[test]
    fn put_back_returns_a_removed_gesture_to_its_place_and_nothing_is_left_waiting() {
        with_stored(vec![g(4, "up", "fullscreen"), g(4, "down", "close")], |m| {
            edit(m, Edit::Open(Some(0)));
            edit(m, Edit::Remove);
            edit(m, Edit::PutBack(g(4, "up", "fullscreen")));
            assert_eq!(m.gestures.draft(), &vec![g(4, "up", "fullscreen"), g(4, "down", "close")], "where it was");
            assert!(m.pending().is_none() && !page_says(m, "Removed"));
            // Pressed twice, it is still there once.
            edit(m, Edit::PutBack(g(4, "up", "fullscreen")));
            assert_eq!(m.gestures.draft().len(), 2);
        });
    }

    #[test]
    fn a_waiting_gesture_wears_the_dot_and_an_unchanged_one_does_not() {
        let up = g(4, "up", "fullscreen");
        let pinch = g(4, "pinchin", "cursor_zoom");
        // Changed in place: same movement, another action.
        let w = form::waiting(&[up.clone(), pinch.clone()], &[g(4, "up", "close"), pinch.clone()], &[]);
        assert_eq!(w, form::Waiting { rows: vec![true, false], removed: vec![] }, "a change is not a removal");
        // Added, and removed.
        let w = form::waiting(&[up.clone(), pinch.clone()], &[pinch.clone(), g(5, "down", "close")], std::slice::from_ref(&up));
        assert_eq!(w, form::Waiting { rows: vec![false, true], removed: vec![up.clone()] });
        // The same lists without a Remove are an edit: one changed row.
        let w = form::waiting(&[up.clone(), pinch.clone()], &[pinch.clone(), g(5, "down", "close")], &[]);
        assert_eq!(w, form::Waiting { rows: vec![false, true], removed: vec![] });
        // The switch is said by the switch, never as a removed row.
        let w = form::waiting(&[gestures::Gesture::default(), up.clone()], std::slice::from_ref(&up), &[]);
        assert!(w.removed.is_empty() && w.rows == vec![false]);
    }

    #[test]
    fn an_edit_after_a_discarded_removal_is_an_edit_and_not_a_removal() {
        with_stored(vec![g(4, "up", "fullscreen")], |m| {
            edit(m, Edit::Open(Some(0)));
            edit(m, Edit::Remove);
            let bar = m.pending().expect("waiting");
            let _ = m.update(bar.discard.expect("Discard is offered"));
            edit(m, Edit::Open(Some(0)));
            edit(m, Edit::Fingers(5));
            edit(m, Edit::Confirm);
            assert!(!page_says(m, "Removed"), "the old removal is history");
            assert_eq!(m.pending().map(|p| p.summary), Some("1 pending change".to_string()));
        });
    }

    #[test]
    fn a_gesture_edited_and_then_removed_is_shown_removed_as_it_was_applied() {
        with_stored(vec![g(4, "up", "fullscreen")], |m| {
            edit(m, Edit::Open(Some(0)));
            edit(m, Edit::Fingers(5));
            edit(m, Edit::Confirm);
            edit(m, Edit::Open(Some(0)));
            edit(m, Edit::Remove);
            assert!(page_says(m, "Four fingers, swipe up") && page_says(m, "Removed"));
            assert_eq!(m.pending().map(|p| p.summary), Some("1 pending change".to_string()));
        });
    }

    #[test]
    fn a_greyed_out_verb_says_what_to_do_beside_it() {
        with_stored(vec![g(4, "up", "fullscreen")], |m| {
            edit(m, Edit::Open(None));
            edit(m, Edit::Movement("up".into()));
            assert!(card_says(m, PICK_ANOTHER), "a repeat");
            edit(m, Edit::Movement("down".into()));
            assert!(!card_says(m, PICK_ANOTHER), "free again");
        });
    }

    #[test]
    fn how_far_to_zoom_is_a_choice_that_starts_at_two() {
        with_stored(vec![], |m| {
            edit(m, Edit::Open(None));
            edit(m, Edit::Does("cursor_zoom".into()));
            assert_eq!(m.form.as_ref().unwrap().gesture.argument, "2");
            assert!(card_says(m, "How far"));
            assert_eq!(form::zoom_label("2"), "2×");
            assert!(!card_says(m, NEEDS_NUMBER), "nothing to type, nothing to refuse");
        });
    }

    #[test]
    fn the_dialog_of_a_new_gesture_has_no_remove_and_one_that_is_there_has() {
        with_stored(vec![g(4, "up", "fullscreen")], |m| {
            edit(m, Edit::Open(None));
            assert!(!card_says(m, "Remove") && card_says(m, "Add") && !card_says(m, "Done"));
            edit(m, Edit::Cancel);
            edit(m, Edit::Open(Some(0)));
            assert!(card_says(m, "Remove") && card_says(m, "Done") && !card_says(m, "Add"));
        });
    }

    #[test]
    fn an_action_that_takes_a_value_asks_for_it_by_its_name_and_the_rest_ask_for_nothing() {
        with_stored(vec![], |m| {
            edit(m, Edit::Open(None));
            // Zoom and a workspace are nothing without their value; Mode is an option
            // on an action that stands alone, so it is asked for only once set.
            for (action, label) in [("cursor_zoom", Some("How far")), ("fullscreen", None), ("special", Some("Workspace")), ("close", None)] {
                edit(m, Edit::Does(action.into()));
                for name in ["How far", "Mode", "Workspace"] {
                    assert_eq!(card_says(m, name), label == Some(name), "{action}: {name}");
                }
            }
        });
    }

    #[test]
    fn while_holding_is_asked_only_when_the_gesture_holds_one_or_config_names_are_shown() {
        with_stored(vec![gestures::Gesture { mods: "SUPER".into(), ..g(4, "up", "fullscreen") }, g(5, "up", "close")], |m| {
            edit(m, Edit::Open(Some(0)));
            assert!(card_says(m, "While holding"));
            edit(m, Edit::Cancel);
            edit(m, Edit::Open(Some(1)));
            assert!(!card_says(m, "While holding"));
            crate::prefs::set_show_config_names(true);
            assert!(card_says(m, "While holding"));
            assert!(card_says(m, "mods = "), "and its config name under it");
        });
    }

    #[test]
    fn fingers_are_three_four_or_five_and_a_hand_written_count_is_offered_as_itself() {
        with_stored(vec![g(2, "up", "close")], |m| {
            edit(m, Edit::Open(Some(0)));
            for n in ["2", "3", "4", "5"] {
                assert!(card_says(m, n), "{n}");
            }
        });
    }

    #[test]
    fn leaving_the_page_closes_the_dialog_and_drops_what_was_typed() {
        with_stored(vec![], |m| {
            edit(m, Edit::Open(None));
            edit(m, Edit::Does("special".into()));
            edit(m, Edit::Argument(Typed("hunter2".into())));
            assert!(m.dialog_open());
            let _ = m.update(Message::Viewing(false));
            assert!(!m.dialog_open() && m.form.is_none());
            let _ = m.update(Message::Viewing(true));
            assert!(!m.dialog_open(), "and it does not come back on its own");
        });
    }

    #[test]
    fn what_is_typed_in_the_dialog_is_never_shown_by_a_debug_line() {
        with_stored(vec![], |m| {
            edit(m, Edit::Open(None));
            edit(m, Edit::Does("special".into()));
            let message = Message::Gesture(Edit::Argument(Typed("hunter2".into())));
            assert!(!format!("{message:?}").contains("hunter"));
            let _ = m.update(message);
            let shown = format!("{:?}", m.form);
            assert!(!shown.contains("hunter") && shown.contains("<7 chars>"), "{shown}");
        });
    }

    #[test]
    fn nothing_opens_over_a_file_that_will_not_read() {
        with_stored(vec![], |m| {
            m.store_unreadable = Some("bad toml".into());
            edit(m, Edit::Open(None));
            edit(m, Edit::Switch(true));
            assert!(!m.dialog_open() && m.gestures.draft().is_empty());
        });
    }

    // --- the write ---------------------------------------------------------

    /// The 37-binds failure through a shared file: another tab saved while this
    /// page held a draft, and the page's Apply must not write the file from the
    /// copy it read earlier.
    #[test]
    fn another_tabs_instant_write_between_the_edit_and_apply_survives() {
        with_stored(vec![g(4, "up", "fullscreen")], |m| {
            edit(m, Edit::Open(None));
            edit(m, Edit::Confirm);
            // Startup's switch saves at once, writing the whole of what it holds.
            m.tab = Tab::Autostart;
            let _ = m.update(Message::Added(Tab::Autostart));
            let _ = m.update(Message::Changed(0, Field::Command, "waybar".into()));
            let _ = m.update(Message::Commit);
            let _ = m.update(Message::Toggled(Tab::Autostart, 0, false));
            m.tab = Tab::Gestures;
            assert_eq!(on_disk_gestures(), vec![g(4, "up", "fullscreen")], "Startup never wrote the gesture that was only a draft");

            let _ = m.update(Message::ApplyGestures);
            let file = on_disk();
            assert_eq!(file.autostart.programs.len(), 1, "Startup's program is still there");
            assert_eq!(file.autostart.programs[0].command, "waybar");
            assert!(!file.autostart.programs[0].enabled, "as it was last saved");
            assert_eq!(file.gestures.gestures.len(), 2, "and the gesture arrived beside it");
        });
    }

    #[test]
    fn a_value_another_writer_put_in_the_file_is_not_written_over_from_a_stale_copy() {
        with_stored(vec![g(4, "up", "fullscreen")], |m| {
            edit(m, Edit::Open(None));
            edit(m, Edit::Confirm);
            // Something else (Set up's GTK_USE_PORTAL, say) wrote the file, and this
            // page has not been told.
            let mut elsewhere = on_disk();
            elsewhere.environment.variables.push(variable("GTK_USE_PORTAL"));
            hyprforge_session::storage::save(&session_toml(), &elsewhere).unwrap();
            assert!(m.stored.environment.variables.is_empty(), "this page's copy is stale");

            let _ = m.update(Message::ApplyGestures);
            let file = on_disk();
            assert_eq!(file.environment.variables.len(), 1, "what the other writer added stays");
            assert_eq!(file.gestures.gestures.len(), 2);
            let lua = hyprforge_session::apply::generate(&file, &[]);
            assert!(lua.contains("GTK_USE_PORTAL") && lua.contains("hl.gesture"), "and the generated file has both: {lua}");
        });
    }

    #[test]
    fn a_reload_arriving_during_a_write_is_held_until_hyprland_answers() {
        with_stored(vec![g(4, "up", "fullscreen")], |m| {
            edit(m, Edit::Open(None));
            edit(m, Edit::Confirm);
            let _ = m.update(Message::ApplyGestures);
            assert!(m.writing.is_some());
            // Set up adds a variable while the reload is being waited for.
            let mut elsewhere = on_disk();
            elsewhere.environment.variables.push(variable("GTK_USE_PORTAL"));
            hyprforge_session::storage::save(&session_toml(), &elsewhere).unwrap();
            m.reload_store();
            assert!(m.reload_held, "held");
            assert!(m.stored.environment.variables.is_empty(), "and not taken yet");
            assert_eq!(m.gestures.applied(), &vec![g(4, "up", "fullscreen")], "the answer has not come: nothing is applied");

            let _ = m.update(Message::GesturesReloaded(Ok(())));
            assert!(!m.reload_held);
            assert_eq!(m.stored.environment.variables.len(), 1, "read after the answer");
            assert_eq!(m.gestures.applied().len(), 2, "with what was written still applied");
            assert!(m.pending().is_none() && !m.gestures.is_dirty());
        });
    }

    #[test]
    fn a_second_apply_while_one_waits_for_hyprland_starts_nothing() {
        with_stored(vec![], |m| {
            edit(m, Edit::Switch(true));
            assert!(m.update(Message::ApplyGestures).units() > 0);
            assert_eq!(m.update(Message::ApplyGestures).units(), 0, "a second reload would race the first");
        });
    }

    #[test]
    fn a_refused_reload_puts_the_file_back_keeps_the_draft_and_loses_nothing() {
        with_stored(vec![g(4, "up", "fullscreen")], |m| {
            edit(m, Edit::Open(None));
            edit(m, Edit::Confirm);
            let waiting = m.gestures.draft().clone();
            let _ = m.update(Message::ApplyGestures);
            assert_eq!(on_disk_gestures(), waiting, "written for Hyprland to read");
            // Another tab saved while Hyprland was deciding.
            let mut elsewhere = on_disk();
            elsewhere.environment.variables.push(variable("GTK_USE_PORTAL"));
            hyprforge_session::storage::save(&session_toml(), &elsewhere).unwrap();

            let _ = m.update(Message::GesturesReloaded(Err("hl.gesture: no".into())));
            let file = on_disk();
            assert_eq!(file.gestures.gestures, vec![g(4, "up", "fullscreen")], "the refused gesture is not left as what is stored");
            assert_eq!(file.environment.variables.len(), 1, "and what the other tab saved is not undone with it");
            assert_eq!(m.gestures.applied(), &vec![g(4, "up", "fullscreen")]);
            assert_eq!(m.gestures.draft(), &waiting, "the choice is still waiting");
            assert!(m.pending().is_some() && m.applied().is_none(), "Apply can be pressed again; no Undo");
            assert!(page_says(m, NOT_ACCEPTED));
            let _ = m.update(Message::DiscardGestures);
            assert!(!page_says(m, NOT_ACCEPTED), "Discard clears it");
        });
    }

    #[test]
    fn a_file_that_will_not_read_is_never_written_over() {
        with_stored(vec![g(4, "up", "fullscreen")], |m| {
            edit(m, Edit::Open(None));
            edit(m, Edit::Confirm);
            let broken = "gesture = [this is not toml\n";
            std::fs::write(session_toml(), broken).unwrap();

            let task = m.update(Message::ApplyGestures);
            assert_eq!(task.units(), 0, "nothing asked of Hyprland");
            assert_eq!(std::fs::read_to_string(session_toml()).unwrap(), broken, "the file is untouched");
            assert!(m.settings_unreadable() && page_says(m, UNREADABLE));
            assert!(!page_says(m, SWITCH_LABEL) && !page_says(m, "Add a gesture"), "one row and nothing else");
            assert!(m.pending().is_none(), "no bar over an unreadable row");
            assert_eq!(m.gestures.draft().len(), 2, "but what was waiting is kept");

            // Fixed by hand, and read again: the draft is still there, on the new file.
            let mut fixed = Session::default();
            fixed.environment.variables.push(variable("A"));
            fixed.gestures.gestures = vec![g(4, "up", "fullscreen")];
            hyprforge_session::storage::save(&session_toml(), &fixed).unwrap();
            m.reload_store();
            assert!(!m.settings_unreadable() && m.pending().is_some());
            assert_eq!(m.gestures.draft().len(), 2);
        });
    }

    #[test]
    fn a_file_that_will_not_read_at_the_start_is_one_plain_row_and_nothing_can_be_staged() {
        hyprforge_ui::density::init(hyprforge_ui::density::Density::Comfortable);
        crate::modules::with_temp_env(|_| {
            std::fs::create_dir_all(session_toml().parent().unwrap()).unwrap();
            std::fs::write(session_toml(), "gesture = [broken\n").unwrap();
            let (mut m, _) = SessionModule::new();
            m.tab = Tab::Gestures;
            assert!(page_says(&m, UNREADABLE));
            let why = m.store_unreadable.clone().expect("it says why it could not be read");
            let reason = why.lines().next().unwrap_or_default().to_string();
            assert!(reason.contains("session.toml"), "the reason names the file: {reason}");
            assert!(!page_says(&m, &reason), "and no file name in plain words");
            crate::prefs::set_show_config_names(true);
            assert!(page_says(&m, &reason), "only on the config-names line");
            crate::prefs::set_show_config_names(false);
            assert!(m.gesture_search_entries(&Reading::Pending).is_empty(), "and nothing to search for");
            edit(&mut m, Edit::Switch(true));
            assert!(m.pending().is_none() && m.unreadable_in(Tab::Gestures));
        });
    }

    #[test]
    fn without_a_lua_config_it_is_saved_for_later_and_says_so() {
        with_stored(vec![], |m| {
            m.config = HyprConfig::ConfOnly(PathBuf::from("hyprland.conf"));
            edit(m, Edit::Switch(true));
            let task = m.update(Message::ApplyGestures);
            assert!(task.units() > 0, "only the Undo timer: nothing is asked of Hyprland");
            assert_eq!(on_disk_gestures(), vec![the_switch()]);
            assert!(m.pending().is_none());
            let bar = m.applied().expect("saved");
            assert_eq!(bar.summary, SAVED_FOR_LATER);
        });
    }

    #[test]
    fn undo_puts_exactly_the_previous_gestures_back_and_offers_nothing_further() {
        with_stored(vec![the_switch()], |m| {
            edit(m, Edit::Open(None));
            edit(m, Edit::Confirm);
            let _ = m.update(Message::ApplyGestures);
            let _ = m.update(Message::GesturesReloaded(Ok(())));
            let offered = m.applied().expect("Saved, with Undo");
            assert_eq!(offered.summary, "Saved");
            assert!(offered.undo.is_some());
            assert_eq!(on_disk_gestures().len(), 2);

            let task = m.update(Message::Undo);
            assert!(task.units() > 0, "Undo replays the whole write");
            assert_eq!(on_disk_gestures(), vec![the_switch()], "the file has what it had before the Apply");
            assert_eq!(m.update(Message::Undo).units(), 0, "a second press while the first waits starts nothing");
            let _ = m.update(Message::GesturesReloaded(Ok(())));
            assert_eq!(m.gestures.applied(), &vec![the_switch()]);
            assert!(m.applied().is_none() && m.pending().is_none(), "one Undo, not a history");
        });
    }

    #[test]
    fn an_edit_after_apply_or_ten_seconds_withdraws_the_undo() {
        with_stored(vec![], |m| {
            edit(m, Edit::Switch(true));
            let _ = m.update(Message::ApplyGestures);
            let _ = m.update(Message::GesturesReloaded(Ok(())));
            assert!(m.applied().is_some());
            edit(m, Edit::Switch(false));
            assert!(m.applied().is_none(), "the bar is about the edit now");
        });
        with_stored(vec![], |m| {
            edit(m, Edit::Switch(true));
            let _ = m.update(Message::ApplyGestures);
            let _ = m.update(Message::GesturesReloaded(Ok(())));
            let generation = m.gestures.offer().expect("offered").generation;
            let _ = m.update(Message::UndoExpired(generation + 1));
            assert!(m.applied().is_some(), "an older timer withdraws nothing of this one");
            let _ = m.update(Message::UndoExpired(generation));
            assert!(m.applied().is_none());
        });
    }

    // --- what other pages keep -------------------------------------------

    /// Settings-staged step 10 is for this tab only: the other three still save
    /// at once and apply their typed fields together, exactly as before.
    #[test]
    fn the_other_session_pages_still_save_as_they_did() {
        with_stored(vec![g(4, "up", "fullscreen")], |m| {
            // A gesture waits.
            edit(m, Edit::Open(None));
            edit(m, Edit::Confirm);
            m.tab = Tab::Autostart;
            assert!(m.pending().is_none(), "Startup's bar does not count another page's draft");

            // Startup's switch writes at once.
            let _ = m.update(Message::Added(Tab::Autostart));
            let _ = m.update(Message::Toggled(Tab::Autostart, 0, false));
            assert_eq!(on_disk().autostart.programs.len(), 1, "a toggle is a save");
            // Typed fields wait, count, and apply together — Discard-less, as before.
            let _ = m.update(Message::Changed(0, Field::Command, "waybar".into()));
            let bar = m.pending().expect("a typed field waits");
            assert_eq!(bar.summary, "1 pending change");
            assert!(bar.discard.is_none(), "this page has never offered to take them back");
            assert!(matches!(bar.apply, Message::Commit));
            let _ = m.update(Message::Commit);
            assert_eq!(on_disk().autostart.programs[0].command, "waybar");
            assert!(m.applied().is_none(), "no Undo here");
            // None of that wrote the gesture that was only a draft.
            assert_eq!(on_disk_gestures(), vec![g(4, "up", "fullscreen")]);
            assert!(m.has_pending(Tab::Gestures) && !m.has_pending(Tab::Autostart));
            // And Environment and Privacy still add and remove at once.
            let _ = m.update(Message::Added(Tab::Environment));
            let _ = m.update(Message::Removed(Tab::Environment, 0));
            assert!(on_disk().environment.variables.is_empty());
        });
    }

    /// Startup writes the whole of what it holds, and what it holds of the
    /// gestures is what was last applied here — so a save there after an Apply
    /// here does not put the old ones back.
    #[test]
    fn a_save_on_startup_after_an_apply_here_still_writes_the_gestures_just_applied() {
        with_stored(vec![], |m| {
            edit(m, Edit::Switch(true));
            let _ = m.update(Message::ApplyGestures);
            let _ = m.update(Message::GesturesReloaded(Ok(())));
            m.tab = Tab::Autostart;
            let _ = m.update(Message::Added(Tab::Autostart));
            let _ = m.update(Message::Toggled(Tab::Autostart, 0, true));
            assert_eq!(on_disk().autostart.programs.len(), 1);
            assert_eq!(on_disk_gestures(), vec![the_switch()], "the gesture Apply wrote is still there");
        });
    }

    #[test]
    fn the_bar_on_touchpad_gestures_counts_only_gestures() {
        with_stored(vec![], |m| {
            let _ = m.update(Message::Added(Tab::Autostart));
            let _ = m.update(Message::Changed(0, Field::Command, "waybar".into()));
            m.tab = Tab::Gestures;
            assert!(m.pending().is_none(), "a Startup draft is not this page's");
            assert!(!m.has_pending(Tab::Gestures) && m.has_pending(Tab::Autostart));
            edit(m, Edit::Switch(true));
            assert_eq!(m.pending().unwrap().summary, "1 pending change");
        });
    }

    #[test]
    fn the_search_finds_the_switch_by_its_words_and_reports_what_is_applied() {
        with_stored(vec![the_switch()], |m| {
            let entries = m.gesture_search_entries(&Reading::Pending);
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].label, SWITCH_LABEL);
            assert_eq!(entries[0].shown.as_deref(), Some("On"));
            edit(m, Edit::Switch(false));
            assert_eq!(m.gesture_search_entries(&Reading::Pending)[0].shown.as_deref(), Some("On"), "the palette shows what is in effect");
        });
    }

    #[test]
    fn a_closed_dialog_outlines_the_row_it_came_from() {
        with_stored(vec![g(4, "up", "fullscreen")], |m| {
            let now = Instant::now();
            edit(m, Edit::Open(Some(0)));
            edit(m, Edit::Cancel);
            let _ = m.update(Message::Highlight(GestureRow::Closed));
            assert!(reveal::is_outlined(&m.highlight, GestureRow::Gesture(0), now));
            edit(m, Edit::Open(None));
            edit(m, Edit::Confirm);
            let _ = m.update(Message::Highlight(GestureRow::Closed));
            assert!(reveal::is_outlined(&m.highlight, GestureRow::Gesture(1), now), "the one it added");
            edit(m, Edit::Open(Some(0)));
            edit(m, Edit::Remove);
            let _ = m.update(Message::Highlight(GestureRow::Closed));
            assert!(reveal::is_outlined(&m.highlight, GestureRow::Add, now), "the row it was is gone, so the one beside it");
        });
    }

    // --- review round: the write, the count, the switch, the value ------------

    /// A save on another list writes the whole of what `stored` holds. While an
    /// Apply waits for Hyprland `stored` has to hold the gestures being applied, or
    /// that save writes the old ones back over them and "Saved" is said of a file
    /// that no longer has them.
    #[test]
    fn a_startup_save_while_an_apply_waits_for_hyprland_keeps_the_gestures_being_applied() {
        with_stored(vec![g(4, "up", "fullscreen")], |m| {
            edit(m, Edit::Open(None));
            edit(m, Edit::Confirm);
            let waiting = m.gestures.draft().clone();
            let _ = m.update(Message::ApplyGestures);
            assert!(m.writing.is_some());
            m.tab = Tab::Autostart;
            let _ = m.update(Message::Added(Tab::Autostart));
            let _ = m.update(Message::Toggled(Tab::Autostart, 0, false));
            assert_eq!(on_disk().autostart.programs.len(), 1, "Startup saved");
            assert_eq!(on_disk_gestures(), waiting, "and did not put the old gestures back");
            m.tab = Tab::Gestures;
            let _ = m.update(Message::GesturesReloaded(Ok(())));
            assert_eq!(on_disk_gestures(), waiting, "so \"Saved\" is true");
            assert_eq!(m.gestures.applied(), &waiting);
            assert!(m.pending().is_none());
        });
    }

    #[test]
    fn a_startup_save_while_an_undo_waits_for_hyprland_keeps_the_gestures_being_restored() {
        with_stored(vec![the_switch()], |m| {
            edit(m, Edit::Open(None));
            edit(m, Edit::Confirm);
            let _ = m.update(Message::ApplyGestures);
            let _ = m.update(Message::GesturesReloaded(Ok(())));
            assert!(m.update(Message::Undo).units() > 0);
            m.tab = Tab::Autostart;
            let _ = m.update(Message::Added(Tab::Autostart));
            let _ = m.update(Message::Toggled(Tab::Autostart, 0, false));
            assert_eq!(on_disk_gestures(), vec![the_switch()], "the Undo's list stays, not the one it undoes");
            m.tab = Tab::Gestures;
            let _ = m.update(Message::GesturesReloaded(Ok(())));
            assert_eq!(on_disk_gestures(), vec![the_switch()]);
            assert_eq!(on_disk().autostart.programs.len(), 1);
        });
    }

    #[test]
    fn a_startup_save_while_hyprland_decides_survives_a_refusal_which_puts_back_only_the_gestures() {
        with_stored(vec![g(4, "up", "fullscreen")], |m| {
            edit(m, Edit::Open(None));
            edit(m, Edit::Confirm);
            let waiting = m.gestures.draft().clone();
            let _ = m.update(Message::ApplyGestures);
            m.tab = Tab::Autostart;
            let _ = m.update(Message::Added(Tab::Autostart));
            let _ = m.update(Message::Toggled(Tab::Autostart, 0, false));
            m.tab = Tab::Gestures;
            let _ = m.update(Message::GesturesReloaded(Err("no".into())));
            assert_eq!(on_disk_gestures(), vec![g(4, "up", "fullscreen")], "the refused gesture is gone from the file");
            assert_eq!(on_disk().autostart.programs.len(), 1, "and Startup's change is kept");
            assert_eq!(m.gestures.draft(), &waiting, "the choice still waits");
            // A save on Startup now must not bring the refused gesture back either.
            m.tab = Tab::Autostart;
            let _ = m.update(Message::Toggled(Tab::Autostart, 0, true));
            assert_eq!(on_disk_gestures(), vec![g(4, "up", "fullscreen")]);
        });
    }

    #[test]
    fn removing_a_gesture_and_adding_the_same_one_back_leaves_nothing_waiting() {
        let (a, b, c) = (g(4, "up", "fullscreen"), g(4, "down", "close"), g(5, "left", "move"));
        with_stored(vec![a.clone(), b.clone()], |m| {
            edit(m, Edit::Open(Some(0)));
            edit(m, Edit::Remove);
            assert_eq!(m.gestures.draft(), &vec![b.clone()]);
            edit(m, Edit::Open(None));
            edit(m, Edit::Fingers(4));
            edit(m, Edit::Movement("up".into()));
            edit(m, Edit::Does("fullscreen".into()));
            edit(m, Edit::Confirm);
            assert_eq!(m.gestures.draft(), &vec![a.clone(), b.clone()], "back where it was");
            assert!(m.pending().is_none(), "there and back");
        });
        // Taken away and brought back in another order is still no change, and the
        // bar is never drawn over a count of nothing.
        with_stored(vec![a.clone(), b.clone(), c.clone()], |m| {
            let never_zero = |m: &SessionModule| {
                if let Some(bar) = m.pending() {
                    assert_ne!(bar.summary, hyprforge_ui::widgets::pending_label(0), "a bar over no change");
                }
            };
            for at in [0, 0] {
                edit(m, Edit::Open(Some(at)));
                edit(m, Edit::Remove);
                never_zero(m);
            }
            for (fingers, direction, action) in [(4, "down", "close"), (4, "up", "fullscreen")] {
                edit(m, Edit::Open(None));
                edit(m, Edit::Fingers(fingers));
                edit(m, Edit::Movement(direction.into()));
                edit(m, Edit::Does(action.into()));
                edit(m, Edit::Confirm);
                never_zero(m);
            }
            assert!(m.pending().is_none(), "the same three gestures: {:?}", m.gestures.draft());
        });
    }

    #[test]
    fn a_value_that_is_not_a_number_cannot_be_added_to_a_zoom_and_says_so() {
        with_stored(vec![], |m| {
            edit(m, Edit::Open(None));
            edit(m, Edit::Does("cursor_zoom".into()));
            edit(m, Edit::Argument(Typed("abc".into())));
            assert!(card_says(m, NEEDS_NUMBER), "said on the value's own row");
            assert!(!can_press_the_verb(m), "so Enter does nothing");
            edit(m, Edit::Confirm);
            assert!(m.dialog_open() && m.pending().is_none(), "and nothing reaches the draft");
            edit(m, Edit::Argument(Typed("2".into())));
            assert!(!card_says(m, NEEDS_NUMBER) && can_press_the_verb(m));
            // A workspace's name is not checked for being a number.
            edit(m, Edit::Does("special".into()));
            edit(m, Edit::Argument(Typed("abc".into())));
            assert!(can_press_the_verb(m));
        });
    }

    #[test]
    fn a_value_field_is_asked_for_when_needed_or_set_and_an_optional_empty_one_is_not() {
        with_stored(vec![gesture_with_argument("maximize")], |m| {
            edit(m, Edit::Open(None));
            edit(m, Edit::Does("fullscreen".into()));
            assert!(!card_says(m, "Mode"), "an optional value that is empty is not asked for");
            crate::prefs::set_show_config_names(true);
            assert!(card_says(m, "Mode"), "unless config names are shown");
            crate::prefs::set_show_config_names(false);
            edit(m, Edit::Cancel);
            edit(m, Edit::Open(Some(0)));
            assert!(card_says(m, "Mode"), "or it is already set");
        });
    }

    fn gesture_with_argument(argument: &str) -> gestures::Gesture {
        gestures::Gesture { argument: argument.into(), ..g(4, "up", "fullscreen") }
    }

    /// A Set up job finishing rewrites `session.toml` and the page reads it anew.
    #[test]
    fn an_add_dialog_survives_the_file_being_read_anew_and_an_edit_dialog_only_while_its_gesture_does() {
        let (a, b) = (g(4, "up", "fullscreen"), g(4, "down", "close"));
        let other_writer = |gestures: Vec<gestures::Gesture>| {
            let mut elsewhere = on_disk();
            elsewhere.gestures.gestures = gestures;
            elsewhere.environment.variables.push(variable("GTK_USE_PORTAL"));
            hyprforge_session::storage::save(&session_toml(), &elsewhere).unwrap();
        };
        with_stored(vec![a.clone(), b.clone()], |m| {
            edit(m, Edit::Open(None));
            edit(m, Edit::Does("special".into()));
            edit(m, Edit::Argument(Typed("magic".into())));
            other_writer(vec![a.clone(), b.clone()]);
            m.reload_store();
            assert!(m.dialog_open(), "an Add is not dropped");
            assert_eq!(m.form.as_ref().unwrap().gesture.argument, "magic", "with what was typed");
        });
        with_stored(vec![a.clone(), b.clone()], |m| {
            edit(m, Edit::Open(Some(1)));
            edit(m, Edit::Fingers(5));
            // Something is put before it in the file: the gesture is still there, further down.
            other_writer(vec![g(5, "left", "move"), a.clone(), b.clone()]);
            m.reload_store();
            assert!(m.dialog_open(), "its gesture is still there unchanged");
            assert_eq!(m.form.as_ref().unwrap().editing, Some(2), "found again where it moved to");
            assert_eq!(m.form.as_ref().unwrap().gesture.fingers, 5, "with what was changed in it");
            edit(m, Edit::Confirm);
            assert_eq!(m.gestures.draft()[2], gestures::Gesture { fingers: 5, ..b.clone() }, "and saved in the right place");
        });
        for rewritten in [vec![a.clone()], vec![a.clone(), gestures::Gesture { action: "move".into(), ..b.clone() }]] {
            with_stored(vec![a.clone(), b.clone()], |m| {
                edit(m, Edit::Open(Some(1)));
                other_writer(rewritten.clone());
                m.reload_store();
                assert!(!m.dialog_open(), "its gesture is gone or was changed under it: {rewritten:?}");
            });
        }
    }

    /// The gestures a config could not be read for are this page's warning. They
    /// were also said, with full paths, on Startup, Environment variables and
    /// Privacy, which have no use for them.
    #[test]
    fn startup_and_the_other_lists_say_nothing_of_gestures_the_config_could_not_be_read_for() {
        with_stored(vec![], |m| {
            m.tab = Tab::Autostart;
            let before = m.error.clone();
            let call = hyprforge_lua_import::RecordedCall {
                kind: "gesture".into(),
                source_path: hyprforge_core::paths::hypr_config_dir().join("hyprland.lua"),
                line: Some(1),
                args: vec![serde_json::json!({ "fingers": 3 })],
            };
            let failures = vec![(PathBuf::from("/home/x/.config/hypr/gestures.lua"), "unexpected symbol".into())];
            let _ = m.update(Message::Evaluated(hyprforge_lua_import::ImportResult { calls: vec![call], failures }));
            assert_eq!(m.error, before, "nothing is said on the other lists");
            for tab in [Tab::Autostart, Tab::Environment, Tab::Permissions] {
                m.tab = tab;
                assert!(!says(m.view(FontScale::default()), "Something went wrong"), "{tab:?}");
            }
            m.tab = Tab::Gestures;
            assert!(page_says(m, CONFIG_UNREAD), "it is said here, once, in this page's own row");
        });
    }

    #[test]
    fn a_hand_written_repeat_says_the_pages_own_words_and_not_the_librarys_sentence() {
        with_stored(vec![g(4, "up", "fullscreen"), g(4, "up", "close")], |m| {
            let library = m.problems(Tab::Gestures).into_iter().next().expect("the library flags the repeat").1;
            assert!(library.contains("already taken"));
            assert!(page_says(m, REPEAT));
            assert!(!page_says(m, &library));
        });
    }

    /// A row that opens something is pressable all along it, and says so with the
    /// library's chevron.
    #[test]
    fn pressing_anywhere_along_a_gesture_row_opens_its_dialog() {
        with_stored(vec![g(4, "up", "fullscreen"), g(4, "down", "close")], |m| {
            hyprforge_ui::density::init(hyprforge_ui::density::Density::Comfortable);
            let mut sim = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1000.0, 800.0), page(m));
            let label = sim.find("Four fingers, swipe down").expect("the row").bounds();
            for x in [label.x, 900.0] {
                crate::modules::testing::press_at(&mut sim, iced::Point::new(x, label.center_y()));
            }
            let sent: Vec<Message> = sim.into_messages().collect();
            let opens: Vec<_> = sent.iter().filter(|m| matches!(m, Message::Gesture(Edit::Open(Some(1))))).collect();
            assert_eq!(opens.len(), 2, "{sent:?}");
        });
    }
}
