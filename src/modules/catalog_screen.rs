//! One screen for any catalogue of `hl.config` settings.
//!
//! Input and System are the same screen with different catalogues, so
//! this is that screen once. Everything specific to a module — which
//! options exist, where its files live, what extra pickers it offers —
//! comes from a [`Catalogued`] implementation.
//!
//! The screen is generated from the catalogue rather than hand-laid-out:
//! the catalogue already knows every option's type, range and accepted
//! values, and a hand-written form would be a second, drifting copy of
//! all three. Adding an option means adding a catalogue entry and
//! nothing else.
//!
//! The central idea shows up directly in the UI: a setting is either
//! **owned** — Hyprforge writes it, and it wins — or absent, in which
//! case Hyprland's default or the user's own config decides. Every row
//! can be handed back with its Reset button, which is not the same as
//! setting it to the default value: one stops mentioning the key, the
//! other writes it.

use hyprforge_core::lua_setup;
use hyprforge_ui::theme::{spacing, FontScale};
use hyprforge_ui::widgets::{
    meta_text, primary_button, scaled_text, secondary_button, section, text_field,
};
use super::setting_rows::{self, DynChoice, RowContext};
use crate::modules::setup_notice::setup_notice;
use crate::module::SettingsModule;
use hyprforge_core::hlconfig::Catalog;
use hyprforge_core::hlconfig::Setting;
use hyprforge_core::lua_setup::{Placement, SetupError};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use super::reveal::{self, Highlighted};
use crate::places::Page;
use crate::staged::{Staged, UNDO_WINDOW};
use crate::states::Reading;
use hyprforge_core::hlconfig::import::{Discovered, Live};
use hyprforge_core::hlconfig::{Invalid, Settings, Value};
use hyprforge_input::devices::Plugged;
use hyprforge_core::lua_setup::{HyprConfig, SetupPlan};
use hyprforge_ui::density::ControlWidth;
use iced::widget::{checkbox, column, container, row};
use iced::{Element, Length, Task};
use std::collections::BTreeMap;

/// Parses every pending draft into `settings`, reporting which ones
/// could not be parsed.
///
/// All-or-nothing per field: a field that does not parse keeps its
/// draft and its error, and the ones that do parse are still applied,
/// so one typo does not discard everything else that was typed.
///
/// A free function over the pieces rather than a method, because the
/// Appearance screen does exactly this over a `Settings` that lives
/// inside its own store rather than directly on the screen — it had a
/// line-for-line copy of it, differing only in where the settings were
/// reached and how the catalogue was named.
///
/// Returns whether anything was applied, which is what tells a caller
/// whether there is something to save.
pub(crate) fn apply_drafts(
    settings: &mut Settings,
    catalog: &'static Catalog,
    drafts: &mut BTreeMap<&'static str, String>,
    draft_errors: &mut BTreeMap<&'static str, String>,
) -> bool {
    draft_errors.clear();
    let pending: Vec<(&'static str, String)> = drafts.iter().map(|(k, v)| (*k, v.clone())).collect();
    let mut applied = false;
    for (key, raw) in pending {
        let Some(setting) = catalog.get(key) else {
            continue;
        };
        match setting_rows::parse_for(&setting.kind, &raw) {
            Ok(value) => {
                let problems = Settings::from_one(key, value.clone()).validate(catalog);
                if let Some(problem) = problems.first() {
                    draft_errors.insert(key, problem.problem.clone());
                } else {
                    settings.set(key, value);
                    drafts.remove(key);
                    applied = true;
                }
            }
            Err(problem) => {
                draft_errors.insert(key, problem);
            }
        }
    }
    applied
}

/// Whether a setting should be shown for the text in the filter box, so
/// a screen with fifty-odd options is still navigable.
///
/// Matches the label, the key and the help text: someone looking for
/// "natural scroll" and someone looking for `kb_options` both find what
/// they mean.
pub(crate) fn matches_filter(filter: &str, setting: &Setting) -> bool {
    let q = filter.trim().to_lowercase();
    q.is_empty()
        || setting.label.to_lowercase().contains(&q)
        || setting.key.to_lowercase().contains(&q)
        || setting.help.to_lowercase().contains(&q)
}

/// Everything a catalogue-backed screen needs that isn't the screen.
pub trait Catalogued: 'static {
    /// Named in error and status messages: "your {SUBJECT} couldn't be
    /// read".
    const SUBJECT: &'static str;
    /// The file the user edits by hand, for the message above.
    const STORE: &'static str;

    fn catalog() -> &'static Catalog;
    fn require_line() -> &'static str;
    fn placement() -> Placement;
    fn toml_path() -> PathBuf;
    fn lua_path() -> PathBuf;
    fn generate(settings: &Settings) -> String;
    fn apply(lua_path: &Path, settings: &Settings) -> Result<(), String>;
    fn install(hyprland_lua: &Path) -> Result<SetupPlan, SetupError>;

    /// Keys this catalogue stores but another page draws: left off this
    /// screen's list and its search, so a setting has one place. Their
    /// changes are still this screen's to write (see
    /// [`Message::ApplyKeys`]). None by default.
    fn elsewhere() -> &'static [&'static str] {
        &[]
    }

    /// Pickers built from what's installed on this machine — keyboard
    /// layouts, connected monitors. Rebuilt whenever the live values or
    /// the stored settings change, because some depend on both (the
    /// variants offered depend on the chosen layout).
    ///
    /// Empty by default: a catalogue with nothing discoverable gets text
    /// fields, which is the right answer rather than an empty dropdown.
    fn choices(
        _settings: &Settings,
        _live: &BTreeMap<&'static str, Live>,
        _installed: &Installed,
    ) -> BTreeMap<&'static str, Vec<DynChoice>> {
        BTreeMap::new()
    }

    /// Anything scanned once at startup and handed to [`Self::choices`].
    fn discover() -> Installed {
        Installed::default()
    }

    /// Whether this catalogue's rows depend on what is plugged in, so the
    /// page reads the device list each time it is opened.
    const READS_DEVICES: bool = false;

    /// Whether a slider shows no number beside it (see
    /// [`RowContext::plain_sliders`]).
    const PLAIN_SLIDERS: bool = false;
}

/// What a module's [`Catalogued::discover`] found. Named `Installed` to
/// leave `Discovered` to `hlconfig::import`, which uses it for import
/// candidates.
#[derive(Debug, Clone, Default)]
pub struct Installed {
    pub xkb: hyprforge_input::xkb::Catalogue,
    pub monitors: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum Message {
    /// A control whose value is complete the moment it changes — a switch
    /// or a dropdown. Held in the page's draft until Apply: nothing is
    /// written when a control is touched.
    Set(&'static str, Value),
    /// A character typed into a text or number field, or a slider being
    /// dragged. Held as text until it parses: applying per keystroke would
    /// reload Hyprland once per character.
    DraftChanged(&'static str, String),
    /// Enter in a field, or a slider let go: what was typed moves into the
    /// draft if it parses. Writes nothing.
    ParseDrafts,
    /// The Apply button: what was typed moves into the draft, and the draft
    /// is written.
    ApplyDrafts,
    DiscardDrafts,
    /// Apply for a page that draws some of this catalogue's keys among
    /// another module's rows (Sharing draws `misc:screencopy_force_8b`):
    /// writes what is stored with only these keys' changes, and leaves any
    /// other change waiting for its own page's Apply.
    ApplyKeys(&'static [&'static str]),
    /// Discard for the same page: takes back only these keys' changes.
    DiscardKeys(&'static [&'static str]),
    /// Stop writing this key at all, giving it back to Hyprland and the
    /// user's own config. Held until Apply, like any other change.
    Reset(&'static str),
    /// The bar's Undo, after an Apply.
    Undo,
    /// The window for the Apply numbered so has passed.
    UndoExpired(u64),
    /// The page is on screen (`true`) or has been left: what is plugged in
    /// is read each time it opens.
    Viewing(bool),
    /// What is plugged in, or why it could not be read.
    PluggedRead(Result<Plugged, String>),
    /// A link row: the shell opens the page.
    Open(Page),
    /// Outline the row of this key for a moment — a search result opened it.
    Highlight(&'static str),
    HighlightEnded(std::time::Instant),
    FilterChanged(String),
    /// Open or close a group's **More** — its rarely changed settings.
    MoreToggled(&'static str),
    ImportOpen,
    /// The user's own config, evaluated. Import reads the config file, not
    /// the running compositor — see `hyprforge_input::import` for why.
    ImportEvaluated(hyprforge_lua_import::ImportResult),
    ImportToggle(usize),
    ImportConfirm,
    ImportCancel,
    /// One of the keyboard rows (Input's): layouts, the Add a layout picker, the
    /// three option rows. Another catalogue never sends it.
    Keyboard(super::kb_layouts::Edit),
    /// The compositor's current value for every option, read once on open.
    LiveLoaded(Vec<Live>),
    /// Everything a picker on this screen is built from, scanned once.
    ChoicesLoaded(Installed),
    Reloaded(Result<(), String>),
}

/// An import run, from click to review.
pub enum ImportState {
    /// The user's config is being evaluated.
    Running,
    Ready(Vec<Candidate>),
}

pub struct Candidate {
    pub found: Discovered,
    pub selected: bool,
}

/// Why an Apply did not take, for the one row a composed page draws at its top.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Failure {
    /// The file could not be written, or would not be written over.
    Unsaved(String),
    /// Written, and Hyprland would not take it: the file has been put back.
    Refused(String),
    /// Written, Hyprland would not take it, **and the previous settings could
    /// not be written back**: the file holds what was refused, and the page
    /// says that is what is stored, because it is.
    Unrestored(String),
}

/// Copies what `draft` changed from `old` into `new`, key by key: a key the
/// draft set, a key the draft let go of. What the page's person changed,
/// laid over a file that something else has since written.
pub(crate) fn replay_settings(old: &Settings, draft: &Settings, new: &mut Settings) {
    let keys: std::collections::BTreeSet<&String> = old.values.keys().chain(draft.values.keys()).collect();
    for key in keys {
        if old.values.get(key) != draft.values.get(key) {
            match draft.values.get(key) {
                Some(value) => {
                    new.values.insert(key.clone(), value.clone());
                }
                None => {
                    new.values.remove(key);
                }
            }
        }
    }
}

pub struct CatalogScreen<M: Catalogued> {
    /// What the page shows (`draft`) against what was last written
    /// (`applied`). Nothing is written when a control is touched: Apply
    /// writes the draft, and only a write that succeeds moves it into
    /// `applied`.
    pub(crate) staged: Staged<Settings>,
    /// In-progress text for the fields that can't be committed per
    /// keystroke. Keyed by catalog key; absent means "showing the stored
    /// value". A layer above `staged`: it parses into the draft.
    pub(crate) drafts: BTreeMap<&'static str, String>,
    /// Per-key reason the draft can't be applied, so a bad number is
    /// reported next to the field that holds it rather than as one vague
    /// banner at the top.
    pub(crate) draft_errors: BTreeMap<&'static str, String>,
    pub(crate) filter: String,
    /// Groups whose **More** is open, by category key.
    pub(crate) more_open: std::collections::BTreeSet<&'static str>,
    pub(crate) config: HyprConfig,
    pub(crate) setup_plan: SetupPlan,
    pub(crate) error: Option<String>,
    pub(crate) status: Option<String>,
    /// Why the stored settings couldn't be read, if they couldn't. While
    /// set, the module refuses to write anything — an unreadable store is
    /// not an empty one, and saving over it would destroy what's there.
    pub(crate) store_unreadable: Option<String>,
    /// Stored values the catalog rejects, from a hand-edited file. Shown
    /// rather than dropped: they're skipped by codegen, so without this the
    /// user would see a setting in their TOML quietly doing nothing.
    pub(crate) invalid: Vec<Invalid>,
    pub(crate) import_review: Option<ImportState>,
    /// What Hyprland currently has for each option, and whether the user's
    /// own config is what put it there.
    ///
    /// Without this a row for an unowned key falls back to the *catalog*
    /// default, which is a different number from what's running whenever
    /// the user's config sets it — the screen would show `numlock` off
    /// while it's on. Empty until the read returns, and if it fails the
    /// rows fall back to the catalog default and say so.
    pub(crate) live: BTreeMap<&'static str, Live>,
    /// Discovered options per setting. Empty until the scan returns, and
    /// a setting with no entry falls back to a text field — a field that
    /// can't be edited because a scan failed is worse than one that has
    /// to be typed.
    pub(crate) choices: BTreeMap<&'static str, Vec<DynChoice>>,
    /// Kept so pickers can be rebuilt when the settings change — the
    /// variant list depends on the chosen layout.
    pub(crate) installed: Installed,
    /// What is plugged in. `Silent` is "could not tell", and hides nothing.
    pub(crate) plugged: Reading<Plugged>,
    /// A page of this module is on screen.
    pub(crate) viewing: bool,
    /// The XKB rules have been scanned, so an empty list is an answer — "the
    /// rules could not be read" — and not "not yet".
    pub(crate) xkb_scanned: bool,
    /// The Add a layout dialog, while it is open.
    pub(crate) layout_picker: Option<super::kb_layouts::LayoutPicker>,
    /// The Other layouts dialog, while it is open: what the layout keys'
    /// draft held when it opened, for its Cancel to put back.
    pub(crate) layouts_dialog: Option<super::kb_layouts::LayoutsSnapshot>,
    /// The row a search result just opened on.
    pub(crate) highlight: Option<Highlighted<&'static str>>,
    /// An Apply that has been written to the file and is waiting to hear
    /// whether Hyprland took it. While it is, a second Apply or Undo does
    /// nothing: a second reload would race the first.
    writing: Option<Settings>,
    /// The store changed while a write was waiting to be heard back. Taking it
    /// then would be undone by the answer (`applied_ok(written)` puts `applied`
    /// back to what was written, without the outside write), so it waits for
    /// the answer and is read after it.
    reload_held: bool,
    /// What the last Apply that did not take said.
    pub(crate) failure: Option<Failure>,
    /// What the bar says after a successful Apply.
    saved_words: &'static str,
    module: PhantomData<M>,
}

/// What the bar says after an Apply that reached Hyprland.
pub(crate) const SAVED: &str = "Saved";
/// …and after one that could only be written, because Hyprland setup is not
/// finished: the file is right and nothing is running it yet.
pub(crate) const SAVED_FOR_LATER: &str = "Saved. Hyprland won't use it until setup is finished";
/// An Apply the file refused.
pub(crate) const NOT_SAVED: &str = "Couldn't save your keyboard and mouse settings";
/// An Apply Hyprland refused.
pub(crate) const NOT_ACCEPTED: &str = "Hyprland didn't accept these settings";
/// An Apply Hyprland refused, whose undoing the file refused too.
pub(crate) const NOT_PUT_BACK: &str = "Couldn't put your previous settings back";

impl<M: Catalogued> CatalogScreen<M> {
    /// What the page shows: the draft.
    #[cfg(test)]
    pub(crate) fn settings(&self) -> &Settings {
        self.staged.draft()
    }

    /// Reads the store again, after something other than this page wrote
    /// it — Set up's lock-restore item writes `system.toml`.
    ///
    /// The file as read becomes what is stored, and what the page has
    /// changed is **replayed on top** ([`Staged::rebase`]), so the page's next
    /// Apply writes the other writer's keys as well as its own.
    ///
    /// **Held while a write waits for Hyprland's answer**, and read after it:
    /// the answer would otherwise put `applied` back to what was written,
    /// without the outside key, and a later Discard and Apply would write the
    /// file without it.
    ///
    /// A file that now will not read is the unreadable page and nothing can be
    /// written over it. What was waiting is **kept**, hidden — the bar does not
    /// sit over the unreadable row (`has_changes`), nor an Undo offer — and
    /// comes back, rebased on the file, when it reads again.
    ///
    /// step 15: a key written outside *and* changed in the draft goes with the
    /// draft (`replay_settings`): the person's own change wins silently.
    /// `settings-staged.md` step 15 has Set up refuse to apply over a page with
    /// changes waiting, and name it, which makes that case rare; until it lands
    /// the draft is the later choice.
    pub fn reload_store(&mut self) {
        if self.writing.is_some() {
            self.reload_held = true;
            return;
        }
        match hyprforge_core::hlconfig::storage::load(&M::toml_path()) {
            Ok(settings) => {
                self.invalid = settings.validate(M::catalog());
                self.store_unreadable = None;
                self.staged.rebase(settings, replay_settings);
            }
            Err(e) => {
                self.invalid = Vec::new();
                self.store_unreadable = Some(e.to_string());
                self.staged.withdraw_offer();
            }
        }
    }

    pub fn new() -> (Self, Task<Message>) {
        // A failure here must never look like "you've configured nothing":
        // that reading is what turns one bad parse into a wiped store on
        // the next save.
        let (settings, store_unreadable) =
            match hyprforge_core::hlconfig::storage::load(&M::toml_path()) {
                Ok(settings) => (settings, None),
                Err(e) => (Settings::default(), Some(e.to_string())),
            };
        let invalid = settings.validate(M::catalog());
        let setup = lua_setup::bootstrap(
            &hyprforge_core::paths::hypr_config_dir(),
            &hyprforge_core::paths::hyprland_lua_path(),
            lua_setup::ModuleSetup {
                require_line: M::require_line(),
                placement: M::placement(),
                generated: (
                    M::lua_path(),
                    M::generate(&Settings::default()),
                ),
            },
        );
        (
            CatalogScreen::<M> {
                staged: Staged::new(settings),
                drafts: BTreeMap::new(),
                draft_errors: BTreeMap::new(),
                filter: String::new(),
                more_open: std::collections::BTreeSet::new(),
                config: setup.config,
                setup_plan: setup.plan,
                error: setup.error,
                status: None,
                store_unreadable,
                invalid,
                import_review: None,
                live: BTreeMap::new(),
                choices: BTreeMap::new(),
                installed: Installed::default(),
                plugged: Reading::Pending,
                viewing: false,
                xkb_scanned: false,
                layout_picker: None,
                layouts_dialog: None,
                highlight: None,
                writing: None,
                reload_held: false,
                failure: None,
                saved_words: SAVED,
                module: PhantomData,
            },
            // Read what's actually running, so unowned rows show the truth
            // rather than the catalog default. A failure is silent by
            // design: the rows still render, they just can't claim to know
            // what's live.
            Task::batch([
                Task::perform(read_live::<M>(), Message::LiveLoaded),
                Task::perform(read_choices::<M>(), Message::ChoicesLoaded),
                // Once at startup too, so a search before either page is
                // opened does not offer a touchpad's rows on a machine with
                // none. Opening a page asks again.
                if M::READS_DEVICES {
                    Task::perform(read_plugged(), Message::PluggedRead)
                } else {
                    Task::none()
                },
            ]),
        )
    }

    /// Writes the canonical TOML. Nothing irreversible may run unless this
    /// returned `Ok` — the ordering rule that exists because doing it the
    /// other way round cost a real user 37 hand-written binds.
    fn persist(&mut self, settings: &Settings) -> Result<(), String> {
        if let Some(reason) = &self.store_unreadable {
            let message = format!(
                "Not saving — your {} couldn't be read, and overwriting it would \
                 lose whatever is in it. ({reason})",
                M::STORE
            );
            self.error = Some(message.clone());
            return Err(message);
        }
        hyprforge_core::hlconfig::storage::save(&M::toml_path(), settings).map_err(|e| {
            self.error = Some(e.to_string());
            e.to_string()
        })
    }

    /// Writes `settings` and asks Hyprland to take them: the whole of Apply
    /// and of Undo, which differ only in which settings they pass.
    ///
    /// Nothing counts as applied until Hyprland has answered
    /// ([`Message::Reloaded`]), and a refusal puts the stored file back, so
    /// what `staged.applied()` says is what is on disk and what is running.
    fn write(&mut self, settings: Settings) -> Task<Message> {
        if self.writing.is_some() {
            return Task::none();
        }
        if let Err(why) = self.persist(&settings) {
            self.staged.applied_err();
            self.failure = Some(Failure::Unsaved(why));
            return Task::none();
        }
        self.invalid = settings.validate(M::catalog());
        // Without a Lua config there's nothing to source the generated file
        // from, so reloading would be a no-op dressed up as success. The
        // TOML is still saved, and takes effect once setup is resolved.
        if !matches!(self.config, HyprConfig::Lua(_)) {
            self.error = None;
            self.failure = None;
            self.saved_words = SAVED_FOR_LATER;
            let generation = self.staged.applied_ok(settings, None);
            return undo_expires(generation);
        }
        // The require line is installed automatically on open; this only
        // retries if that attempt failed.
        if self.setup_plan != SetupPlan::AlreadyPresent {
            match M::install(&hyprforge_core::paths::hyprland_lua_path()) {
                Ok(plan) => self.setup_plan = plan,
                Err(e) => {
                    self.error = Some(e.to_string());
                    self.take_back(settings, Failure::Refused(e.to_string()));
                    return Task::none();
                }
            }
        }
        self.writing = Some(settings.clone());
        Task::perform(regenerate_and_reload::<M>(settings), Message::Reloaded)
    }

    /// What follows Hyprland refusing `written`: the settings from before the
    /// Apply are written back over the file, so a refused value is not re-read
    /// as the stored state at the next start, and `said` is the row.
    ///
    /// The file is **read first**. Unreadable now (something else made it so
    /// while the write waited) it is not written over: the unreadable row
    /// says so. Readable, only this Apply's own change is undone in it, so an
    /// outside key written meanwhile stays. And when the write back itself
    /// fails, the file is read again and believed: unreadable is the
    /// unreadable row; readable is what is stored, with the settings from
    /// before the Apply left as the waiting draft — Apply is the way to put
    /// them back.
    fn take_back(&mut self, written: Settings, said: Failure) {
        let path = M::toml_path();
        let before = self.staged.applied().clone();
        let on_disk = match hyprforge_core::hlconfig::storage::load(&path) {
            Ok(on_disk) => on_disk,
            Err(e) => {
                self.staged.applied_err();
                self.store_unreadable = Some(e.to_string());
                self.staged.withdraw_offer();
                self.failure = Some(said);
                return;
            }
        };
        let mut restore = on_disk;
        replay_settings(&written, &before, &mut restore);
        match hyprforge_core::hlconfig::storage::save(&path, &restore) {
            Ok(()) => {
                self.staged.applied_err();
                if restore != before {
                    self.staged.rebase(restore, replay_settings);
                }
                self.failure = Some(said);
            }
            Err(e) => {
                // Said by variant, never with a value: nothing typed is logged.
                tracing::warn!(error = %e, "could not put the previous settings back after a refused apply");
                self.failure = Some(Failure::Unrestored(e.to_string()));
                match hyprforge_core::hlconfig::storage::load(&path) {
                    Ok(file) => {
                        // What is there is what is stored; what the person had
                        // before the Apply is what waits.
                        let mut back = file.clone();
                        replay_settings(&written, &before, &mut back);
                        self.invalid = file.validate(M::catalog());
                        self.store_unreadable = None;
                        self.staged.rebase(file, |_, _, new| *new = back);
                    }
                    Err(e) => {
                        self.staged.applied_err();
                        self.store_unreadable = Some(e.to_string());
                        self.staged.withdraw_offer();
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

    /// Moves what was typed into the draft, where it parses, and says which
    /// fields did not. Returns whether any did.
    pub(crate) fn parse_drafts(&mut self) -> bool {
        if self.drafts.is_empty() {
            self.draft_errors.clear();
            return false;
        }
        let (drafts, errors) = (&mut self.drafts, &mut self.draft_errors);
        let mut moved = false;
        self.staged.edit(|settings| moved = apply_drafts(settings, M::catalog(), drafts, errors));
        moved
    }

    /// Whether anything on this page differs from what is stored: a changed
    /// setting, or text typed and not yet taken.
    fn has_changes(&self) -> bool {
        // Not over an unreadable file: its row says what is wrong, and nothing
        // can be applied. What was waiting is kept for when it reads again.
        self.store_unreadable.is_none() && (self.staged.is_dirty() || !self.drafts.is_empty())
    }

    /// Whether a key waiting to be applied — a staged difference or typed text —
    /// satisfies `is`: which page a change is on, for the dot on a link.
    pub(crate) fn any_change_where(&self, is: impl Fn(&str) -> bool) -> bool {
        self.has_changes() && self.changes().iter().any(|(key, _)| is(key))
    }

    /// How many changes this page's own bar counts: every one but those of
    /// the keys another page draws ([`Catalogued::elsewhere`]).
    pub(crate) fn own_change_count(&self) -> usize {
        if !self.has_changes() {
            return 0;
        }
        let changes: Vec<(String, String)> =
            self.changes().into_iter().filter(|(key, _)| !M::elsewhere().contains(&key.as_str())).collect();
        Self::count(&changes)
    }

    /// How many of `keys` would change on Apply: for a page that draws them
    /// among another module's rows and counts them in its own bar.
    pub(crate) fn changes_in(&self, keys: &[&str]) -> usize {
        if !self.has_changes() {
            return 0;
        }
        self.changes().iter().filter(|(key, _)| keys.contains(&key.as_str())).count()
    }

    /// The keys that differ, with what they would become: the bar's count
    /// and its preview.
    fn changes(&self) -> Vec<(String, String)> {
        let mut keys: BTreeMap<String, String> = BTreeMap::new();
        let (draft, applied) = (&self.staged.draft().values, &self.staged.applied().values);
        for (key, value) in draft {
            if applied.get(key) != Some(value) {
                keys.insert(key.clone(), super::setting_rows::render_for_edit(value));
            }
        }
        for key in applied.keys().filter(|k| !draft.contains_key(*k)) {
            keys.insert(key.clone(), "not set".to_string());
        }
        for (key, text) in &self.drafts {
            keys.insert((*key).to_string(), text.clone());
        }
        keys.into_iter().collect()
    }

    /// How many changes the bar says. One per key — except that the two lists
    /// of layouts and variants are one thing to the person who added a
    /// layout, and a layout added with a variant is one change, not two.
    fn count(changes: &[(String, String)]) -> usize {
        let named = |key: &str| changes.iter().any(|(k, _)| k == key);
        changes.len() - usize::from(named(super::kb_layouts::LAYOUT) && named(super::kb_layouts::VARIANT))
    }

    /// Whether a setting is shown, for the text currently in the filter
    /// box — see [`matches_filter`].
    pub(crate) fn matches_filter(&self, setting: &Setting) -> bool {
        matches_filter(&self.filter, setting)
    }
}

impl<M: Catalogued> SettingsModule for CatalogScreen<M> {
    type Message = Message;

    /// Import reads Hyprland's own config into this page, so it sits on
    /// the title row — where the other Hyprland pages keep it. (Advanced's;
    /// Keyboard and mouse's two pages have no header action.)
    fn header_actions(&self, _scale: FontScale) -> Option<Element<'_, Message>> {
        Some(secondary_button("Import from Hyprland").on_press(Message::ImportOpen).into())
    }

    /// Every catalogued setting, found by narrowing this page's own
    /// filter to its key. The filter matches substrings, so that leaves
    /// the picked row and any whose key extends it — `follow_mouse`
    /// keeps `follow_mouse_threshold` beside it — which is a short list
    /// with the right row in it, not a wrong one.
    ///
    /// Advanced's. Keyboard and mouse places each key on a page of its own
    /// ([`CatalogScreen::placed_search_entries`]).
    fn search_entries(&self) -> Vec<crate::module::SearchEntry<Message>> {
        self.entries_for(
            M::catalog().settings.iter().filter(|s| !M::elsewhere().contains(&s.key)),
            |setting| vec![Message::FilterChanged(setting.key.to_string())],
        )
    }

    /// This page's own changes: a key another page draws ([`Catalogued::elsewhere`])
    /// is counted, applied and discarded there, never here — so this bar's
    /// count is the dots on this page's rows.
    fn pending(&self) -> Option<crate::module::Pending<Message>> {
        if !self.has_changes() {
            return None;
        }
        let changes: Vec<(String, String)> =
            self.changes().into_iter().filter(|(key, _)| !M::elsewhere().contains(&key.as_str())).collect();
        if changes.is_empty() {
            return None;
        }
        Some(crate::module::Pending {
            summary: hyprforge_ui::widgets::pending_label(Self::count(&changes)),
            // The line it will write is config: said only to someone who asked
            // to see config names.
            preview: crate::prefs::show_config_names()
                .then(|| crate::module::drafts_preview(changes.iter().map(|(k, v)| (k.as_str(), v.as_str()))))
                .flatten(),
            apply: Message::ApplyDrafts,
            discard: Some(Message::DiscardDrafts),
        })
    }

    /// "Saved", and Undo while it is on offer. The bar shows this only when
    /// nothing is waiting.
    fn applied(&self) -> Option<crate::module::Applied<Message>> {
        let offer = self.staged.offer()?;
        Some(crate::module::Applied {
            summary: self.saved_words.to_string(),
            undo: offer.refused.is_none().then_some(Message::Undo),
            why_not: offer.refused.map(str::to_string),
        })
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Set(key, value) => {
                self.staged.edit(|s| s.set(key, value));
                self.status = None;
                // Some pickers depend on other settings — the keyboard
                // variants offered depend on the chosen layout.
                self.rebuild_choices();
                Task::none()
            }
            Message::DraftChanged(key, raw) => {
                self.drafts.insert(key, raw);
                self.draft_errors.remove(key);
                Task::none()
            }
            Message::ParseDrafts => {
                self.parse_drafts();
                self.rebuild_choices();
                Task::none()
            }
            Message::ApplyDrafts => {
                // One bad field does not stop the good ones: they move into
                // the draft and are written, the bad one keeps its text and
                // its reason, and the page stays waiting.
                self.parse_drafts();
                self.rebuild_choices();
                if !self.staged.is_dirty() {
                    return Task::none();
                }
                let mut settings = self.staged.to_apply();
                // What another page draws waits for that page's Apply: the
                // stored value goes out with this write, not the draft's.
                let applied = self.staged.applied();
                for key in M::elsewhere() {
                    match applied.get(key) {
                        Some(value) => settings.set(key, value.clone()),
                        None => settings.clear(key),
                    }
                }
                if &settings == applied {
                    return Task::none();
                }
                self.write(settings)
            }
            Message::ApplyKeys(keys) => {
                if self.store_unreadable.is_some() {
                    return Task::none();
                }
                let draft = self.staged.draft();
                let mut settings = self.staged.applied().clone();
                for key in keys {
                    match draft.get(key) {
                        Some(value) => settings.set(key, value.clone()),
                        None => settings.clear(key),
                    }
                }
                if &settings == self.staged.applied() {
                    return Task::none();
                }
                self.write(settings)
            }
            Message::DiscardKeys(keys) => {
                let applied = self.staged.applied().clone();
                self.staged.edit(|draft| {
                    for key in keys {
                        match applied.get(key) {
                            Some(value) => draft.set(key, value.clone()),
                            None => draft.clear(key),
                        }
                    }
                });
                for key in keys {
                    self.drafts.remove(key);
                    self.draft_errors.remove(key);
                }
                self.rebuild_choices();
                Task::none()
            }
            Message::DiscardDrafts => {
                // What another page draws and is waiting there stays waiting.
                let kept: Vec<(&'static str, Option<hyprforge_core::hlconfig::Value>)> =
                    M::elsewhere().iter().map(|key| (*key, self.staged.draft().get(key).cloned())).collect();
                self.staged.discard();
                if kept.iter().any(|(key, value)| self.staged.applied().get(key) != value.as_ref()) {
                    self.staged.edit(|draft| {
                        for (key, value) in kept {
                            match value {
                                Some(value) => draft.set(key, value),
                                None => draft.clear(key),
                            }
                        }
                    });
                }
                self.drafts.retain(|key, _| M::elsewhere().contains(key));
                self.draft_errors.retain(|key, _| M::elsewhere().contains(key));
                self.failure = None;
                self.rebuild_choices();
                Task::none()
            }
            Message::Reset(key) => {
                self.staged.edit(|s| s.clear(key));
                self.drafts.remove(key);
                self.draft_errors.remove(key);
                self.status = None;
                self.rebuild_choices();
                Task::none()
            }
            Message::Undo => {
                // No busy check of its own: an Undo is offered only while nothing
                // has been edited since the Apply (an edit withdraws the offer, and
                // an Apply needs an edit), and `Staged::take_undo` refuses a second
                // press while the first is being written.
                // `None` while another Undo is being written, or when there
                // is nothing to take back: a second press does nothing.
                match self.staged.take_undo() {
                    Some(previous) => {
                        self.rebuild_choices();
                        self.write(previous)
                    }
                    None => Task::none(),
                }
            }
            Message::UndoExpired(generation) => {
                self.staged.expire(generation);
                Task::none()
            }
            Message::Viewing(on) => {
                let opened = on && !self.viewing;
                self.viewing = on;
                // A dialog belongs to the page it opened on, and what was
                // typed in it is not kept across a visit elsewhere.
                if !on {
                    self.layout_picker = None;
                    // Leaving is the Other layouts dialog's Cancel.
                    if let Some(snapshot) = self.layouts_dialog.take() {
                        self.put_back(snapshot);
                    }
                }
                if opened && M::READS_DEVICES {
                    Task::perform(read_plugged(), Message::PluggedRead)
                } else {
                    Task::none()
                }
            }
            Message::PluggedRead(read) => {
                self.plugged = match read {
                    Ok(plugged) => Reading::Ready(plugged),
                    // Could not tell: every device row stays drawn.
                    Err(why) => {
                        tracing::debug!(reason = %why, "could not read what input devices are plugged in");
                        Reading::Silent
                    }
                };
                Task::none()
            }
            // The shell opens the page; there is nothing to change here.
            Message::Open(_) => Task::none(),
            Message::Highlight(key) => reveal::start(&mut self.highlight, key, Message::HighlightEnded),
            Message::HighlightEnded(at) => {
                reveal::end(&mut self.highlight, at);
                Task::none()
            }
            Message::FilterChanged(q) => {
                self.filter = q;
                Task::none()
            }
            Message::MoreToggled(category) => {
                if !self.more_open.remove(category) {
                    self.more_open.insert(category);
                }
                Task::none()
            }
            Message::ImportOpen => {
                self.import_review = Some(ImportState::Running);
                Task::perform(super::evaluate_user_config(), Message::ImportEvaluated)
            }
            Message::ImportEvaluated(result) => {
                let hyprforge_dir = hyprforge_core::paths::hypr_hyprforge_dir();
                let mut found = Vec::new();
                for call in &result.calls {
                    // Hyprforge's own generated file is `require()`d from
                    // hyprland.lua too, so it evaluates right alongside the
                    // user's own. Excluded here — including it would offer
                    // Hyprforge's own values back as if the user had
                    // written them, which is exactly how a stray
                    // `touchdevice:enabled = false` from a test run got
                    // imported and persisted on a real machine.
                    if call.source_path.starts_with(&hyprforge_dir) {
                        continue;
                    }
                    found.extend(hyprforge_core::hlconfig::import::settings_from_call(
                        &call.kind,
                        &call.args,
                        M::catalog(),
                    ));
                }
                // Reported rather than swallowed: a file that didn't
                // evaluate may be exactly the one holding the settings the
                // user came here to import (vision pillar #3).
                if !result.failures.is_empty() {
                    self.error = Some(format!(
                        "Some config files couldn't be read, so anything they set isn't listed: {}",
                        result
                            .failures
                            .iter()
                            .map(|(p, why)| format!("{} ({why})", p.display()))
                            .collect::<Vec<_>>()
                            .join("; ")
                    ));
                }
                self.import_review = Some(ImportState::Ready(
                    hyprforge_core::hlconfig::import::candidates_from_config(&found, M::catalog(), self.staged.draft())
                        .into_iter()
                        // Anything already owned starts unticked: the user
                        // came here to adopt what they haven't got, and
                        // re-importing would overwrite a value they set in
                        // this app with one from their config file.
                        .map(|found| Candidate {
                            selected: !found.already_owned,
                            found,
                        })
                        .collect(),
                ));
                Task::none()
            }
            Message::ImportToggle(i) => {
                if let Some(ImportState::Ready(candidates)) = &mut self.import_review {
                    if let Some(c) = candidates.get_mut(i) {
                        c.selected = !c.selected;
                    }
                }
                Task::none()
            }
            // Import stays a verb: the review is the confirmation, so what
            // was chosen is written now, over what is *stored* and not over
            // whatever else is waiting on the page.
            Message::ImportConfirm => {
                let chosen: Vec<Discovered> = match &self.import_review {
                    Some(ImportState::Ready(candidates)) => candidates
                        .iter()
                        .filter(|c| c.selected)
                        .map(|c| c.found.clone())
                        .collect(),
                    _ => Vec::new(),
                };
                // While a write is being heard back nothing can be written, and
                // "Imported N" over nothing would be untrue: the review stays.
                if self.writing.is_some() {
                    return Task::none();
                }
                self.import_review = None;
                if chosen.is_empty() {
                    return Task::none();
                }
                // What is written is the import over what is *stored*: other
                // changes waiting on the page are not this verb's to write.
                // They stay in the draft, with the import beside them.
                let mut written = self.staged.applied().clone();
                hyprforge_core::hlconfig::import::merge(&mut written, &chosen);
                self.staged.edit(|s| hyprforge_core::hlconfig::import::merge(s, &chosen));
                self.status = Some(format!("Imported {} setting(s).", chosen.len()));
                self.write(written)
            }
            Message::ImportCancel => {
                self.import_review = None;
                Task::none()
            }
            Message::LiveLoaded(live) => {
                self.live = live.into_iter().map(|l| (l.key, l)).collect();
                self.rebuild_choices();
                Task::none()
            }
            Message::Keyboard(edit) => {
                let opens = matches!(edit, super::kb_layouts::Edit::OpenPicker);
                self.keyboard_edit(edit);
                // The dialog opens on its search field, as the join dialog does on
                // its password.
                if opens && self.layout_picker.is_some() {
                    iced::widget::operation::focus(super::kb_layouts::SEARCH_ID.clone())
                } else {
                    Task::none()
                }
            }
            Message::ChoicesLoaded(installed) => {
                self.installed = installed;
                self.xkb_scanned = true;
                self.rebuild_choices();
                Task::none()
            }
            Message::Reloaded(Ok(())) => {
                self.error = None;
                self.failure = None;
                self.saved_words = SAVED;
                let Some(written) = self.writing.take() else {
                    self.run_held_reload();
                    return Task::none();
                };
                let generation = self.staged.applied_ok(written, None);
                // After the answer, so an outside write that arrived meanwhile is
                // taken on top of what was just stored.
                self.run_held_reload();
                // The reload just changed what's running, so the cached
                // live values are stale. This matters most right after a
                // Reset: the row falls back to the live value, and without
                // re-reading it would show the value Hyprforge had been
                // setting rather than the one the user's config just took
                // back over.
                Task::batch([Task::perform(read_live::<M>(), Message::LiveLoaded), undo_expires(generation)])
            }
            Message::Reloaded(Err(e)) => {
                self.status = None;
                self.error = Some(e.clone());
                match self.writing.take() {
                    Some(written) => self.take_back(written, Failure::Refused(e)),
                    None => self.failure = Some(Failure::Refused(e)),
                }
                self.run_held_reload();
                Task::none()
            }
        }
    }

    fn view(&self, scale: FontScale) -> Element<'_, Message> {
        self.view_with(scale, |message| message, Vec::new(), None)
    }
}

impl<M: Catalogued> CatalogScreen<M> {
    /// The page, with rows another module draws on it: `into` puts each
    /// list at the start of the category with that key, and `tail` is a group of
    /// its own after the last category — its label, its help and its rows.
    /// Both are filtered by this page's filter text by whoever made them
    /// (it is [`Self::filter_text`]), and they count as rows when nothing else
    /// matches. `wrap` is how this module's messages reach the page's owner:
    /// what Advanced draws is two modules' rows in one column.
    pub(crate) fn view_with<'a, O: Clone + 'a>(
        &'a self,
        scale: FontScale,
        wrap: fn(Message) -> O,
        mut into: Vec<(&'static str, Vec<Element<'a, O>>)>,
        tail: Option<(&'static str, &'static str, Vec<Element<'a, O>>)>,
    ) -> Element<'a, O> {
        if let Some(review) = &self.import_review {
            return self.import_view(review, scale).map(wrap);
        }

        let mut content = column![].spacing(spacing::LG).width(Length::Fill);

        if let Some(notice) = setup_notice(&self.config, M::SUBJECT, scale) {
            content = content.push(notice.map(wrap));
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
        if !self.invalid.is_empty() {
            let mut list = column![scaled_text(
                format!(
                    "These are in your {} but aren't being applied. Fix or remove them:",
                    M::STORE
                ),
                13.0,
                scale,
            )]
            .spacing(spacing::XS);
            for bad in &self.invalid {
                list = list.push(meta_text(
                    format!("{} — {}", bad.key, bad.problem),
                    12.0,
                    scale,
                ));
            }
            content = content.push(section("Settings being skipped", scale, list));
        }
        if let Some(e) = &self.error {
            content = content.push(section("Something went wrong", scale, scaled_text(e.clone(), 13.0, scale)));
        }
        if let Some(s) = &self.status {
            content = content.push(meta_text(s.clone(), 12.0, scale));
        }

        content = content.push(
            text_field("Filter settings…", &self.filter, ControlWidth::L, scale)
                .on_input(move |typed| wrap(Message::FilterChanged(typed))),
        );

        let mut any_row = false;
        for category in M::catalog().categories {
            let rows: Vec<&'static Setting> = M::catalog().in_category(category.key)
                .filter(|s| !M::elsewhere().contains(&s.key) && self.matches_filter(s))
                .collect();
            let extra = into
                .iter()
                .position(|(key, _)| *key == category.key)
                .map(|at| into.remove(at).1)
                .unwrap_or_default();
            if rows.is_empty() && extra.is_empty() {
                continue;
            }
            any_row = true;
            // Rare settings under More — unless the filter is in use, when
            // whatever it found is shown where it is.
            let filtering = !self.filter.trim().is_empty();
            let (common, rare): (Vec<&'static Setting>, Vec<&'static Setting>) =
                rows.into_iter().partition(|s| filtering || !setting_rows::is_rare(s.key));
            // Another module's rows lead the everyday ones — the row someone came
            // to this group for — and never sit in the More fold.
            let common: Vec<Element<'a, O>> = extra.into_iter().chain(
                common.into_iter().enumerate().map(|(i, setting)| self.setting_row(setting, i, scale).map(wrap)),
            ).collect();
            let rare: Vec<Element<'a, O>> =
                rare.into_iter().enumerate().map(|(i, setting)| self.setting_row(setting, i, scale).map(wrap)).collect();
            content = content.push(setting_rows::category_group_with_more(
                category.label,
                category.help,
                common,
                rare,
                self.more_open.contains(category.key),
                wrap(Message::MoreToggled(category.key)),
                scale,
            ));
        }
        if let Some((label, help, rows)) = tail {
            if !rows.is_empty() {
                any_row = true;
                content = content.push(setting_rows::category_group_with_more(label, help, rows, Vec::new(), false, wrap(Message::ParseDrafts), scale));
            }
        }

        if !any_row {
            content = content.push(scaled_text(
                format!("Nothing matches “{}”.", self.filter.trim()),
                13.0,
                scale,
            ));
        }

        // Why a documented option is missing is for someone reading the
        // wiki beside this page — who is someone with config names on.
        for (category, why) in M::catalog().unsupported {
            if !crate::prefs::show_config_names() {
                break;
            }
            if !self.filter.trim().is_empty() && !category.contains(&self.filter.trim().to_lowercase()) {
                continue;
            }
            content = content.push(meta_text(*why, 12.0, scale));
        }

        // No scrollable of its own: the shell owns the page's one scroll
        // area, and a second one inside it scrolled the page twice.
        container(content).padding(spacing::LG).width(Length::Fill).into()
    }

    /// What is typed in the page's filter, for the rows another module
    /// draws on it ([`Self::view_with`]).
    pub(crate) fn filter_text(&self) -> &str {
        &self.filter
    }
}

impl<M: Catalogued> CatalogScreen<M> {
    /// The shared row renderer, wired to this module's messages.
    /// Rebuilds the XKB pickers.
    ///
    /// Variants depend on the chosen layout — the rules file lists over
    /// 400 of them and only a handful belong to any one layout — so the
    /// list is rebuilt whenever the layout could have changed rather than
    /// computed once.
    pub(crate) fn rebuild_choices(&mut self) {
        self.choices = M::choices(self.staged.draft(), &self.live, &self.installed);
    }

    /// Search entries for `settings`, each revealed by `reveal`. They report
    /// what is *applied*: the palette shows what is in effect, not a draft.
    pub(crate) fn entries_for(
        &self,
        settings: impl Iterator<Item = &'static Setting>,
        reveal: impl Fn(&'static Setting) -> Vec<Message>,
    ) -> Vec<crate::module::SearchEntry<Message>> {
        let applied = self.staged.applied();
        settings
            .map(|setting| crate::module::SearchEntry {
                label: setting.label,
                key: setting.key,
                value: applied.get(setting.key).map(crate::module::value_text),
                shown: applied.get(setting.key).and_then(|v| super::setting_rows::shown_value(setting, v)),
                reveal: reveal(setting),
            })
            .collect()
    }

    pub(crate) fn rows(&self) -> RowContext<'_, Message> {
        RowContext {
            settings: self.staged.draft(),
            live: &self.live,
            drafts: &self.drafts,
            draft_errors: &self.draft_errors,
            choices: &self.choices,
            on_set: Message::Set,
            on_draft: Message::DraftChanged,
            on_reset: Message::Reset,
            // Enter and a slider let go take what was typed into the draft;
            // only the bar's Apply writes it.
            on_submit: Message::ParseDrafts,
            plain_sliders: M::PLAIN_SLIDERS,
            show_reset: true,
        }
    }

    pub(crate) fn setting_row(
        &self,
        setting: &'static Setting,
        index: usize,
        scale: FontScale,
    ) -> Element<'_, Message> {
        self.rows().row(setting, index, scale)
    }

    pub(crate) fn import_view(&self, review: &ImportState, scale: FontScale) -> Element<'_, Message> {
        let body: Element<'_, Message> = match review {
            ImportState::Running => scaled_text("Reading your Hyprland config…", 13.0, scale).into(),
            ImportState::Ready(candidates) if candidates.is_empty() => column![
                scaled_text(
                    "Hyprland reports no input options set beyond its own defaults, \
                     so there's nothing to import.",
                    13.0,
                    scale,
                ),
                secondary_button("Close").on_press(Message::ImportCancel),
            ]
            .spacing(spacing::MD)
            .into(),
            ImportState::Ready(candidates) => {
                let mut list = column![scaled_text(
                    "These are the input options your own Hyprland config sets. \
                     Importing one hands it to Hyprforge, which from then on writes \
                     it and wins over your config file — the line in your config \
                     stays where it is, it just stops being the one that decides.",
                    13.0,
                    scale,
                )]
                .spacing(spacing::SM);
                for (i, c) in candidates.iter().enumerate() {
                    let mut label = column![row![
                        checkbox(c.selected).on_toggle(move |_| Message::ImportToggle(i)),
                        scaled_text(
                            format!("{} — {}", c.found.label, setting_rows::render_for_edit(&c.found.value)),
                            13.0,
                            scale,
                        ),
                    ]
                    .spacing(spacing::SM)
                    .align_y(iced::Alignment::Center)]
                    .spacing(2);
                    if c.found.differs {
                        label = label.push(meta_text(
                            "Different from what Hyprforge has — importing replaces it.",
                            12.0,
                            scale,
                        ));
                    } else if c.found.already_owned {
                        label = label.push(meta_text("Already imported.", 12.0, scale));
                    }
                    list = list.push(label);
                }
                column![
                    list,
                    row![
                        primary_button("Import selected").on_press(Message::ImportConfirm),
                        secondary_button("Cancel").on_press(Message::ImportCancel),
                    ]
                    .spacing(spacing::MD),
                ]
                .spacing(spacing::LG)
                .into()
            }
        };
        // The shell's scroll area holds this too; see `view`.
        container(section("Import from Hyprland", scale, body)).padding(spacing::LG).into()
    }
}

/// Reads every option's live value. A failure yields an empty list rather
/// than an error: the screen is fully usable without it, rows just fall
/// back to the catalog default, and a banner about a background read the
/// user never asked for would be noise.
/// Scans for XKB data and connected monitors. Blocking file and
/// `hyprctl` work, so it goes on the blocking pool rather than stalling
/// the first frame.
async fn read_choices<M: Catalogued>() -> Installed {
    tokio::task::spawn_blocking(M::discover).await.unwrap_or_default()
}

async fn read_live<M: Catalogued>() -> Vec<Live> {
    tokio::task::spawn_blocking(|| {
        hyprforge_core::hlconfig::import::live(M::catalog()).unwrap_or_default()
    })
    .await
    .unwrap_or_default()
}

/// What the shell goes to after this module has taken `message`.
pub(crate) fn opens(message: &Message) -> Option<Page> {
    match message {
        Message::Open(page) => Some(*page),
        _ => None,
    }
}

/// Reads what is plugged in off the UI thread: a directory of small files.
async fn read_plugged() -> Result<Plugged, String> {
    match tokio::task::spawn_blocking(hyprforge_input::devices::plugged).await {
        Ok(Ok(plugged)) => Ok(plugged),
        Ok(Err(e)) => Err(e.to_string()),
        Err(e) => Err(e.to_string()),
    }
}

/// The one-shot that ends an Undo offer: sleeps the window and answers with
/// the generation of the apply it was started for, so a timer from an
/// earlier apply withdraws nothing of a newer one. Never a standing
/// subscription, which would tick for as long as the page lived.
fn undo_expires(generation: u64) -> Task<Message> {
    Task::perform(
        async move {
            tokio::time::sleep(UNDO_WINDOW).await;
            generation
        },
        Message::UndoExpired,
    )
}

async fn regenerate_and_reload<M: Catalogued>(settings: Settings) -> Result<(), String> {
    tokio::task::spawn_blocking(move || M::apply(&M::lua_path(), &settings))
        .await
        .map_err(|e| e.to_string())?
}

