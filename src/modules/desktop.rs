//! Wallpaper, colour temperature, idle behaviour and screen sharing —
//! the Hypr ecosystem daemons.
//!
//! One module with four tabs, though the shell now shows each tab as a
//! sidebar page of its own (Wallpaper, Night light, Idle & lock, Screen
//! sharing): they are one family (separate daemons, hyprlang configs,
//! joined by a `source =` line), so they share one draft store and one
//! import path.
//!
//! The one thing this screen must not smooth over is that a change
//! reaches each daemon differently. hyprpaper and hyprsunset take it
//! live; **hypridle has no IPC at all** and does nothing until it
//! restarts, and the screen-sharing portal reads its file only at
//! startup and is restarted only when asked, because a restart drops a
//! share in progress. Every save reports which of those happened rather
//! than saying "Saved." at all four.

use std::path::Path;
use std::time::Instant;
use hyprforge_tray::Prefs as TrayPrefs;
use hyprforge_ui::density::ControlWidth;
use hyprforge_ui::theme::{spacing, FontScale};
use hyprforge_ui::widgets::{
    config_line, divider, dropdown, hero_card, hint_text,
    text_field, meta_text, primary_button, scaled_text, secondary_button, section,
    section_label, setting_list, setting_row, toggle, LinkRow, SettingRow, Tint,
};
use crate::module::{SearchEntry, SettingsModule};
use crate::modules::lists::{stacked, warning_hint};
use crate::modules::reveal;
use crate::places::Page;
use hyprforge_ecosystem::apply::{self, Applied};
use hyprforge_ecosystem::{idle, import, portal, sunset, wallpaper};
use iced::widget::{checkbox, column, container, row, Space};
use iced::{Element, Length, Task};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Wallpaper,
    NightLight,
    Idle,
    ScreenSharing,
}

impl Tab {
    /// Every tab, for tests that walk them all.
    #[cfg(test)]
    const ALL: [Tab; 4] =
        [Tab::Wallpaper, Tab::NightLight, Tab::Idle, Tab::ScreenSharing];

    fn label(self) -> &'static str {
        match self {
            Tab::Wallpaper => "Wallpaper",
            Tab::NightLight => "Night light",
            // The sidebar page's name, because `label` is what the note
            // left in a retired config file points the user to.
            Tab::Idle => "Idle & lock",
            Tab::ScreenSharing => "Screen sharing",
        }
    }
}

/// Which stored list a message is about. The three tabs each hold a list
/// of blocks and every list needs the same four operations, so they share
/// the messages rather than repeating them.
impl Field {
    /// Which tab's list this field belongs to.
    ///
    /// Needed because drafts from all three tabs share one map: without
    /// it, applying would save only the tab that happened to be open, and
    /// removing a row would drop the wrong rows' drafts.
    fn tab(self) -> Tab {
        match self {
            Field::Monitor
            | Field::Path
            | Field::FitMode
            | Field::Timeout
            | Field::RandomOrder
            | Field::Recursive => Tab::Wallpaper,
            Field::Time | Field::Temperature | Field::Gamma | Field::Identity => Tab::NightLight,
            Field::IdleTimeout
            | Field::OnTimeout
            | Field::OnResume
            | Field::IgnoreInhibit => Tab::Idle,
            Field::MaxFps
            | Field::PickerBinary
            | Field::AllowToken
            | Field::ForceShm
            | Field::CursorMode => Tab::ScreenSharing,
        }
    }

    /// Whether this Sharing field is drawn on More sharing settings rather
    /// than on Sharing: the dot and the page a draft belongs to.
    fn on_more_sharing(self) -> bool {
        matches!(self, Field::MaxFps | Field::PickerBinary | Field::ForceShm)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Field {
    Monitor,
    Path,
    FitMode,
    Timeout,
    RandomOrder,
    Recursive,
    Time,
    Temperature,
    Gamma,
    Identity,
    IdleTimeout,
    OnTimeout,
    OnResume,
    IgnoreInhibit,
    MaxFps,
    PickerBinary,
    AllowToken,
    ForceShm,
    CursorMode,
}

/// One thing found in a daemon's own config file, offered for adoption.
///
/// The three tabs hold different shapes, so the item is an enum rather
/// than three parallel review types — the review screen, the checkbox
/// handling and the retire bookkeeping are identical for all three and
/// only the label differs.
#[derive(Debug, Clone)]
pub enum AdoptItem {
    Wallpaper(wallpaper::Entry),
    Portal(portal::Settings),
    Profile(sunset::Profile),
    Listener(idle::Listener),
    IdleGeneral(idle::General),
}

impl AdoptItem {
    /// What the user reads in the review list. Says what the setting
    /// *does*, not which struct it is: "after 30 min: systemctl suspend"
    /// is checkable against their own file, `Listener { .. }` is not.
    fn label(&self) -> String {
        match self {
            AdoptItem::Wallpaper(e) => {
                let where_ = if e.monitor.trim().is_empty() {
                    "every display".to_string()
                } else {
                    e.monitor.trim().to_string()
                };
                format!("{where_}: {}", e.path)
            }
            AdoptItem::Profile(p) => {
                format!("from {}: {}K", p.time, p.temperature)
            }
            AdoptItem::Listener(l) => {
                let minutes = l.timeout / 60;
                let when = if minutes >= 1 {
                    format!("after {minutes} min")
                } else {
                    format!("after {}s", l.timeout)
                };
                match (l.on_timeout.trim(), l.on_resume.trim()) {
                    ("", "") => when,
                    (t, "") => format!("{when}: {t}"),
                    (t, r) => format!("{when}: {t} — on wake: {r}"),
                }
            }
            AdoptItem::IdleGeneral(_) => "Session commands (lock, sleep, wake)".to_string(),
            AdoptItem::Portal(p) => {
                let mut said = Vec::new();
                if let Some(fps) = p.max_fps {
                    said.push(if fps == 0 {
                        "no frame rate limit".to_string()
                    } else {
                        format!("up to {fps} fps")
                    });
                }
                if p.allow_token_by_default {
                    said.push("don't re-ask each time".to_string());
                }
                if p.force_shm {
                    said.push("use SHM instead of DMA-BUF".to_string());
                }
                if !p.custom_picker_binary.trim().is_empty() {
                    said.push(format!("picker: {}", p.custom_picker_binary.trim()));
                }
                if p.cursor_mode != portal::CursorMode::Default {
                    said.push(p.cursor_mode.label().to_lowercase());
                }
                if said.is_empty() {
                    "Screen sharing (nothing set)".to_string()
                } else {
                    format!("Screen sharing: {}", said.join(", "))
                }
            }
        }
    }
}

/// One row of the review list.
#[derive(Debug, Clone)]
pub struct AdoptCandidate {
    pub item: AdoptItem,
    pub checked: bool,
    /// Keys the importer does not model. A candidate with any is offered
    /// but never pre-checked, and its original lines are never retired —
    /// adopting it would narrow the setting and then delete the evidence.
    pub dropped: Vec<String>,
    pub line: usize,
    pub end_line: usize,
}

impl AdoptCandidate {
    fn is_faithful(&self) -> bool {
        self.dropped.is_empty()
    }
}

/// What one "import from the daemon's own config" run found.
#[derive(Debug, Clone)]
pub struct AdoptReview {
    pub tab: Tab,
    pub path: PathBuf,
    pub candidates: Vec<AdoptCandidate>,
    /// Lines the parser could not read. Shown, never swallowed: a file
    /// that will not parse is not a file with nothing in it.
    pub problems: Vec<(usize, String)>,
}

#[derive(Debug, Clone)]
pub enum Message {
    TabSelected(Tab),
    Loaded(Loaded),
    // Lists
    WallpaperAdded,
    WallpaperRemoved(usize),
    WallpaperChanged(usize, Field, String),
    WallpaperToggled(usize, Field, bool),
    ProfileAdded,
    ProfileRemoved(usize),
    ProfileChanged(usize, Field, String),
    ProfileToggled(usize, Field, bool),
    ListenerAdded,
    ListenerRemoved(usize),
    ListenerChanged(usize, Field, String),
    ListenerToggled(usize, Field, bool),
    /// Drop a listener's second brightness save — the fix offered under
    /// one `idle::Settings::second_saves` reports.
    ListenerSecondSaveDropped(usize),
    // General
    GeneralCommandChanged(&'static str, String),
    InhibitToggled(&'static str, bool),
    SplashToggled(bool),
    Commit,
    RestartIdle,
    Applied(Tab, Result<Applied, String>),
    /// A Sharing value typed or chosen: a draft until Apply, never a save.
    PortalChanged(Field, String),
    PortalToggled(Field, bool),
    PortalCursorMode(portal::CursorMode),
    /// Restart screen sharing — only ever from the user pressing Restart.
    /// Runs off the window's thread; see [`DesktopModule::update`].
    RestartPortal,
    /// How the restart ended.
    PortalRestarted(Result<(), String>),
    /// Take back what Sharing's rows were changed to, before Apply.
    DiscardSharing,
    /// Open More sharing settings: what [`opens`] tells the shell to go to.
    OpenMore,
    /// Outline a row for a moment: what a search result for it sends.
    Highlight(Row),
    /// The timer for the outline drawn at this moment ran out.
    OutlineEnded(Instant),
    AdoptOpen,
    AdoptToggle(usize, bool),
    AdoptConfirm,
    AdoptCancel,
    /// Whether `hyprforge-trayd` should show the night light icon. Same
    /// shape as Bluetooth's `TrayToggled` — only reachable from a
    /// loaded [`TrayPrefs`] (see `night_light_tray_row`), guarded again in
    /// `update`. A separate variant from `KeepAwakeTrayToggled` because
    /// this screen owns two of the four tray fields, not one.
    NightLightTrayToggled(bool),
    /// Whether `hyprforge-trayd` should show the keep-awake icon. See
    /// `NightLightTrayToggled`.
    KeepAwakeTrayToggled(bool),
}

/// Everything read from the system when the screen opens.
#[derive(Debug, Clone, Default)]
pub struct Loaded {
    pub images: Vec<String>,
    pub monitors: Vec<String>,
}

/// The states Sharing's pictures cover.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SharingFixture {
    Plain,
    /// A switch changed and not applied: the Apply bar, the dot.
    Draft,
    /// A row on More sharing settings changed and not applied.
    MoreDraft,
    /// Applied; the portal still runs on the old settings.
    AfterApply,
    RestartFailed,
    /// An apply that did not write: the choices still wait.
    SaveFailed,
    /// Written, but not handed to the portal's config.
    ApplyFailed,
    /// `screen-sharing.toml` will not parse.
    Unreadable,
}

/// A row of the two Sharing pages the search can bring into view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    AllowToken,
    Pointer,
    FrameRate,
    Picker,
    SlowCapture,
}

pub struct DesktopModule {
    tab: Tab,
    wallpapers: wallpaper::Settings,
    sunset: sunset::Settings,
    idle: idle::Settings,
    portal: portal::Settings,
    /// Text mid-edit, keyed by `(tab, index, field)`. Held rather than
    /// committed per keystroke: every save rewrites a config file and
    /// pokes a daemon.
    drafts: BTreeMap<(usize, Field), String>,
    images: Vec<String>,
    monitors: Vec<String>,
    error: Option<String>,
    status: Option<String>,
    /// Set while the idle config on disk is ahead of the running daemon.
    idle_needs_restart: bool,
    /// Set while the screen-sharing config on disk is ahead of the
    /// running portal.
    portal_needs_restart: bool,
    store_unreadable: Option<String>,
    /// Which of the four files `store_unreadable` is about, so a page can
    /// say it could not read *its* settings and not a sibling's.
    unreadable_tabs: Vec<Tab>,
    /// The review shown after "Import from …", before anything is
    /// written. `None` when no import is in progress.
    adopt: Option<AdoptReview>,
    /// Lines to comment out once the adopted settings have actually
    /// reached the daemon.
    ///
    /// Held rather than done at confirm time, and consumed only on a
    /// successful `Applied`. The ordering is the whole safety argument:
    /// the app's own store is written, the generated file produced and
    /// the `source =` line installed *first*, so a crash anywhere in
    /// between leaves the user with a config that is duplicated but
    /// working, rather than one that is retired and missing.
    ///
    /// Keyed on the tab whose save adopted them, and consumed only by
    /// *that* tab's `Applied`. Any success used to do: an adopt whose own
    /// save failed, followed by an unrelated Night light apply, commented
    /// out hypridle listeners that had no replacement anywhere. A failed
    /// save or a failed apply of the same tab drops it.
    pending_retire: Option<PendingRetire>,
    /// The on-disk `tray.toml`, loaded once at construction. Kept as
    /// the whole [`TrayPrefs`] (not just `night_light`/`keep_awake`) so a
    /// toggle here can write back `network` and `bluetooth` unchanged, and
    /// `Err` (a file that exists and would not parse) renders no checkbox
    /// at all rather than guessing a value.
    tray_prefs: Result<TrayPrefs, String>,
    /// `screen-sharing.toml` exists and will not parse, and why: the first
    /// line of the reason. `Some` replaces Sharing's rows with one that says
    /// so — a file that will not read is never "nothing configured".
    sharing_unreadable: Option<String>,
    /// Sharing's own save or apply failed, and why. Kept apart from `error`,
    /// which is the old pages' banner and says things about every tab.
    sharing_error: Option<String>,
    /// The store was written but handing it to the portal's config failed.
    sharing_apply_error: Option<String>,
    /// Import's own problems, for the Sharing page that has no banner.
    import_problem: Option<String>,
    /// A restart of screen sharing is running. The busy guard: a second
    /// press while it runs does nothing.
    portal_restarting: bool,
    /// Why the last restart failed, shown on its row until the next press.
    portal_restart_failed: Option<String>,
    /// What restarts screen sharing. `apply::restart_portal` — `systemctl`
    /// — and nothing else outside a test, which hands in a stand-in so that
    /// what a press asks can be checked without touching this machine's
    /// session.
    restarter: fn() -> Result<(), String>,
    /// How long the restart may take before the row stops saying
    /// "Restarting…" and says it could not.
    restart_bound: std::time::Duration,
    /// The row a search result brought into view, and when.
    highlight: Option<reveal::Highlighted<Row>>,
}

/// One tab's stored settings, as they were before an Apply.
enum Stored {
    Wallpaper(wallpaper::Settings),
    NightLight(sunset::Settings),
    Idle(idle::Settings),
    ScreenSharing(portal::Settings),
}

/// The tab whose save adopted them, the daemon config, and the line
/// ranges to comment out there — see `DesktopModule::pending_retire`.
type PendingRetire = (Tab, PathBuf, Vec<(usize, usize)>);

impl DesktopModule {
    /// What the offscreen render shows of Wallpaper: one picture on every
    /// screen, under a home that does not exist. The entries and the image
    /// list are replaced wholesale — the ones read from this machine's
    /// config carry its user's home — and nothing is saved.
    #[cfg(test)]
    pub(crate) fn render_fixture_wallpaper(&mut self) {
        const DIR: &str = "/home/voldemort/Pictures/Wallpapers";
        self.wallpapers.entries = vec![wallpaper::Entry {
            monitor: String::new(),
            path: format!("{DIR}/Eye.png"),
            fit_mode: wallpaper::FitMode::default(),
            timeout: None,
            random_order: false,
            recursive: false,
        }];
        self.images = vec![format!("{DIR}/Eye.png"), format!("{DIR}/Snake.png")];
        self.drafts.clear();
    }

    /// What the offscreen render shows of Sharing, in each state its pictures
    /// cover. Settings are the portal's own defaults, so nothing from this
    /// machine is drawn; nothing is saved and nothing is asked of the portal.
    #[cfg(test)]
    pub(crate) fn render_fixture_sharing(&mut self, state: SharingFixture) {
        self.portal = portal::Settings::default();
        self.drafts.retain(|(_, field), _| field.tab() != Tab::ScreenSharing);
        self.unreadable_tabs.retain(|tab| *tab != Tab::ScreenSharing);
        self.sharing_unreadable = None;
        self.sharing_error = None;
        self.sharing_apply_error = None;
        self.import_problem = None;
        self.portal_needs_restart = false;
        self.portal_restarting = false;
        self.portal_restart_failed = None;
        self.highlight = None;
        self.adopt = None;
        self.tab = Tab::ScreenSharing;
        match state {
            SharingFixture::Plain => {}
            SharingFixture::Draft => {
                self.set_sharing_draft(Field::AllowToken, "true".into());
            }
            SharingFixture::MoreDraft => {
                self.set_sharing_draft(Field::MaxFps, "60".into());
                self.set_sharing_draft(Field::ForceShm, "true".into());
            }
            SharingFixture::AfterApply => {
                self.portal.allow_token_by_default = true;
                self.portal_needs_restart = true;
            }
            SharingFixture::RestartFailed => {
                self.portal.allow_token_by_default = true;
                self.portal_needs_restart = true;
                self.portal_restart_failed = Some("Unit xdg-desktop-portal-hyprland.service not found.".into());
            }
            SharingFixture::ApplyFailed => {
                self.portal.allow_token_by_default = true;
                self.sharing_apply_error = Some("couldn't write xdph.conf: Permission denied".into());
            }
            SharingFixture::SaveFailed => {
                // What a failed Apply leaves: the stored value put back and
                // the choice still waiting, so the switch reads On beside a
                // bar that still offers Apply.
                self.set_sharing_draft(Field::AllowToken, "true".into());
                self.sharing_error = Some("couldn't write screen-sharing.toml: Permission denied".into());
            }
            SharingFixture::Unreadable => {
                self.sharing_unreadable = Some("TOML parse error at line 1, column 8".into());
                self.unreadable_tabs.push(Tab::ScreenSharing);
            }
        }
    }

    /// Hands the module a stand-in for what restarts screen sharing, so a
    /// test can see what a press asked without the session being touched.
    #[cfg(test)]
    pub(crate) fn set_restarter(&mut self, restarter: fn() -> Result<(), String>) {
        self.restarter = restarter;
    }

    /// Shortens how long a restart may take, for a test of what happens when
    /// it takes longer.
    #[cfg(test)]
    pub(crate) fn set_restart_bound(&mut self, bound: std::time::Duration) {
        self.restart_bound = bound;
    }

    /// Which tab this module draws now. For the shell's tests: nothing else
    /// asks, because the shell is what tells it.
    #[cfg(test)]
    pub(crate) fn current_tab(&self) -> Tab {
        self.tab
    }

    pub fn new() -> (Self, Task<Message>) {
        // A failure here must never look like "you've configured
        // nothing": that reading is what turns one bad parse into a wiped
        // store on the next save.
        let mut unreadable = Vec::new();
        let mut unreadable_tabs = Vec::new();
        let mut note = |tab: Tab, problems: &Vec<String>, before: usize| {
            if problems.len() > before {
                unreadable_tabs.push(tab);
            }
        };
        let before = unreadable.len();
        let wallpapers = load_or_note(&wallpaper_toml(), &mut unreadable);
        note(Tab::Wallpaper, &unreadable, before);
        let before = unreadable.len();
        let sunset = load_or_note(&sunset_toml(), &mut unreadable);
        note(Tab::NightLight, &unreadable, before);
        let before = unreadable.len();
        let idle = load_or_note(&idle_toml(), &mut unreadable);
        note(Tab::Idle, &unreadable, before);
        let before = unreadable.len();
        let portal = load_or_note(&portal_toml(), &mut unreadable);
        let sharing_unreadable = (unreadable.len() > before).then(|| first_line(&unreadable[before..].join("; ")));
        note(Tab::ScreenSharing, &unreadable, before);
        // A missing tray.toml is first run and loads as defaults; a file
        // that exists and will not parse is reported in this screen's own
        // error banner, rather than silently treated as "no tray icons" —
        // the rule in CLAUDE.md about never collapsing "could not read"
        // into "nothing configured".
        let (tray_prefs, tray_error) = match hyprforge_tray::prefs::load() {
            Ok(prefs) => (Ok(prefs), None),
            Err(e) => (Err(e.to_string()), Some(e.to_string())),
        };
        (
            DesktopModule {
                tab: Tab::Wallpaper,
                wallpapers,
                sunset,
                idle,
                portal,
                drafts: BTreeMap::new(),
                images: Vec::new(),
                monitors: Vec::new(),
                error: tray_error,
                status: None,
                idle_needs_restart: false,
                portal_needs_restart: false,
                adopt: None,
                pending_retire: None,
                store_unreadable: (!unreadable.is_empty()).then(|| unreadable.join("; ")),
                unreadable_tabs,
                tray_prefs,
                sharing_unreadable,
                sharing_error: None,
                sharing_apply_error: None,
                import_problem: None,
                portal_restarting: false,
                portal_restart_failed: None,
                restarter: apply::restart_portal,
                restart_bound: hyprforge_core::command::TIMEOUT + std::time::Duration::from_secs(2),
                highlight: None,
            },
            Task::perform(load_system(), Message::Loaded),
        )
    }

    /// Re-reads `idle.toml` after the Set up page changed it — its idle
    /// lock item sets `lock_cmd`, and saving the Idle tab writes the whole
    /// file from what was loaded.
    ///
    /// Only idle: the other three files are nobody else's to change.
    /// One that will not read joins `store_unreadable`, which refuses
    /// every save on this page — the same rule `new` applies, never a
    /// silent "nothing configured".
    pub fn reload_idle(&mut self) {
        let before = std::mem::take(&mut self.idle);
        match hyprforge_ecosystem::storage::load(&idle_toml()) {
            Ok(idle) => self.idle = idle,
            Err(e) => {
                let note = e.to_string();
                if !self.unreadable_tabs.contains(&Tab::Idle) {
                    self.unreadable_tabs.push(Tab::Idle);
                }
                self.store_unreadable = Some(match self.store_unreadable.take() {
                    Some(others) => format!("{others}; {note}"),
                    None => note,
                });
            }
        }
        // Drafts are keyed by row, and a Set up step can remove or restore
        // a row (`idle-absent-light`): a draft typed against one step
        // would otherwise be shown against, and committed to, whichever
        // step moved into its row. Kept only where the same step is still
        // in the same place.
        let now = &self.idle;
        self.drafts.retain(|(index, field), _| {
            field.tab() != Tab::Idle
                || match (before.listeners.get(*index), now.listeners.get(*index)) {
                    (Some(a), Some(b)) => {
                        a.timeout == b.timeout && a.on_timeout == b.on_timeout && a.on_resume == b.on_resume
                    }
                    _ => false,
                }
        });
    }

    /// Whether this tab's settings file exists and would not parse.
    pub(crate) fn unreadable_in(&self, tab: Tab) -> bool {
        self.unreadable_tabs.contains(&tab)
    }

    /// Whether this tab has drafts not yet applied. The drafts of all four
    /// tabs share one map; each field knows its tab.
    pub(crate) fn has_pending(&self, tab: Tab) -> bool {
        self.drafts.keys().any(|(_, field)| field.tab() == tab)
    }

    /// Whether Sharing (`more`: More sharing settings) has a row changed and
    /// not applied. By the fields on each page, so a Wallpaper draft is never
    /// Sharing's dot and a frame rate draft is More sharing settings' own.
    pub(crate) fn sharing_pending(&self, more: bool) -> bool {
        self.drafts.keys().any(|(_, field)| field.tab() == Tab::ScreenSharing && field.on_more_sharing() == more)
    }

    /// One picture on every screen, or a picture per screen — nothing when
    /// no wallpaper is set, or when the file would not read.
    pub(crate) fn wallpaper_kind(&self) -> Option<crate::states::WallpaperKind> {
        use crate::states::WallpaperKind;
        if self.unreadable_in(Tab::Wallpaper) || self.wallpapers.entries.is_empty() {
            return None;
        }
        Some(if self.wallpapers.entries.iter().any(|e| !e.is_fallback()) {
            WallpaperKind::PerScreen
        } else {
            WallpaperKind::One
        })
    }

    fn draft(&self, index: usize, field: Field, current: impl std::fmt::Display) -> String {
        self.drafts
            .get(&(index, field))
            .cloned()
            .unwrap_or_else(|| current.to_string())
    }

    /// Writes the tab's canonical TOML, then applies it.
    ///
    /// Nothing irreversible runs unless the write returned `Ok` — the
    /// ordering rule that exists because doing it the other way round
    /// cost a real user 37 hand-written binds.
    fn save(&mut self, tab: Tab) -> Task<Message> {
        if self.write_store(tab) { self.apply_task(tab) } else { Task::none() }
    }

    /// The first half of [`save`](Self::save): writes the tab's TOML, and
    /// says whether it was written. A `false` has already been told to the
    /// person, on the page that tab says things on.
    fn write_store(&mut self, tab: Tab) -> bool {
        if let Some(reason) = self.store_unreadable.clone() {
            self.forget_retire(tab);
            self.fail(
                tab,
                format!(
                    "Not saving — a settings file couldn't be read, and overwriting \
                     it would lose whatever is in it. ({reason})"
                ),
            );
            return false;
        }
        let result = match tab {
            Tab::Wallpaper => hyprforge_ecosystem::storage::save(&wallpaper_toml(), &self.wallpapers),
            Tab::NightLight => hyprforge_ecosystem::storage::save(&sunset_toml(), &self.sunset),
            Tab::Idle => hyprforge_ecosystem::storage::save(&idle_toml(), &self.idle),
            Tab::ScreenSharing => {
                hyprforge_ecosystem::storage::save(&portal_toml(), &self.portal)
            }
        };
        // The wallpaper is also the auth screens' background, so saving
        // it has to reach them too. Doing this only in Appearance is how
        // the lock screen ends up showing last week's wallpaper.
        if result.is_ok() && tab == Tab::Wallpaper {
            crate::look::republish();
        }
        if let Err(e) = result {
            self.fail(tab, e.to_string());
            self.forget_retire(tab);
            return false;
        }
        self.status = None;
        true
    }

    /// The second half of [`save`](Self::save): hands the written store to
    /// its daemon, off the window's thread.
    fn apply_task(&self, tab: Tab) -> Task<Message> {
        let hypr = hyprforge_core::paths::hypr_config_dir();
        let generated_dir = hyprforge_core::paths::hypr_hyprforge_dir();
        match tab {
            Tab::Wallpaper => {
                let settings = self.wallpapers.clone();
                Task::perform(
                    apply_wallpapers(
                        hyprforge_ecosystem::wallpaper::generated_path(),
                        hyprforge_ecosystem::wallpaper::hyprpaper_conf_path(),
                        settings,
                    ),
                    move |r| Message::Applied(tab, r),
                )
            }
            Tab::NightLight => {
                let settings = self.sunset.clone();
                Task::perform(
                    apply_sunset(generated_dir.join("sunset.conf"), hypr.join("hyprsunset.conf"), settings),
                    move |r| Message::Applied(tab, r),
                )
            }
            Tab::Idle => {
                let settings = self.idle.clone();
                Task::perform(
                    apply_idle(generated_dir.join("idle.conf"), hypr.join("hypridle.conf"), settings),
                    move |r| Message::Applied(tab, r),
                )
            }
            Tab::ScreenSharing => {
                let settings = self.portal.clone();
                Task::perform(
                    apply_portal(generated_dir.join("xdph.conf"), hypr.join("xdph.conf"), settings),
                    move |r| Message::Applied(tab, r),
                )
            }
        }
    }

    /// Says a save or apply of `tab` failed, where that tab says things:
    /// Sharing on its own page, the other three in the banner their old
    /// pages draw.
    fn fail(&mut self, tab: Tab, reason: String) {
        if tab == Tab::ScreenSharing {
            self.sharing_error = Some(reason);
        } else {
            self.error = Some(reason);
        }
    }

    /// Says Import went wrong, where its tab says things: under Sharing's
    /// Import row, or in the old pages' banner.
    fn import_failed(&mut self, tab: Tab, reason: String) {
        if tab == Tab::ScreenSharing {
            self.import_problem = Some(reason);
        } else {
            self.error = Some(reason);
        }
    }

    /// Drops a retire this tab's save was carrying, because that save will
    /// never report success. Another tab's pending retire is left alone.
    fn forget_retire(&mut self, tab: Tab) {
        if self.pending_retire.as_ref().is_some_and(|(t, _, _)| *t == tab) {
            self.pending_retire = None;
        }
    }

    /// Which of the daemons' own config files this tab adopts from.
    fn daemon_config_path(tab: Tab) -> PathBuf {
        let hypr = hyprforge_core::paths::hypr_config_dir();
        match tab {
            Tab::Wallpaper => hyprforge_ecosystem::wallpaper::hyprpaper_conf_path(),
            Tab::NightLight => hypr.join("hyprsunset.conf"),
            Tab::Idle => hypr.join("hypridle.conf"),
            Tab::ScreenSharing => hypr.join("xdph.conf"),
        }
    }

    /// Reads the current tab's daemon config and builds the review.
    ///
    /// Everything Hyprforge itself generated is excluded, by ignoring the
    /// `source =` line's contents entirely — the parser reports sourced
    /// paths rather than following them, so what comes back is only what
    /// the user wrote. Following them would re-import the app's own
    /// output, the same self-import trap the Lua flows avoid by skipping
    /// `hypr_hyprforge_dir()`.
    ///
    /// A missing file is first run and reviews as empty. A file that is
    /// there and will not read is an `Err`, never an empty review: "you
    /// have nothing to import" would be a claim about a file nobody read.
    fn read_daemon_config(&self) -> Result<AdoptReview, String> {
        let tab = self.tab;
        let path = Self::daemon_config_path(tab);
        let contents = match std::fs::read_to_string(&path) {
            Ok(contents) => contents,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("Couldn't read {}: {e}", path.display())),
        };
        let document = hyprforge_core::hyprlang::parse(&contents);

        let mut candidates = Vec::new();
        let mut problems;
        match tab {
            Tab::Wallpaper => {
                let review = import::wallpaper(&document);
                problems = review.problems;
                for found in review.items {
                    candidates.push(AdoptCandidate {
                        checked: found.is_faithful(),
                        item: AdoptItem::Wallpaper(found.value),
                        dropped: found.dropped,
                        line: found.line,
                        end_line: found.end_line,
                    });
                }
            }
            Tab::ScreenSharing => {
                let review = import::portal(&document);
                problems = review.problems;
                for found in review.items {
                    candidates.push(AdoptCandidate {
                        checked: found.is_faithful(),
                        item: AdoptItem::Portal(found.value),
                        dropped: found.dropped,
                        line: found.line,
                        end_line: found.end_line,
                    });
                }
            }
            Tab::NightLight => {
                let (_, review) = import::sunset(&document);
                problems = review.problems;
                for found in review.items {
                    candidates.push(AdoptCandidate {
                        checked: found.is_faithful(),
                        item: AdoptItem::Profile(found.value),
                        dropped: found.dropped,
                        line: found.line,
                        end_line: found.end_line,
                    });
                }
            }
            Tab::Idle => {
                let (general, review) = import::idle(&document);
                problems = review.problems;
                if let Some(found) = general {
                    candidates.push(AdoptCandidate {
                        checked: found.is_faithful(),
                        item: AdoptItem::IdleGeneral(found.value),
                        dropped: found.dropped,
                        line: found.line,
                        end_line: found.end_line,
                    });
                }
                for found in review.items {
                    candidates.push(AdoptCandidate {
                        checked: found.is_faithful(),
                        item: AdoptItem::Listener(found.value),
                        dropped: found.dropped,
                        line: found.line,
                        end_line: found.end_line,
                    });
                }
            }
        }
        problems.sort_by_key(|(line, _)| *line);
        Ok(AdoptReview { tab, path, candidates, problems })
    }

    /// Merges the ticked candidates into the store and saves.
    ///
    /// Appends rather than replaces. The user may already have set
    /// something up in the app before importing, and discarding it
    /// because they pressed Import would be the app deciding their work
    /// was not worth keeping. The exception is the idle `general` block,
    /// which is a single record rather than a list.
    fn adopt_confirmed(&mut self) -> Task<Message> {
        let Some(review) = self.adopt.take() else {
            return Task::none();
        };
        let tab = review.tab;
        let mut ranges = Vec::new();
        let mut adopted = 0;

        for candidate in review.candidates.iter().filter(|c| c.checked) {
            adopted += 1;
            // Only a candidate that round-trips exactly may have its
            // original lines stood down. One with a key this app cannot
            // model is still adoptable — narrower, but the user asked —
            // and its original stays live so nothing is lost.
            if candidate.is_faithful() {
                ranges.push((candidate.line, candidate.end_line));
            }
            match candidate.item.clone() {
                AdoptItem::Wallpaper(entry) => self.wallpapers.entries.push(entry),
                AdoptItem::Profile(profile) => self.sunset.profiles.push(profile),
                AdoptItem::Listener(listener) => self.idle.listeners.push(listener),
                AdoptItem::IdleGeneral(general) => self.idle.general = general,
                // A single settings block, not a list: adopting replaces
                // rather than appends, because there is only ever one.
                AdoptItem::Portal(settings) => self.portal = settings,
            }
        }

        if adopted == 0 {
            self.status = Some("Nothing was ticked, so nothing changed.".into());
            return Task::none();
        }
        self.pending_retire = (!ranges.is_empty()).then_some((tab, review.path, ranges));
        self.save(tab)
    }

    /// Comments out the lines of everything just adopted.
    ///
    /// Refuses unless the `.hyprforge.bak` copy of the file exists and
    /// reads back — the backup is the user's way out, and standing their
    /// settings down without one is not a trade this app gets to make on
    /// their behalf. A failure here is reported and leaves the config
    /// duplicated, which is noisy but working.
    fn retire_adopted(&mut self, path: &Path, ranges: &[(usize, usize)]) {
        let backup = path.with_extension(format!(
            "{}.hyprforge.bak",
            path.extension().and_then(|e| e.to_str()).unwrap_or("conf")
        ));
        let tab = self.tab;
        if std::fs::read_to_string(&backup).is_err() {
            self.import_failed(tab, format!(
                "Imported, but {} still has the original settings in it —                  there's no backup at {}, and this won't comment them out                  without one. hypridle and friends will see both copies                  until you remove them by hand.",
                path.display(),
                backup.display()
            ));
            return;
        }
        let Ok(contents) = std::fs::read_to_string(path) else {
            self.import_failed(tab, format!("Imported, but couldn't re-read {}.", path.display()));
            return;
        };
        let note = format!(
            "now in Hyprforge Settings → {} (original in {})",
            self.tab.label(),
            backup.file_name().and_then(|n| n.to_str()).unwrap_or("the .hyprforge.bak file")
        );
        let retired = hyprforge_core::hyprlang::retire(&contents, ranges, &note);
        if let Err(e) = hyprforge_paths::write_atomic(path, &retired) {
            self.import_failed(tab, format!("Imported, but couldn't update {}: {e}", path.display()));
        }
    }

    /// Parses the open tab's pending drafts into the store, then saves it.
    ///
    /// Only this tab's: the drafts of all four tabs share one map, but each
    /// page's Apply is that page's. Another tab's drafts stay drafts, with
    /// their dot, until its own page is applied — an Apply on Sharing that
    /// also rewrote the wallpaper (and told hyprpaper) would be changes
    /// nobody was looking at.
    ///
    /// A field that doesn't parse keeps what was typed and reports it;
    /// the ones that do parse still apply, so one typo doesn't discard
    /// everything else.
    ///
    /// If the write fails, the store goes back to what it was and the drafts
    /// come back: nothing was saved, so the page must go on showing the
    /// choices as waiting, with the failure, and Apply must be pressable
    /// again. Applying a draft into the store before the write, and dropping
    /// it, would show an unsaved value as the stored one.
    fn commit(&mut self) -> Task<Message> {
        let tab = self.tab;
        let pending: Vec<((usize, Field), String)> = self
            .drafts
            .iter()
            .filter(|((_, field), _)| field.tab() == tab)
            .map(|(k, v)| (*k, v.clone()))
            .collect();
        if pending.is_empty() {
            return Task::none();
        }
        // A new try starts without the last one's failure on the page: it
        // comes back, with its own reason, if this one fails too.
        if tab == Tab::ScreenSharing {
            self.sharing_error = None;
            self.sharing_apply_error = None;
        }
        let before = self.stored(tab);
        let mut taken: Vec<((usize, Field), String)> = Vec::new();
        let mut bad = Vec::new();
        for ((index, field), raw) in pending {
            if self.apply_draft(index, field, &raw) {
                self.drafts.remove(&(index, field));
                taken.push(((index, field), raw));
            } else {
                bad.push(raw.trim().to_string());
            }
        }
        self.error = (!bad.is_empty())
            .then(|| format!("Couldn't read: {}. Everything else was saved.", bad.join(", ")));
        if taken.is_empty() {
            return Task::none();
        }
        if self.write_store(tab) {
            self.apply_task(tab)
        } else {
            self.restore(before);
            self.drafts.extend(taken);
            Task::none()
        }
    }

    /// A copy of one tab's stored settings, to put back if a save fails.
    fn stored(&self, tab: Tab) -> Stored {
        match tab {
            Tab::Wallpaper => Stored::Wallpaper(self.wallpapers.clone()),
            Tab::NightLight => Stored::NightLight(self.sunset.clone()),
            Tab::Idle => Stored::Idle(self.idle.clone()),
            Tab::ScreenSharing => Stored::ScreenSharing(self.portal.clone()),
        }
    }

    fn restore(&mut self, stored: Stored) {
        match stored {
            Stored::Wallpaper(v) => self.wallpapers = v,
            Stored::NightLight(v) => self.sunset = v,
            Stored::Idle(v) => self.idle = v,
            Stored::ScreenSharing(v) => self.portal = v,
        }
    }

    /// Drops the drafts belonging to a removed row, and shifts the ones
    /// after it down.
    ///
    /// Removing row 1 makes row 2 become row 1, so a draft keyed to index
    /// 2 would reappear against a different row's values. Only this tab's
    /// fields move — the three lists share one map but have separate
    /// indices.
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

    /// `true` if the value was understood and stored.
    fn apply_draft(&mut self, index: usize, field: Field, raw: &str) -> bool {
        let text = raw.trim().to_string();
        match field {
            // Empty is a value here, not a missing one: it means "leave
            // the portal's own default", which is different from every
            // number the field can hold — 0 included, since 0 is "no
            // limit at all".
            Field::MaxFps => {
                if text.is_empty() {
                    self.portal.max_fps = None;
                    return true;
                }
                match text.parse() {
                    Ok(fps) => {
                        self.portal.max_fps = Some(fps);
                        true
                    }
                    Err(_) => false,
                }
            }
            Field::PickerBinary => {
                self.portal.custom_picker_binary = text;
                true
            }
            // The switches and the pointer hold their draft as the word the
            // stored value is spelled with, so Apply reads it back the same
            // way whichever page it was changed on.
            Field::AllowToken | Field::ForceShm => {
                let on = match text.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return false,
                };
                if field == Field::AllowToken {
                    self.portal.allow_token_by_default = on;
                } else {
                    self.portal.force_shm = on;
                }
                true
            }
            Field::CursorMode => match cursor_from_word(&text) {
                Some(mode) => {
                    self.portal.cursor_mode = mode;
                    true
                }
                None => false,
            },
            Field::Monitor | Field::Path => {
                let Some(e) = self.wallpapers.entries.get_mut(index) else {
                    return true;
                };
                if field == Field::Monitor {
                    e.monitor = text;
                } else {
                    e.path = text;
                }
                true
            }
            Field::Timeout => {
                let Some(e) = self.wallpapers.entries.get_mut(index) else {
                    return true;
                };
                if text.is_empty() {
                    e.timeout = None;
                    return true;
                }
                match text.parse::<u32>() {
                    Ok(v) if v > 0 => {
                        e.timeout = Some(v);
                        true
                    }
                    _ => false,
                }
            }
            Field::Time => {
                let Some(p) = self.sunset.profiles.get_mut(index) else {
                    return true;
                };
                if sunset::parse_time(&text).is_none() {
                    return false;
                }
                p.time = text;
                true
            }
            Field::Temperature => {
                let Some(p) = self.sunset.profiles.get_mut(index) else {
                    return true;
                };
                match text.parse::<i64>() {
                    Ok(v) if (sunset::MIN_TEMPERATURE..=sunset::MAX_TEMPERATURE).contains(&v) => {
                        p.temperature = v;
                        true
                    }
                    _ => false,
                }
            }
            Field::Gamma => {
                let Some(p) = self.sunset.profiles.get_mut(index) else {
                    return true;
                };
                match text.parse::<f64>() {
                    Ok(v) if v.is_finite() && v > 0.0 => {
                        p.gamma = v;
                        true
                    }
                    _ => false,
                }
            }
            Field::IdleTimeout => {
                let Some(l) = self.idle.listeners.get_mut(index) else {
                    return true;
                };
                match text.parse::<u32>() {
                    Ok(v) if v > 0 => {
                        l.timeout = v;
                        true
                    }
                    _ => false,
                }
            }
            Field::OnTimeout | Field::OnResume => {
                let Some(l) = self.idle.listeners.get_mut(index) else {
                    return true;
                };
                // Verbatim, not trimmed of interior anything: these are
                // shell commands and Hyprforge never runs them itself.
                if field == Field::OnTimeout {
                    l.on_timeout = raw.trim().to_string();
                } else {
                    l.on_resume = raw.trim().to_string();
                }
                true
            }
            _ => true,
        }
    }
}

impl SettingsModule for DesktopModule {
    type Message = Message;

    /// No preview. Discard only while a Sharing page is open and has
    /// changes: its rows are single values a draft can be dropped from. The
    /// other tabs' drafts sit beside rows added or removed at once (a
    /// wallpaper entry, a listener), which dropping drafts would not take
    /// back — a Discard there would say more than it does.
    fn pending(&self) -> Option<crate::module::Pending<Message>> {
        // The open tab's drafts only: the bar speaks for the page on screen,
        // and Apply writes just that page's (`commit`). Sharing and More
        // sharing settings are one tab, so they are counted together.
        let waiting = self.drafts.keys().filter(|(_, field)| field.tab() == self.tab).count();
        (waiting > 0).then(|| crate::module::Pending {
            summary: hyprforge_ui::widgets::pending_label(waiting),
            preview: None,
            apply: Message::Commit,
            discard: (self.tab == Tab::ScreenSharing && self.has_pending(Tab::ScreenSharing))
                .then_some(Message::DiscardSharing),
        })
    }


    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::TabSelected(tab) => {
                self.tab = tab;
                Task::none()
            }
            Message::Loaded(loaded) => {
                self.images = loaded.images;
                self.monitors = loaded.monitors;
                Task::none()
            }
            Message::WallpaperAdded => {
                // A new entry starts as the fallback with no image, which
                // `invalid()` reports until it's given one — better than
                // inventing a path the user didn't choose.
                self.wallpapers.entries.push(wallpaper::Entry::default());
                Task::none()
            }
            Message::WallpaperRemoved(i) => {
                if i < self.wallpapers.entries.len() {
                    self.wallpapers.entries.remove(i);
                    self.reindex_drafts(Tab::Wallpaper, i);
                }
                self.save(Tab::Wallpaper)
            }
            Message::WallpaperChanged(i, field, value) => {
                if field == Field::FitMode {
                    if let (Some(e), Some(mode)) = (
                        self.wallpapers.entries.get_mut(i),
                        wallpaper::FitMode::parse(&value),
                    ) {
                        e.fit_mode = mode;
                        return self.save(Tab::Wallpaper);
                    }
                    return Task::none();
                }
                // A picked path or monitor is a complete decision, so it
                // saves; typed text waits for Apply.
                if matches!(field, Field::Path | Field::Monitor) {
                    self.apply_draft(i, field, &value);
                    self.drafts.remove(&(i, field));
                    return self.save(Tab::Wallpaper);
                }
                self.drafts.insert((i, field), value);
                Task::none()
            }
            Message::WallpaperToggled(i, field, on) => {
                if let Some(e) = self.wallpapers.entries.get_mut(i) {
                    match field {
                        Field::RandomOrder => e.random_order = on,
                        Field::Recursive => e.recursive = on,
                        _ => {}
                    }
                }
                self.save(Tab::Wallpaper)
            }
            Message::SplashToggled(on) => {
                self.wallpapers.splash = Some(on);
                self.save(Tab::Wallpaper)
            }
            Message::ProfileAdded => {
                self.sunset.profiles.push(sunset::Profile::default());
                Task::none()
            }
            Message::ProfileRemoved(i) => {
                if i < self.sunset.profiles.len() {
                    self.sunset.profiles.remove(i);
                    self.reindex_drafts(Tab::NightLight, i);
                }
                self.save(Tab::NightLight)
            }
            Message::ProfileChanged(i, field, value) => {
                self.drafts.insert((i, field), value);
                Task::none()
            }
            Message::ProfileToggled(i, field, on) => {
                if let (Some(p), Field::Identity) = (self.sunset.profiles.get_mut(i), field) {
                    p.identity = on;
                }
                self.save(Tab::NightLight)
            }
            Message::ListenerAdded => {
                self.idle.listeners.push(idle::Listener {
                    timeout: 300,
                    ..idle::Listener::default()
                });
                Task::none()
            }
            Message::ListenerRemoved(i) => {
                if i < self.idle.listeners.len() {
                    self.idle.listeners.remove(i);
                    self.reindex_drafts(Tab::Idle, i);
                }
                self.save(Tab::Idle)
            }
            Message::ListenerChanged(i, field, value) => {
                self.drafts.insert((i, field), value);
                Task::none()
            }
            Message::ListenerSecondSaveDropped(i) => {
                let Some(fixed) = self.idle.without_second_save(i) else {
                    return Task::none();
                };
                self.idle = fixed;
                // A draft of the old command would put the save back on
                // the next Enter.
                self.drafts.remove(&(i, Field::OnTimeout));
                self.save(Tab::Idle)
            }
            Message::ListenerToggled(i, field, on) => {
                if let (Some(l), Field::IgnoreInhibit) = (self.idle.listeners.get_mut(i), field) {
                    l.ignore_inhibit = on;
                }
                self.save(Tab::Idle)
            }
            Message::GeneralCommandChanged(field, value) => {
                self.idle.general.set_command(field, value);
                // Saved here, like every sibling in this match. It used
                // to return `Task::none()` and record no draft either —
                // and `commit` builds its work list from `self.drafts`
                // alone, so Enter and the Apply button were both no-ops
                // and the text simply sat on screen looking saved.
                //
                // These are the idle daemon's `lock_cmd` and
                // `before_sleep_cmd`. Silently not saving the second one
                // is a machine that suspends unlocked.
                self.save(Tab::Idle)
            }
            Message::InhibitToggled(field, on) => {
                match field {
                    "ignore_dbus_inhibit" => self.idle.general.ignore_dbus_inhibit = on,
                    "ignore_systemd_inhibit" => self.idle.general.ignore_systemd_inhibit = on,
                    "ignore_wayland_inhibit" => self.idle.general.ignore_wayland_inhibit = on,
                    _ => {}
                }
                self.save(Tab::Idle)
            }
            Message::Commit => self.commit(),
            Message::RestartIdle => {
                match apply::restart_idle() {
                    Ok(()) => {
                        self.idle_needs_restart = false;
                        self.status = Some("hypridle restarted — your idle settings are live.".into());
                        self.error = None;
                    }
                    Err(e) => self.error = Some(format!("Couldn't restart hypridle: {e}")),
                }
                Task::none()
            }
            // Every Sharing row waits for Apply: a change here is a draft and
            // nothing on disk moves. (Before the redesign the two switches
            // and the pointer saved at once, and only the typed fields
            // waited.)
            Message::PortalChanged(field, value) => {
                self.set_sharing_draft(field, value);
                Task::none()
            }
            Message::PortalToggled(field, on) => {
                if matches!(field, Field::AllowToken | Field::ForceShm) {
                    self.set_sharing_draft(field, on.to_string());
                }
                Task::none()
            }
            Message::PortalCursorMode(mode) => {
                self.set_sharing_draft(Field::CursorMode, cursor_word(mode).to_string());
                Task::none()
            }
            Message::DiscardSharing => {
                self.drafts.retain(|(_, field), _| field.tab() != Tab::ScreenSharing);
                self.sharing_error = None;
                self.sharing_apply_error = None;
                Task::none()
            }
            Message::RestartPortal => {
                // Started by a press and nothing else: with no restart owed
                // there is no row to press, so a stray message is not one.
                if self.portal_restarting || !self.portal_needs_restart {
                    return Task::none();
                }
                self.portal_restarting = true;
                self.portal_restart_failed = None;
                Task::perform(restarted(self.restarter, self.restart_bound), Message::PortalRestarted)
            }
            Message::PortalRestarted(result) => {
                self.portal_restarting = false;
                match result {
                    Ok(()) => {
                        self.portal_needs_restart = false;
                        self.portal_restart_failed = None;
                    }
                    Err(reason) => self.portal_restart_failed = Some(reason),
                }
                Task::none()
            }
            Message::OpenMore => Task::none(),
            Message::Highlight(row) => reveal::start(&mut self.highlight, row, Message::OutlineEnded),
            Message::OutlineEnded(at) => {
                reveal::end(&mut self.highlight, at);
                Task::none()
            }
            Message::AdoptOpen => {
                self.status = None;
                self.import_problem = None;
                match self.read_daemon_config() {
                    Ok(review) => {
                        self.adopt = Some(review);
                        self.error = None;
                    }
                    Err(e) => {
                        self.adopt = None;
                        let tab = self.tab;
                        self.import_failed(tab, e);
                    }
                }
                Task::none()
            }
            Message::AdoptToggle(index, checked) => {
                if let Some(review) = &mut self.adopt {
                    if let Some(candidate) = review.candidates.get_mut(index) {
                        candidate.checked = checked;
                    }
                }
                Task::none()
            }
            Message::AdoptCancel => {
                self.adopt = None;
                self.import_problem = None;
                Task::none()
            }
            Message::AdoptConfirm => self.adopt_confirmed(),
            Message::NightLightTrayToggled(shown) => {
                if self.tray_prefs.is_err() {
                    // `night_light_tray_row` renders no checkbox while
                    // `tray_prefs` is `Err`, so a stray message here still
                    // must not turn an unreadable file into a freshly
                    // written default — the exact overwrite this field
                    // exists to prevent.
                    return Task::none();
                }
                // Read-modify-write, never a save of `tray_prefs`: that copy is
                // from when this page was built, and the Bluetooth
                // and Tray pages write this file too. Saving it put their
                // changes back — `prefs::update` reloads first and touches
                // only this one field.
                match hyprforge_tray::prefs::update(|p| p.night_light = shown) {
                    Ok(updated) => self.tray_prefs = Ok(updated),
                    Err(e) => self.error = Some(e.to_string()),
                }
                Task::none()
            }
            Message::KeepAwakeTrayToggled(shown) => {
                if self.tray_prefs.is_err() {
                    return Task::none();
                }
                // `prefs::update`, for the reason on `NightLightTrayToggled`.
                match hyprforge_tray::prefs::update(|p| p.keep_awake = shown) {
                    Ok(updated) => self.tray_prefs = Ok(updated),
                    Err(e) => self.error = Some(e.to_string()),
                }
                Task::none()
            }
            Message::Applied(tab, Ok(applied)) => {
                self.error = None;
                // Only now, once the store is written, the generated file
                // produced and the `source =` line installed. Retiring
                // before this point would stand the user's own settings
                // down in favour of a file that might not exist.
                if self.pending_retire.as_ref().is_some_and(|(t, _, _)| *t == tab) {
                    if let Some((_, path, ranges)) = self.pending_retire.take() {
                        self.retire_adopted(&path, &ranges);
                    }
                }
                self.idle_needs_restart =
                    tab == Tab::Idle && applied == Applied::NeedsRestart;
                // Only a Sharing apply says whether screen sharing is owed a
                // restart: an apply of Wallpaper, a minute later, must not
                // take the row away while screen sharing still runs on the
                // old settings. The row stays until the restart is done or
                // the app closes. "Couldn't tell whether it is running" is
                // owed one too: it may be running on the old settings, and
                // the row is what lets anyone do something about that.
                if tab == Tab::ScreenSharing {
                    self.sharing_error = None;
                    self.sharing_apply_error = None;
                    self.portal_needs_restart =
                        matches!(applied, Applied::NeedsRestart | Applied::DaemonUnknown);
                    // What is left to say is the Restart row, drawn from the
                    // flag above. The sentences below are the old pages'
                    // banner, and a banner on Wallpaper about screen
                    // sharing's daemon would be somebody else's news.
                    return Task::none();
                }
                match applied {
                    // Refusals are an error, not a status: the setting is
                    // saved but the screen did not change, and calling
                    // that "applied" is the failure this project keeps
                    // meeting.
                    Applied::PartlyRefused(refused) => {
                        self.status = None;
                        self.error = Some(format!(
                            "Saved, but the daemon wouldn't take: {}. \
                             Check the file still exists and is readable.",
                            refused.join(", ")
                        ));
                    }
                    Applied::Live => self.status = Some("Saved and applied.".into()),
                    // Only hypridle reaches here: screen sharing's restart is a
                    // row of its own page, and returned above.
                    Applied::NeedsRestart => {
                        self.status = Some(
                            "Saved. hypridle has no way to be told — restart it below to apply."
                                .into(),
                        )
                    }
                    Applied::DaemonNotRunning => {
                        self.status = Some(
                            "Saved. The daemon isn't running, so nothing changed on screen yet."
                                .into(),
                        )
                    }
                    // An error rather than a status, and worded as the
                    // uncertainty it is. "The daemon isn't running" would be
                    // a claim this code cannot make — the check itself is
                    // what failed — and if a daemon *is* running it is now
                    // ignoring settings the user was told were saved.
                    Applied::DaemonUnknown => {
                        self.status = None;
                        self.error = Some(
                            "Saved, but we couldn't tell whether the daemon is running,                              so it may not have picked the change up. Try again, or                              restart it below."
                                .into(),
                        )
                    }
                }
                Task::none()
            }
            Message::Applied(tab, Err(e)) => {
                // The adopted settings never reached the daemon, so the
                // originals are still the only copy that works.
                self.forget_retire(tab);
                self.status = None;
                // For Sharing the store was written, and what failed is
                // handing it to the portal's config: saved, not applied.
                if tab == Tab::ScreenSharing {
                    self.sharing_apply_error = Some(e);
                } else {
                    self.fail(tab, e);
                }
                Task::none()
            }
        }
    }

    fn view(&self, scale: FontScale) -> Element<'_, Message> {
        let mut content = column![].spacing(spacing::LG).width(Length::Fill);

        if let Some(reason) = &self.store_unreadable {
            content = content.push(section(
                "A settings file couldn't be read",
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

        // No tab row: Wallpaper, Night light, Idle & lock and Screen
        // sharing are sidebar pages of their own now, and the shell picks
        // the tab by sending `TabSelected`.

        // Offered only while no review is open, so the screen never shows
        // an Import button above a list the user is already reviewing.
        if let Some(review) = &self.adopt {
            content = content.push(self.adopt_view(review, scale));
        } else {
            let path = Self::daemon_config_path(self.tab);
            // Only when there is a file to read. Offering to import from
            // a config that doesn't exist is a button whose only outcome
            // is "nothing found".
            if path.is_file() {
                let name =
                    path.file_name().and_then(|n| n.to_str()).unwrap_or("config").to_string();
                content = content.push(
                    row![
                        secondary_button("Import from this daemon's own config")
                            .on_press(Message::AdoptOpen),
                        meta_text(
                            format!("Reads what you wrote by hand in {name}"),
                            12.0,
                            scale,
                        ),
                    ]
                    .spacing(spacing::MD)
                    .align_y(iced::Alignment::Center),
                );
            }
        }

        content = match self.tab {
            Tab::Wallpaper => content.push(self.wallpaper_view(scale)),
            Tab::NightLight => content.push(self.sunset_view(scale)),
            Tab::Idle => self.idle_view(content, scale),
            // Drawn by the shell's two Sharing pages (`sharing_page`,
            // `more_sharing_page`), never by this whole-module view.
            Tab::ScreenSharing => content,
        };

        // No scrollable of its own: the shell owns the page's one scroll
        // area, and a second one inside it scrolled the page twice.
        container(content).padding(spacing::LG).width(Length::Fill).into()
    }
}

impl DesktopModule {
    fn wallpaper_view(&self, scale: FontScale) -> Element<'_, Message> {
        let problems = self.wallpapers.invalid();
        let mut page = column![intro("A wallpaper with no monitor is the fallback: it covers every screen \
             that hasn't got one of its own, which is what makes a setup survive \
             plugging a different display in.",
            scale,
        )]
        .spacing(spacing::MD);

        for (i, entry) in self.wallpapers.entries.iter().enumerate() {
            let mut rows: Vec<Element<'_, Message>> = Vec::new();

            let monitors: Vec<String> = std::iter::once(ALL_MONITORS.to_string())
                .chain(self.monitors.iter().cloned())
                .collect();
            let selected = Some(if entry.is_fallback() {
                ALL_MONITORS.to_string()
            } else {
                entry.monitor.clone()
            });
            rows.push(setting_row(
                rows.len(),
                "Screen",
                None,
                dropdown(monitors, selected, move |choice: String| {
                    let value = if choice == ALL_MONITORS { String::new() } else { choice };
                    Message::WallpaperChanged(i, Field::Monitor, value)
                }, ControlWidth::M, scale),
                scale,
            ));

            let images = options_including(&self.images, &entry.path);
            rows.push(setting_row(
                rows.len(),
                "Image or folder",
                None,
                dropdown(
                    images,
                    Some(entry.path.clone()).filter(|p| !p.is_empty()),
                    move |choice: String| Message::WallpaperChanged(i, Field::Path, choice),
                    ControlWidth::L,
                    scale,
                ),
                scale,
            ));

            let modes: Vec<String> = wallpaper::FitMode::ALL.iter().map(|m| m.to_string()).collect();
            rows.push(setting_row(
                rows.len(),
                "Fit",
                None,
                dropdown(modes, Some(entry.fit_mode.to_string()), move |choice: String| {
                    Message::WallpaperChanged(i, Field::FitMode, choice)
                }, ControlWidth::M, scale),
                scale,
            ));

            // Only for a folder: these options mean nothing for one image,
            // and showing them would suggest a single image cycles.
            if entry.is_directory() {
                rows.push(setting_row(
                    rows.len(),
                    "Change every (seconds)",
                    None,
                    text_field("30", &self.draft(i, Field::Timeout, entry.timeout.map(|t| t.to_string()).unwrap_or_default()), ControlWidth::S, scale)
                        .on_input(move |v| Message::WallpaperChanged(i, Field::Timeout, v))
                        .on_submit(Message::Commit),
                    scale,
                ));
                rows.push(setting_row(
                    rows.len(),
                    "Shuffle",
                    None,
                    toggle(entry.random_order, scale)
                        .on_toggle(move |v| Message::WallpaperToggled(i, Field::RandomOrder, v)),
                    scale,
                ));
                rows.push(setting_row(
                    rows.len(),
                    "Include subfolders",
                    None,
                    toggle(entry.recursive, scale)
                        .on_toggle(move |v| Message::WallpaperToggled(i, Field::Recursive, v)),
                    scale,
                ));
            }

            let problem = problems.iter().find(|(index, _)| *index == i).map(|(_, p)| p.clone());
            let title = if entry.is_fallback() {
                format!("Wallpaper {} \u{b7} all screens", i + 1)
            } else {
                format!("Wallpaper {} \u{b7} {}", i + 1, entry.monitor)
            };
            page = page.push(entry_block(title, Message::WallpaperRemoved(i), rows, problem, None, scale));
        }

        page = page.push(secondary_button("Add a wallpaper").on_press(Message::WallpaperAdded));
        page = page.push(group(
            "Splash",
            vec![setting_row(
                0,
                "Show the Hyprland splash",
                None,
                toggle(self.wallpapers.splash.unwrap_or(true), scale).on_toggle(Message::SplashToggled),
                scale,
            )],
            scale,
        ));
        page.into()
    }

    /// The review shown between pressing Import and anything being
    /// written.
    ///
    /// Nothing here has touched the disk yet. That matters enough to say
    /// on screen: the user is about to have their own config file edited,
    /// and a review they can't tell is provisional isn't a review.
    fn adopt_view<'a>(&'a self, review: &'a AdoptReview, scale: FontScale) -> Element<'a, Message> {
        let name = review
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("the config file")
            .to_string();

        let mut body = column![].spacing(spacing::SM);

        if review.candidates.is_empty() && review.problems.is_empty() {
            body = body.push(scaled_text(
                format!("Nothing to import — {name} has no settings this screen owns."),
                13.0,
                scale,
            ));
            body = body.push(secondary_button("Close").on_press(Message::AdoptCancel));
            return section("Import", scale, body);
        }

        body = body.push(meta_text(
            format!(
                "Found in {name}. Nothing has been changed yet. What you tick is                  copied in here, and the lines it came from are commented out in                  {name} so the daemon doesn't act on both copies."
            ),
            12.0,
            scale,
        ));

        for (index, candidate) in review.candidates.iter().enumerate() {
            let mut entry = column![row![
                checkbox(candidate.checked)
                    .on_toggle(move |v| Message::AdoptToggle(index, v)),
                scaled_text(candidate.item.label(), 13.0, scale),
            ]
            .spacing(spacing::SM)
            .align_y(iced::Alignment::Center)]
            .spacing(spacing::XS);

            // Said plainly, because the consequence is specific: this one
            // is adoptable but would come in narrower than it is now, so
            // its original stays live and the user will have two.
            if !candidate.is_faithful() {
                entry = entry.push(meta_text(
                    format!(
                        "line {}: this screen can't represent {} — import it and the                          original stays in {name} as well, so you'd have both.",
                        candidate.line,
                        candidate.dropped.join(", ")
                    ),
                    12.0,
                    scale,
                ));
            }
            body = body.push(entry);
        }

        if !review.problems.is_empty() {
            body = body.push(divider());
            body = body.push(scaled_text(
                format!("Some of {name} couldn't be read, so it isn't listed above:"),
                13.0,
                scale,
            ));
            for (line, why) in &review.problems {
                body = body.push(meta_text(format!("line {line}: {why}"), 12.0, scale));
            }
        }

        let ticked = review.candidates.iter().filter(|c| c.checked).count();
        body = body.push(divider());
        body = body.push(
            row![
                primary_button("Import what's ticked").on_press(Message::AdoptConfirm),
                secondary_button("Cancel").on_press(Message::AdoptCancel),
                meta_text(format!("{ticked} of {} ticked", review.candidates.len()), 12.0, scale),
            ]
            .spacing(spacing::MD)
            .align_y(iced::Alignment::Center),
        );

        section("Import", scale, body)
    }

    // --- Sharing ---------------------------------------------------------
    //
    // Two pages of the shell's own, Sharing and More sharing settings, drawn
    // from this module's rows. Every row on both waits for Apply — they are
    // drafts in the one map the other pages' drafts are in, told apart by
    // their field — and the one Apply bar applies them with whatever else is
    // waiting. Applying never restarts screen sharing: a restart ends a share
    // that is running, so it is a row the person presses.

    /// A Sharing field as the store holds it, spelled the way its draft is,
    /// so that "the draft is what is stored" is a comparison of two strings.
    fn stored_text(&self, field: Field) -> String {
        match field {
            Field::AllowToken => self.portal.allow_token_by_default.to_string(),
            Field::ForceShm => self.portal.force_shm.to_string(),
            Field::CursorMode => cursor_word(self.portal.cursor_mode).to_string(),
            Field::MaxFps => FrameRate::new(self.portal.max_fps).text(),
            Field::PickerBinary => self.portal.custom_picker_binary.trim().to_string(),
            _ => String::new(),
        }
    }

    /// A Sharing row's draft, or what is stored when there is none.
    fn shown_text(&self, field: Field) -> String {
        self.drafts.get(&(0, field)).cloned().unwrap_or_else(|| self.stored_text(field))
    }

    /// Records a Sharing row's new value as a draft — or, when it is what is
    /// stored already, takes the draft away: a switch pressed twice is not a
    /// change, and an Apply bar for it would be a claim about nothing.
    fn set_sharing_draft(&mut self, field: Field, raw: String) {
        if field.tab() != Tab::ScreenSharing {
            return;
        }
        let stored = self.stored_text(field);
        let unchanged = if field == Field::PickerBinary { raw.trim() == stored } else { raw == stored };
        if unchanged {
            self.drafts.remove(&(0, field));
        } else {
            self.drafts.insert((0, field), raw);
        }
    }

    fn flag(&self, field: Field) -> bool {
        self.shown_text(field) == "true"
    }

    fn pointer(&self) -> Pointer {
        Pointer(cursor_from_word(&self.shown_text(Field::CursorMode)).unwrap_or(self.portal.cursor_mode))
    }

    fn frame_rate(&self) -> FrameRate {
        FrameRate::from_text(&self.shown_text(Field::MaxFps)).unwrap_or(FrameRate::new(self.portal.max_fps))
    }

    /// What the library says is wrong with the value a row shows, as
    /// sentences. Asked of that one value alone: `invalid()` does not say
    /// which field a problem is about, and a settings struct holding only
    /// this row's value can have no problem but this row's.
    fn sharing_problems(&self, row: Row) -> Vec<String> {
        let only = match row {
            Row::FrameRate => portal::Settings { max_fps: self.frame_rate().stored(), ..Default::default() },
            Row::Picker => portal::Settings {
                custom_picker_binary: self.shown_text(Field::PickerBinary),
                ..Default::default()
            },
            _ => return Vec::new(),
        };
        only.invalid().into_iter().map(|(_, problem)| sentence(&problem)).collect()
    }

    /// One Sharing row: its label, the lines under it and its control. The
    /// config key is a mono line, only while config names are shown.
    #[allow(clippy::too_many_arguments)]
    fn sharing_row<'a>(
        &self,
        row: Row,
        label: &'static str,
        note: Option<&'static str>,
        key: &'static str,
        control: Element<'a, Message>,
        scale: FontScale,
        names: bool,
        now: Instant,
    ) -> Element<'a, Message> {
        let mut lines: Vec<Element<'a, Message>> = Vec::new();
        if let Some(note) = note {
            lines.push(hint_text(note, scale).into());
        }
        for problem in self.sharing_problems(row) {
            lines.push(warning_hint(&problem, scale));
        }
        if names {
            lines.push(config_line(key, scale).into());
        }
        let mut line = SettingRow::new(label, scale).control(control);
        if let Some(hint) = stacked(lines) {
            line = line.hint(hint);
        }
        reveal::outline(line.into(), reveal::is_outlined(&self.highlight, row, now))
    }

    /// Sharing's two everyday choices.
    pub(crate) fn sharing_rows(&self, scale: FontScale, names: bool, now: Instant) -> Vec<Element<'_, Message>> {
        let remember = toggle(self.flag(Field::AllowToken), scale)
            .on_toggle(|on| Message::PortalToggled(Field::AllowToken, on))
            .into();
        let pointer = dropdown(
            Pointer::ALL,
            Some(self.pointer()),
            |chosen: Pointer| Message::PortalCursorMode(chosen.0),
            ControlWidth::M,
            scale,
        );
        vec![
            self.sharing_row(Row::AllowToken, ALLOW_TOKEN, None, KEY_ALLOW_TOKEN, remember, scale, names, now),
            self.sharing_row(Row::Pointer, POINTER, None, KEY_POINTER, pointer, scale, names, now),
        ]
    }

    /// What More sharing settings holds: the frame rate, the program that
    /// asks what to share, and the slower capture path.
    pub(crate) fn more_sharing_rows(&self, scale: FontScale, names: bool, now: Instant) -> Vec<Element<'_, Message>> {
        let frame = dropdown(
            FrameRate::choices(self.frame_rate()),
            Some(self.frame_rate()),
            |chosen: FrameRate| Message::PortalChanged(Field::MaxFps, chosen.text()),
            ControlWidth::M,
            scale,
        );
        // The placeholder is the program the portal runs when nothing is
        // named: an empty field is a real choice, and says what it means.
        let picker = text_field(
            portal::DEFAULT_PICKER,
            &self.shown_text(Field::PickerBinary),
            ControlWidth::L,
            scale,
        )
        .on_input(|typed| Message::PortalChanged(Field::PickerBinary, typed))
        .into();
        let slow = toggle(self.flag(Field::ForceShm), scale)
            .on_toggle(|on| Message::PortalToggled(Field::ForceShm, on))
            .into();
        vec![
            self.sharing_row(Row::FrameRate, FRAME_RATE, None, KEY_FRAME_RATE, frame, scale, names, now),
            self.sharing_row(Row::Picker, PICKER, None, KEY_PICKER, picker, scale, names, now),
            self.sharing_row(Row::SlowCapture, SLOW_CAPTURE, Some(SLOW_CAPTURE_NOTE), KEY_SLOW_CAPTURE, slow, scale, names, now),
        ]
    }

    /// "Screen sharing is still using the old settings", while it is — and
    /// what pressing Restart costs, said before it is pressed. The row stays
    /// across leaving the page and coming back: the flag it is drawn from
    /// lives here, until the restart is done or the app closes.
    fn restart_row(&self, scale: FontScale, names: bool) -> Option<Element<'_, Message>> {
        if !self.portal_needs_restart {
            return None;
        }
        let mut lines: Vec<Element<'_, Message>> = Vec::new();
        match &self.portal_restart_failed {
            Some(reason) => {
                lines.push(warning_hint(RESTART_FAILED, scale));
                if names {
                    lines.push(config_line(first_line(reason), scale).into());
                }
            }
            None => lines.push(hint_text(RESTART_COST, scale).into()),
        }
        let verb = secondary_button(if self.portal_restarting { "Restarting\u{2026}" } else { "Restart" })
            .on_press_maybe((!self.portal_restarting).then_some(Message::RestartPortal));
        let mut line = SettingRow::new(RESTART_LABEL, scale).control(verb);
        if let Some(hint) = stacked(lines) {
            line = line.hint(hint);
        }
        Some(line.into())
    }

    /// The one row a failed save or apply leaves at the top of both pages.
    fn save_failed_row(&self, scale: FontScale, names: bool) -> Option<Element<'_, Message>> {
        // Not written, or written and not handed to the portal's config: two
        // different things to be told, and the first one wins.
        let (said, reason) = match (&self.sharing_error, &self.sharing_apply_error) {
            (Some(reason), _) => (SAVE_FAILED, reason),
            (None, Some(reason)) => (APPLY_FAILED, reason),
            (None, None) => return None,
        };
        let mut line = SettingRow::new(said, scale);
        if names {
            line = line.hint(config_line(first_line(reason), scale));
        }
        Some(setting_list(vec![line.into()]).into())
    }

    /// The row that replaces every row when `screen-sharing.toml` will not
    /// read: saying so, with the reason underneath. Nothing is drawn that
    /// could be changed, so nothing can be applied over the file.
    fn unreadable_row(&self, scale: FontScale) -> Option<Element<'_, Message>> {
        let why = self.sharing_unreadable.as_ref()?;
        let line = SettingRow::new(UNREADABLE, scale).hint(hint_text(why.clone(), scale));
        Some(setting_list(vec![line.into()]).into())
    }

    /// "Import from this daemon's own config", as before, and the review it
    /// opens. Only while `xdph.conf` is there to read, and never over an
    /// unreadable store (which Apply would refuse to write to anyway).
    fn import_block(&self, scale: FontScale) -> Option<Element<'_, Message>> {
        let mut block = column![].spacing(spacing::SM);
        let mut drawn = false;
        if let Some(review) = self.adopt.as_ref().filter(|r| r.tab == Tab::ScreenSharing) {
            block = block.push(self.adopt_view(review, scale));
            drawn = true;
        } else {
            let path = Self::daemon_config_path(Tab::ScreenSharing);
            if path.is_file() {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("config").to_string();
                block = block.push(
                    row![
                        secondary_button("Import from this daemon's own config").on_press(Message::AdoptOpen),
                        meta_text(format!("Reads what you wrote by hand in {name}"), 12.0, scale),
                    ]
                    .spacing(spacing::MD)
                    .align_y(iced::Alignment::Center),
                );
                drawn = true;
            }
        }
        if let Some(problem) = &self.import_problem {
            block = block.push(warning_hint(problem, scale));
            drawn = true;
        }
        drawn.then(|| block.into())
    }

    /// Sharing: the link to the rest at the top, the two everyday choices,
    /// and after an Apply the row that restarts screen sharing — each its own
    /// list, a gap apart.
    pub(crate) fn sharing_page(&self, scale: FontScale, names: bool, now: Instant) -> Element<'_, Message> {
        let mut blocks: Vec<Element<'_, Message>> = Vec::new();
        if let Some(unreadable) = self.unreadable_row(scale) {
            blocks.push(unreadable);
            return stacked_lists(blocks, scale);
        }
        blocks.extend(self.save_failed_row(scale, names));
        blocks.push(
            setting_list(vec![LinkRow::new(Page::MoreSharingSettings.title(), Message::OpenMore, scale)
                .waiting(self.sharing_pending(true))
                .into()])
            .into(),
        );
        blocks.push(setting_list(self.sharing_rows(scale, names, now)).into());
        if let Some(restart) = self.restart_row(scale, names) {
            blocks.push(setting_list(vec![restart]).into());
        }
        blocks.extend(self.import_block(scale));
        stacked_lists(blocks, scale)
    }

    /// More sharing settings: the frame rate, the picker and the slower
    /// capture path, under the same failed-save row and the same restart row
    /// as Sharing — an Apply from either page is owed the same restart.
    pub(crate) fn more_sharing_page(&self, scale: FontScale, names: bool, now: Instant) -> Element<'_, Message> {
        let mut blocks: Vec<Element<'_, Message>> = Vec::new();
        if let Some(unreadable) = self.unreadable_row(scale) {
            blocks.push(unreadable);
            return stacked_lists(blocks, scale);
        }
        blocks.extend(self.save_failed_row(scale, names));
        blocks.push(setting_list(self.more_sharing_rows(scale, names, now)).into());
        if let Some(restart) = self.restart_row(scale, names) {
            blocks.push(setting_list(vec![restart]).into());
        }
        stacked_lists(blocks, scale)
    }

    /// What the search can bring into view on Sharing. Nothing while the file
    /// will not read: there is no row to arrive at.
    pub(crate) fn sharing_search_entries(&self) -> Vec<SearchEntry<Message>> {
        if self.sharing_unreadable.is_some() {
            return Vec::new();
        }
        let on_off = |on: bool| (if on { "On" } else { "Off" }).to_string();
        vec![
            SearchEntry {
                label: ALLOW_TOKEN,
                key: KEY_ALLOW_TOKEN,
                value: Some(self.portal.allow_token_by_default.to_string()),
                shown: Some(on_off(self.flag(Field::AllowToken))),
                reveal: vec![Message::Highlight(Row::AllowToken)],
            },
            SearchEntry {
                label: POINTER,
                key: KEY_POINTER,
                value: Some(self.portal.cursor_mode.as_int().to_string()),
                shown: Some(self.pointer().to_string()),
                reveal: vec![Message::Highlight(Row::Pointer)],
            },
        ]
    }

    /// What the search can bring into view on More sharing settings.
    pub(crate) fn more_sharing_search_entries(&self) -> Vec<SearchEntry<Message>> {
        if self.sharing_unreadable.is_some() {
            return Vec::new();
        }
        let picker = self.portal.custom_picker_binary.trim();
        vec![
            SearchEntry {
                label: FRAME_RATE,
                key: KEY_FRAME_RATE,
                value: self.portal.max_fps.map(|n| n.to_string()),
                shown: Some(self.frame_rate().to_string()),
                reveal: vec![Message::Highlight(Row::FrameRate)],
            },
            SearchEntry {
                label: PICKER,
                key: KEY_PICKER,
                value: (!picker.is_empty()).then(|| picker.to_string()),
                shown: Some(self.shown_text(Field::PickerBinary)).filter(|p| !p.trim().is_empty()),
                reveal: vec![Message::Highlight(Row::Picker)],
            },
            SearchEntry {
                label: SLOW_CAPTURE,
                key: KEY_SLOW_CAPTURE,
                value: Some(self.portal.force_shm.to_string()),
                shown: Some(on_off_word(self.flag(Field::ForceShm))),
                reveal: vec![Message::Highlight(Row::SlowCapture)],
            },
        ]
    }

    /// Whether a row is outlined at `now`. For the shell's tests.
    #[cfg(test)]
    pub(crate) fn is_outlined(&self, row: Row) -> bool {
        reveal::is_outlined(&self.highlight, row, Instant::now())
    }

    /// The "show in tray" row for the night light icon, on the Night
    /// light page — this is literally that feature's own page, so the
    /// toggle for its tray icon belongs here rather than anywhere else.
    /// Same shape and reasoning as the keep-awake row.
    fn night_light_tray_row(&self, scale: FontScale) -> Element<'_, Message> {
        match &self.tray_prefs {
            Ok(prefs) => setting_row(
                0,
                "Show in tray",
                None,
                toggle(prefs.night_light, scale).on_toggle(Message::NightLightTrayToggled),
                scale,
            ),
            Err(_) => tray_unavailable_row(scale),
        }
    }

    /// The "show in tray" row for the keep-awake icon, on the Idle & lock
    /// page: keeping the machine awake is the inverse of the timeouts
    /// configured just below it, so it belongs beside them rather than on
    /// a page of its own.
    fn keep_awake_tray_row(&self, scale: FontScale) -> Element<'_, Message> {
        match &self.tray_prefs {
            Ok(prefs) => setting_row(
                0,
                "Show in tray",
                Some(
                    hint_text("Puts Keep awake in the tray.", scale)
                    .into(),
                ),
                toggle(prefs.keep_awake, scale).on_toggle(Message::KeepAwakeTrayToggled),
                scale,
            ),
            Err(_) => tray_unavailable_row(scale),
        }
    }

    fn sunset_view(&self, scale: FontScale) -> Element<'_, Message> {
        let problems = self.sunset.invalid();
        let mut page = column![
            intro("Each entry holds from its time until the next one. Lower temperatures \
                 are warmer; 6500K is neutral daylight.",
                scale,
            ),
            setting_list(vec![self.night_light_tray_row(scale)]),
        ]
        .spacing(spacing::MD);

        if self.sunset.has_midnight_gap() {
            page = page.push(hint_text(
                "No entry starts at 00:00, so the last one of the day carries over \
                 into the morning. Add one at 00:00 if that isn't what you want.",
                scale,
            ).color(hyprforge_ui::theme::warning()));
        }

        for (i, profile) in self.sunset.profiles.iter().enumerate() {
            let rows = vec![
                setting_row(
                    0,
                    "From",
                    None,
                    text_field("21:00", &self.draft(i, Field::Time, &profile.time), ControlWidth::S, scale)
                        .on_input(move |v| Message::ProfileChanged(i, Field::Time, v))
                        .on_submit(Message::Commit),
                    scale,
                ),
                setting_row(
                    1,
                    "Temperature (K)",
                    None,
                    text_field("6500", &self.draft(i, Field::Temperature, profile.temperature), ControlWidth::S, scale)
                        .on_input(move |v| Message::ProfileChanged(i, Field::Temperature, v))
                        .on_submit(Message::Commit),
                    scale,
                ),
                setting_row(
                    2,
                    "Brightness",
                    None,
                    text_field("1.0", &self.draft(i, Field::Gamma, profile.gamma), ControlWidth::S, scale)
                        .on_input(move |v| Message::ProfileChanged(i, Field::Gamma, v))
                        .on_submit(Message::Commit),
                    scale,
                ),
                setting_row(
                    3,
                    "Brightness only, no colour shift",
                    None,
                    toggle(profile.identity, scale)
                        .on_toggle(move |v| Message::ProfileToggled(i, Field::Identity, v)),
                    scale,
                ),
            ];
            let problem = problems.iter().find(|(index, _)| *index == i).map(|(_, p)| p.clone());
            let title = format!("From {}", if profile.time.trim().is_empty() { "…" } else { profile.time.trim() });
            page = page.push(entry_block(title, Message::ProfileRemoved(i), rows, problem, None, scale));
        }

        page.push(secondary_button("Add a time").on_press(Message::ProfileAdded)).into()
    }

    fn idle_view<'a>(
        &'a self,
        mut content: iced::widget::Column<'a, Message>,
        scale: FontScale,
    ) -> iced::widget::Column<'a, Message> {
        // Whether Keep awake has an icon in the tray. Not a setting hypridle
        // reads, so it's shown first, ahead of the restart notice below.
        content = content.push(group("Tray", vec![self.keep_awake_tray_row(scale)], scale));

        // The honest bit. hypridle has no IPC, so a save here genuinely
        // does nothing until it restarts.
        if self.idle_needs_restart {
            content = content.push(restart_card(
                "hypridle has no way to be told about a config change, so your \
                 saved settings aren't running yet.",
                "Restarting it briefly stops idle tracking — it won't lock or \
                 dim during the moment it takes.",
                primary_button("Restart hypridle").on_press(Message::RestartIdle),
                scale,
            ));
        }

        let problems = self.idle.invalid();
        let second_saves = self.idle.second_saves();
        let mut timeouts = column![group_intro(
            "Idle timeouts",
            "Each entry waits for the screen to be idle, then runs a command. \
             Hyprforge stores these and never runs them itself.",
            scale,
        )]
        .spacing(spacing::MD);

        for (i, listener) in self.idle.listeners.iter().enumerate() {
            let rows = vec![
                setting_row(
                    0,
                    "After (seconds)",
                    None,
                    text_field("300", &self.draft(i, Field::IdleTimeout, listener.timeout), ControlWidth::S, scale)
                        .on_input(move |v| Message::ListenerChanged(i, Field::IdleTimeout, v))
                        .on_submit(Message::Commit),
                    scale,
                ),
                setting_row(
                    1,
                    "Run",
                    None,
                    text_field("loginctl lock-session", &self.draft(i, Field::OnTimeout, &listener.on_timeout), ControlWidth::L, scale)
                        .on_input(move |v| Message::ListenerChanged(i, Field::OnTimeout, v))
                        .on_submit(Message::Commit),
                    scale,
                ),
                setting_row(
                    2,
                    "On return",
                    None,
                    text_field("", &self.draft(i, Field::OnResume, &listener.on_resume), ControlWidth::L, scale)
                        .on_input(move |v| Message::ListenerChanged(i, Field::OnResume, v))
                        .on_submit(Message::Commit),
                    scale,
                ),
                setting_row(
                    3,
                    "Even while something is blocking idle",
                    None,
                    toggle(listener.ignore_inhibit, scale)
                        .on_toggle(move |v| Message::ListenerToggled(i, Field::IgnoreInhibit, v)),
                    scale,
                ),
            ];
            // A listener that will not be written says so first; a
            // second save is only worth raising on one that will run.
            let (problem, fix) = match problems.iter().find(|(index, _)| *index == i) {
                Some((_, p)) => (Some(p.clone()), None),
                None => match second_saves.iter().find(|(index, _)| *index == i) {
                    Some((_, p)) => {
                        (Some(p.clone()), Some(("Don't save it again", Message::ListenerSecondSaveDropped(i))))
                    }
                    None => (None, None),
                },
            };
            let title = format!("After {}s", listener.timeout);
            timeouts = timeouts.push(entry_block(title, Message::ListenerRemoved(i), rows, problem, fix, scale));
        }
        timeouts = timeouts.push(secondary_button("Add a timeout").on_press(Message::ListenerAdded));
        content = content.push(timeouts);

        let mut general: Vec<Element<'_, Message>> = Vec::new();
        for (field_name, label, value) in self.idle.general.commands() {
            general.push(setting_row(
                general.len(),
                label,
                None,
                text_field("", value, ControlWidth::L, scale)
                    .on_input(move |v| Message::GeneralCommandChanged(field_name, v))
                    .on_submit(Message::Commit),
                scale,
            ));
        }
        for (field_name, label, on) in [
            ("ignore_dbus_inhibit", "Ignore app idle blocks (D-Bus)", self.idle.general.ignore_dbus_inhibit),
            ("ignore_systemd_inhibit", "Ignore systemd idle blocks", self.idle.general.ignore_systemd_inhibit),
            ("ignore_wayland_inhibit", "Ignore Wayland idle blocks", self.idle.general.ignore_wayland_inhibit),
        ] {
            general.push(setting_row(
                general.len(),
                label,
                None,
                toggle(on, scale).on_toggle(move |v| Message::InhibitToggled(field_name, v)),
                scale,
            ));
        }
        content.push(group("Session commands", general, scale))
    }
}

// --- Sharing's words ------------------------------------------------------

const ALLOW_TOKEN: &str = "Apps remember what I chose to share";
const POINTER: &str = "Show the pointer in a shared screen";
const FRAME_RATE: &str = "Frame rate";
const PICKER: &str = "Program that asks what to share";
const SLOW_CAPTURE: &str = "Use the slower capture path";
const SLOW_CAPTURE_NOTE: &str = "Try this if a shared screen comes out black";
const RESTART_LABEL: &str = "Screen sharing is still using the old settings";
/// Said before Restart is pressed: restarting mid-call is exactly when
/// someone would regret finding out afterwards.
const RESTART_COST: &str = "Restarting it ends a share that's running";
const RESTART_FAILED: &str = "Couldn't restart screen sharing";
const SAVE_FAILED: &str = "Couldn't save your screen sharing settings";
const APPLY_FAILED: &str = "Couldn't apply your screen sharing settings";
const UNREADABLE: &str = "Couldn't read your screen sharing settings";

const KEY_ALLOW_TOKEN: &str = "screencopy:allow_token_by_default";
const KEY_POINTER: &str = "screencopy:custom_cursor_mode";
const KEY_FRAME_RATE: &str = "screencopy:max_fps";
const KEY_PICKER: &str = "screencopy:custom_picker_binary";
const KEY_SLOW_CAPTURE: &str = "screencopy:force_shm";

/// What the pointer choice is called here. The library's labels ("Let the
/// app decide (hidden)") are about what the portal does, and are left alone
/// so no published crate changes; these are what a person is choosing
/// between.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pointer(portal::CursorMode);

impl Pointer {
    const ALL: [Pointer; 3] = [
        Pointer(portal::CursorMode::Default),
        Pointer(portal::CursorMode::Hidden),
        Pointer(portal::CursorMode::Embedded),
    ];
}

impl std::fmt::Display for Pointer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self.0 {
            portal::CursorMode::Default => "When the app asks",
            portal::CursorMode::Hidden => "Never",
            portal::CursorMode::Embedded => "Always",
        })
    }
}

/// The word a pointer draft is held as. The library's own serde name, so it
/// reads the same as the TOML does.
fn cursor_word(mode: portal::CursorMode) -> &'static str {
    match mode {
        portal::CursorMode::Default => "default",
        portal::CursorMode::Hidden => "hidden",
        portal::CursorMode::Embedded => "embedded",
    }
}

fn cursor_from_word(word: &str) -> Option<portal::CursorMode> {
    portal::CursorMode::ALL.into_iter().find(|m| cursor_word(*m) == word)
}

/// The frame rate choice. `None` is the portal's own default, which is
/// **not** `Some(0)`: that is no limit at all, a deliberate choice on a
/// machine that can keep up (`portal::Settings::max_fps`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FrameRate(Option<i64>);

impl FrameRate {
    /// A stored value as a choice. The default written out (`120`) is the
    /// default: one entry would otherwise be listed twice under one name.
    fn new(stored: Option<i64>) -> Self {
        if stored == Some(portal::DEFAULT_MAX_FPS) { FrameRate(None) } else { FrameRate(stored) }
    }

    /// What goes into the store: `None` leaves the portal's default.
    fn stored(self) -> Option<i64> {
        self.0
    }

    /// The draft's text: empty for the default, as `apply_draft` reads it.
    fn text(self) -> String {
        self.0.map(|n| n.to_string()).unwrap_or_default()
    }

    fn from_text(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() {
            return Some(FrameRate(None));
        }
        text.parse().ok().map(|n| FrameRate::new(Some(n)))
    }

    /// 30, 60, the default and no limit — and a value set by hand somewhere
    /// else, listed as itself and in its place, so opening the page never
    /// shows a choice it does not hold nor offers to replace one it does.
    fn choices(current: FrameRate) -> Vec<FrameRate> {
        let mut caps = vec![30, 60, portal::DEFAULT_MAX_FPS];
        if let Some(n) = current.0 {
            if n != 0 && !caps.contains(&n) {
                caps.push(n);
                caps.sort_unstable();
            }
        }
        let mut all: Vec<FrameRate> = caps.into_iter().map(|n| FrameRate::new(Some(n))).collect();
        all.push(FrameRate(Some(0)));
        all
    }
}

impl std::fmt::Display for FrameRate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            None => write!(f, "Up to {} a second", portal::DEFAULT_MAX_FPS),
            Some(0) => f.write_str("No limit"),
            Some(n) => write!(f, "Up to {n} a second"),
        }
    }
}

/// A library's lower-case clause as a sentence.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The first line of a reason: a TOML error runs to a code frame, and the
/// first line is the one that says what is wrong.
fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().to_string()
}

fn on_off_word(on: bool) -> String {
    (if on { "On" } else { "Off" }).to_string()
}

/// Lists one under another, a gap apart: the gap sits between two lists, so
/// a page with one has none to speak of.
fn stacked_lists<'a>(blocks: Vec<Element<'a, Message>>, scale: FontScale) -> Element<'a, Message> {
    column(blocks).spacing(scale.apply(24.0)).width(Length::Fill).into()
}

/// What the shell goes to after this module has taken `message`.
pub(crate) fn opens(message: &Message) -> Option<Page> {
    matches!(message, Message::OpenMore).then_some(Page::MoreSharingSettings)
}

/// Restarts screen sharing off the window's thread. `restart` is
/// `apply::restart_portal`, which bounds its own wait; the bound here is
/// the thread's, so that a restart that somehow never returned still ends
/// the busy state with an answer rather than leaving a row that says
/// "Restarting…" for ever.
async fn restarted(restart: fn() -> Result<(), String>, bound: std::time::Duration) -> Result<(), String> {
    match tokio::time::timeout(bound, tokio::task::spawn_blocking(restart)).await {
        Ok(Ok(result)) => result,
        Ok(Err(joined)) => Err(joined.to_string()),
        Err(_) => Err("it did not answer in time".to_string()),
    }
}

/// A section label over a stack of striped rows.
fn group<'a>(label: &str, rows: Vec<Element<'a, Message>>, scale: FontScale) -> Element<'a, Message> {
    column![section_label(label, scale), setting_list(rows)].spacing(spacing::SM).into()
}

/// The one line on what a page's entries mean, for a page whose title
/// already says what it is: a label that repeated the title would only
/// say it twice.
fn intro<'a>(help: &'a str, scale: FontScale) -> Element<'a, Message> {
    hint_text(help, scale).into()
}

/// A section's heading and the one line on what its entries mean.
fn group_intro<'a>(label: &str, help: &'a str, scale: FontScale) -> Element<'a, Message> {
    column![section_label(label, scale), hint_text(help, scale)].spacing(spacing::XS).into()
}

/// One entry of a list — a wallpaper, a night-light time, an idle timeout:
/// its title with a quiet Remove at the right, then its fields as striped
/// rows, and whatever the validator said about it underneath.
///
/// Remove is quiet because it acts on one entry of an unsaved list, which
/// the page's own Apply still has to write; the entries used to be a
/// column of fields ending in a red button each, divided by rules.
fn entry_block<'a>(
    title: String,
    remove: Message,
    rows: Vec<Element<'a, Message>>,
    problem: Option<String>,
    fix: Option<(&'static str, Message)>,
    scale: FontScale,
) -> Element<'a, Message> {
    let mut block = column![
        row![
            scaled_text(title, 14.0, scale)
                .font(iced::Font { weight: iced::font::Weight::Semibold, ..iced::Font::DEFAULT }),
            Space::new().width(Length::Fill),
            secondary_button("Remove").on_press(remove),
        ]
        .align_y(iced::Alignment::Center),
        setting_list(rows),
    ]
    .spacing(spacing::SM);
    if let Some(problem) = problem {
        let warning = hint_text(problem, scale).color(hyprforge_ui::theme::warning());
        block = block.push(match fix {
            Some((label, message)) => row![
                container(warning).width(Length::Fill),
                secondary_button(label).on_press(message),
            ]
            .spacing(spacing::MD)
            .align_y(iced::Alignment::Center)
            .into(),
            None => Element::from(warning),
        });
    }
    block.into()
}

/// "Saved, but the daemon only reads it on start" — the notice both the
/// portal and hypridle need, with the button that restarts it.
fn restart_card<'a>(
    what: &'a str,
    warning: &'a str,
    button: iced::widget::Button<'a, Message>,
    scale: FontScale,
) -> Element<'a, Message> {
    hero_card(
        Tint::Warning,
        row![
            column![
                scaled_text(what, 13.0, scale).color(hyprforge_ui::theme::text()),
                hint_text(warning, scale),
            ]
            .spacing(spacing::XS)
            .width(Length::Fill),
            button,
        ]
        .spacing(spacing::MD)
        .align_y(iced::Alignment::Center),
    )
    .into()
}

/// A row shown when `tray.toml` could not be read.
fn tray_unavailable_row<'a>(scale: FontScale) -> Element<'a, Message> {
    setting_row(
        0,
        "Show in tray",
        Some(hint_text("Unavailable — see the error above.", scale).into()),
        Space::new(),
        scale,
    )
}

/// The label a `monitor =` of empty means, spelled out — an empty
/// dropdown entry would read as "not set" rather than "all of them".
const ALL_MONITORS: &str = "All screens";


/// Keeps a stored value that discovery didn't find — an image on another
/// disk, a folder that moved. Dropping it would show nothing selected,
/// and the next pick would replace a working wallpaper.
fn options_including(known: &[String], current: &str) -> Vec<String> {
    let mut options = known.to_vec();
    let current = current.trim();
    if !current.is_empty() && !options.iter().any(|o| o == current) {
        options.insert(0, current.to_string());
    }
    options
}

fn load_or_note<T: serde::de::DeserializeOwned + Default>(
    path: &std::path::Path,
    problems: &mut Vec<String>,
) -> T {
    match hyprforge_ecosystem::storage::load(path) {
        Ok(value) => value,
        Err(e) => {
            problems.push(e.to_string());
            T::default()
        }
    }
}

async fn load_system() -> Loaded {
    tokio::task::spawn_blocking(|| Loaded {
        images: wallpaper::discover_images(),
        monitors: hyprforge_core::monitors::connector_names(),
    })
    .await
    .unwrap_or_default()
}

async fn apply_wallpapers(
    generated: PathBuf,
    target: PathBuf,
    settings: wallpaper::Settings,
) -> Result<Applied, String> {
    tokio::task::spawn_blocking(move || {
        apply::wallpapers(&generated, &target, &settings).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn apply_sunset(
    generated: PathBuf,
    target: PathBuf,
    settings: sunset::Settings,
) -> Result<Applied, String> {
    tokio::task::spawn_blocking(move || {
        // The schedule is applied against the clock now, so the profile
        // that should be holding is the one pushed.
        let now = minutes_now();
        apply::temperature(&generated, &target, &settings, now).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn apply_idle(
    generated: PathBuf,
    target: PathBuf,
    settings: idle::Settings,
) -> Result<Applied, String> {
    tokio::task::spawn_blocking(move || {
        apply::idle(&generated, &target, &settings).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn apply_portal(
    generated: PathBuf,
    target: PathBuf,
    settings: portal::Settings,
) -> Result<Applied, String> {
    tokio::task::spawn_blocking(move || {
        apply::portal(&generated, &target, &settings).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Local minutes past midnight.
///
/// Read from `date` rather than computed from the Unix epoch: the epoch
/// is UTC and the schedule is in the user's local time, and the timezone
/// offset isn't something to reimplement.
fn minutes_now() -> u32 {
    let queried = hyprforge_core::command::output(
        std::process::Command::new("date").arg("+%H:%M"),
        hyprforge_core::command::TIMEOUT,
    );
    let Ok(out) = queried else {
        return 0;
    };
    sunset::parse_time(String::from_utf8_lossy(&out.stdout).trim()).unwrap_or(0)
}

/// Shared with the image viewer's Set as Wallpaper — see
/// `hyprforge_ecosystem::wallpaper::settings_path`.
fn wallpaper_toml() -> PathBuf {
    hyprforge_ecosystem::wallpaper::settings_path()
}

fn sunset_toml() -> PathBuf {
    hyprforge_core::paths::hyprforge_config_dir().join("night-light.toml")
}

/// Shared with Setup's "lock when idle" — see
/// `hyprforge_ecosystem::idle::settings_path`.
fn idle_toml() -> PathBuf {
    hyprforge_ecosystem::idle::settings_path()
}

fn portal_toml() -> PathBuf {
    hyprforge_core::paths::hyprforge_config_dir().join("screen-sharing.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh DesktopModule against an isolated config home and greeter
    /// export dir — see [`crate::modules::with_temp_env`].
    fn with_temp_config<T>(f: impl FnOnce(&mut DesktopModule) -> T) -> T {
        crate::modules::with_temp_env(|_dir| {
            let (mut module, _) = DesktopModule::new();
            f(&mut module)
        })
    }

    /// Writes a `hypridle.conf` into the isolated config home the way the
    /// user's own would be, so the adopt flow has something real to read.
    fn write_hypridle(body: &str) -> PathBuf {
        let path = DesktopModule::daemon_config_path(Tab::Idle);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();
        path
    }

    const FIVE_LISTENERS: &str = "\
general {
    lock_cmd = hyprforge-lock
}

listener {
    timeout = 150
    on-timeout = brightnessctl -s set 10
    on-resume = brightnessctl -r
}

listener {
    timeout = 1800
    on-timeout = systemctl suspend
}
";

    /// The pair that left the user's screen dim after every long idle.
    /// The fix is offered on the page and, taken, reaches `idle.toml`
    /// with only the second save gone — and a draft of the old command
    /// does not put it back.
    #[test]
    fn a_second_brightness_save_is_offered_its_fix_and_the_fix_is_saved() {
        with_temp_config(|m| {
            m.tab = Tab::Idle;
            m.idle.listeners = vec![
                idle::Listener { timeout: 150, on_timeout: "brightnessctl -s set 10".into(), ..Default::default() },
                idle::Listener { timeout: 300, on_timeout: "brightnessctl -s set 0".into(), ..Default::default() },
            ];
            assert_eq!(m.idle.second_saves().len(), 1);
            m.drafts.insert((1, Field::OnTimeout), "brightnessctl -s set 0".into());

            let _ = m.update(Message::ListenerSecondSaveDropped(1));
            assert_eq!(m.idle.listeners[1].on_timeout, "brightnessctl set 0");
            assert_eq!(m.idle.listeners[0].on_timeout, "brightnessctl -s set 10");
            assert!(!m.drafts.contains_key(&(1, Field::OnTimeout)));

            let stored: idle::Settings = hyprforge_ecosystem::storage::load(&idle_toml()).unwrap();
            assert_eq!(stored.listeners[1].on_timeout, "brightnessctl set 0");
            assert!(stored.second_saves().is_empty());
        });
    }

    #[test]
    fn importing_finds_what_the_user_wrote_by_hand() {
        with_temp_config(|m| {
            write_hypridle(FIVE_LISTENERS);
            m.tab = Tab::Idle;
            let _ = m.update(Message::AdoptOpen);
            let review = m.adopt.as_ref().expect("a review");
            assert_eq!(review.candidates.len(), 3, "general plus two listeners");
            assert!(
                review.candidates.iter().all(|c| c.checked),
                "everything readable should be pre-ticked"
            );
        });
    }

    /// Nothing may reach the disk before the user confirms. A review the
    /// user can't back out of isn't a review.
    #[test]
    fn opening_the_review_changes_nothing() {
        with_temp_config(|m| {
            let path = write_hypridle(FIVE_LISTENERS);
            m.tab = Tab::Idle;
            let _ = m.update(Message::AdoptOpen);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), FIVE_LISTENERS);
            assert!(m.idle.listeners.is_empty(), "nothing adopted yet");
            let _ = m.update(Message::AdoptCancel);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), FIVE_LISTENERS);
            assert!(m.adopt.is_none());
        });
    }

    /// The whole reason retiring exists. Blocks accumulate, so adopting
    /// without standing the originals down leaves hypridle running both
    /// sets — on this machine's real config, ten listeners, two of which
    /// lock the screen.
    #[test]
    fn adopting_stands_the_originals_down_so_the_daemon_sees_one_of_each() {
        with_temp_config(|m| {
            let path = write_hypridle(FIVE_LISTENERS);
            // `install` makes this during the save; the retire step
            // refuses without it, and here it has not happened yet.
            std::fs::write(
                path.with_extension("conf.hyprforge.bak"),
                FIVE_LISTENERS,
            )
            .unwrap();

            m.tab = Tab::Idle;
            let _ = m.update(Message::AdoptOpen);
            let _ = m.update(Message::AdoptConfirm);
            assert_eq!(m.idle.listeners.len(), 2, "adopted into the app");

            // The retire is deferred until the settings actually reached
            // the daemon, which is what `Applied` reports.
            assert!(m.pending_retire.is_some(), "a retire should be pending");
            let _ = m.update(Message::Applied(Tab::Idle, Ok(Applied::NeedsRestart)));

            let after = hyprforge_core::hyprlang::parse(&std::fs::read_to_string(&path).unwrap());
            assert_eq!(after.blocks("listener").count(), 0, "the originals must be stood down");
            assert_eq!(after.blocks("general").count(), 0);
        });
    }

    /// A retire belongs to the save that adopted it. Another tab's save
    /// finishing first — a Night light apply already in flight — says
    /// nothing about whether the idle settings reached anywhere, so it
    /// must not stand the user's hypridle.conf down.
    #[test]
    fn another_tabs_apply_never_retires_what_this_tab_adopted() {
        with_temp_config(|m| {
            let path = write_hypridle(FIVE_LISTENERS);
            std::fs::write(path.with_extension("conf.hyprforge.bak"), FIVE_LISTENERS).unwrap();
            m.tab = Tab::Idle;
            let _ = m.update(Message::AdoptOpen);
            let _ = m.update(Message::AdoptConfirm);

            let _ = m.update(Message::Applied(Tab::NightLight, Ok(Applied::Live)));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), FIVE_LISTENERS);

            let _ = m.update(Message::Applied(Tab::Idle, Ok(Applied::NeedsRestart)));
            let after = hyprforge_core::hyprlang::parse(&std::fs::read_to_string(&path).unwrap());
            assert_eq!(after.blocks("listener").count(), 0, "its own apply still retires");
        });
    }

    /// An adopting save the daemon refused leaves the originals as the
    /// only copy that works. A later, unrelated success must not find a
    /// retire still waiting and comment them out.
    #[test]
    fn a_failed_adopting_apply_forgets_its_retire() {
        with_temp_config(|m| {
            let path = write_hypridle(FIVE_LISTENERS);
            std::fs::write(path.with_extension("conf.hyprforge.bak"), FIVE_LISTENERS).unwrap();
            m.tab = Tab::Idle;
            let _ = m.update(Message::AdoptOpen);
            let _ = m.update(Message::AdoptConfirm);
            let _ = m.update(Message::Applied(Tab::Idle, Err("refused".into())));
            assert!(m.pending_retire.is_none());

            let _ = m.update(Message::Applied(Tab::Idle, Ok(Applied::NeedsRestart)));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), FIVE_LISTENERS);
        });
    }

    /// A save that never ran has nothing to retire in favour of.
    #[test]
    fn an_adopting_save_that_is_refused_forgets_its_retire() {
        with_temp_config(|m| {
            let path = write_hypridle(FIVE_LISTENERS);
            std::fs::write(path.with_extension("conf.hyprforge.bak"), FIVE_LISTENERS).unwrap();
            m.tab = Tab::Idle;
            let _ = m.update(Message::AdoptOpen);
            m.store_unreadable = Some("sunset.toml would not parse".into());
            let _ = m.update(Message::AdoptConfirm);
            assert!(m.pending_retire.is_none(), "nothing was saved, so nothing may retire");
        });
    }

    /// A hypridle.conf that exists and cannot be read is not an empty
    /// one: "nothing to import" would be a claim about a file nobody read.
    #[test]
    fn an_unreadable_daemon_config_is_reported_not_shown_as_empty() {
        with_temp_config(|m| {
            let path = DesktopModule::daemon_config_path(Tab::Idle);
            // A directory where the file should be: read_to_string fails
            // with something other than NotFound, whoever runs the test.
            std::fs::create_dir_all(&path).unwrap();
            m.tab = Tab::Idle;
            let _ = m.update(Message::AdoptOpen);
            assert!(m.adopt.is_none(), "no review of a file that wasn't read");
            assert!(m.error.is_some(), "the user must be told");
        });
    }

    /// tray.toml has a writer on every page that shows a tray toggle. This
    /// page's copy is loaded once at construction, so a save built from it
    /// would put back whatever the other pages changed since.
    #[test]
    fn a_tray_toggle_here_keeps_what_other_pages_wrote_since() {
        with_temp_config(|m| {
            hyprforge_tray::prefs::update(|p| p.network = false).unwrap();
            let _ = m.update(Message::NightLightTrayToggled(true));
            let _ = m.update(Message::KeepAwakeTrayToggled(true));

            let on_disk = hyprforge_tray::prefs::load().unwrap();
            assert!(!on_disk.network, "the Tray page's write must survive");
            assert!(on_disk.night_light && on_disk.keep_awake, "this page's writes land");
        });
    }

    /// A missing hypridle.conf is first run: an empty review, not an error.
    #[test]
    fn a_missing_daemon_config_is_an_empty_review() {
        with_temp_config(|m| {
            m.tab = Tab::Idle;
            let _ = m.update(Message::AdoptOpen);
            assert!(m.error.is_none());
            assert!(m.adopt.as_ref().is_some_and(|r| r.candidates.is_empty()));
        });
    }

    /// Commented out, never deleted — the difference between a change the
    /// user can read and undo and one that looks like the app ate their
    /// config.
    #[test]
    fn retiring_keeps_every_line_the_user_wrote() {
        with_temp_config(|m| {
            let path = write_hypridle(FIVE_LISTENERS);
            std::fs::write(path.with_extension("conf.hyprforge.bak"), FIVE_LISTENERS).unwrap();
            m.tab = Tab::Idle;
            let _ = m.update(Message::AdoptOpen);
            let _ = m.update(Message::AdoptConfirm);
            let _ = m.update(Message::Applied(Tab::Idle, Ok(Applied::NeedsRestart)));

            let after = std::fs::read_to_string(&path).unwrap();
            for fragment in ["systemctl suspend", "brightnessctl -r", "hyprforge-lock"] {
                assert!(after.contains(fragment), "{fragment} was lost:\n{after}");
            }
        });
    }

    /// The backup is the user's way out. Standing their settings down
    /// without one is not a trade this app gets to make for them.
    #[test]
    fn nothing_is_retired_without_a_backup_to_go_back_to() {
        with_temp_config(|m| {
            let path = write_hypridle(FIVE_LISTENERS);
            m.tab = Tab::Idle;
            let _ = m.update(Message::AdoptOpen);
            let _ = m.update(Message::AdoptConfirm);
            let _ = m.update(Message::Applied(Tab::Idle, Ok(Applied::NeedsRestart)));

            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                FIVE_LISTENERS,
                "the original must be untouched when there is no backup"
            );
            let error = m.error.as_ref().expect("the user must be told");
            assert!(error.contains("both copies"), "{error}");
        });
    }

    /// A candidate this screen cannot represent may still be adopted —
    /// the user asked — but its original stays live, because retiring it
    /// would narrow the setting and then delete the evidence.
    #[test]
    fn a_setting_this_app_cannot_fully_model_keeps_its_original() {
        with_temp_config(|m| {
            let body = "listener {\n    timeout = 5\n    on-timeout = x\n    brand_new_key = 1\n}\n";
            let path = write_hypridle(body);
            std::fs::write(path.with_extension("conf.hyprforge.bak"), body).unwrap();
            m.tab = Tab::Idle;
            let _ = m.update(Message::AdoptOpen);

            let review = m.adopt.as_ref().unwrap();
            assert!(!review.candidates[0].checked, "must not be pre-ticked");
            assert_eq!(review.candidates[0].dropped, vec!["brand_new_key"]);

            // The user ticks it anyway.
            let _ = m.update(Message::AdoptToggle(0, true));
            let _ = m.update(Message::AdoptConfirm);
            let _ = m.update(Message::Applied(Tab::Idle, Ok(Applied::NeedsRestart)));

            assert_eq!(m.idle.listeners.len(), 1, "adopted as asked");
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                body,
                "but its original must stay live, since the import narrowed it"
            );
        });
    }

    /// Importing must not discard what the user already set up in the
    /// app. Appending is the only safe reading of "import".
    #[test]
    fn importing_adds_to_what_is_already_there() {
        with_temp_config(|m| {
            let path = write_hypridle(FIVE_LISTENERS);
            std::fs::write(path.with_extension("conf.hyprforge.bak"), FIVE_LISTENERS).unwrap();
            m.idle.listeners.push(idle::Listener {
                timeout: 42,
                on_timeout: "mine".to_string(),
                ..idle::Listener::default()
            });
            m.tab = Tab::Idle;
            let _ = m.update(Message::AdoptOpen);
            let _ = m.update(Message::AdoptConfirm);

            assert_eq!(m.idle.listeners.len(), 3);
            assert_eq!(m.idle.listeners[0].on_timeout, "mine", "the user's own must survive");
        });
    }

    /// Blank is a value on this field, not a missing one. It means
    /// "whatever the portal does by default" — which is different from
    /// every number the field can hold, 0 included, since 0 means no
    /// limit at all.
    #[test]
    fn an_empty_frame_rate_means_the_portals_default_not_no_limit() {
        with_temp_config(|m| {
            m.tab = Tab::ScreenSharing;
            let _ = m.update(Message::PortalChanged(Field::MaxFps, "60".to_string()));
            let _ = m.update(Message::Commit);
            assert_eq!(m.portal.max_fps, Some(60));

            let _ = m.update(Message::PortalChanged(Field::MaxFps, String::new()));
            let _ = m.update(Message::Commit);
            assert_eq!(m.portal.max_fps, None, "blank must not become Some(0)");
        });
    }

    #[test]
    fn a_frame_rate_that_is_not_a_number_keeps_what_was_typed_and_says_so() {
        with_temp_config(|m| {
            m.tab = Tab::ScreenSharing;
            let _ = m.update(Message::PortalChanged(Field::MaxFps, "sixty".to_string()));
            let _ = m.update(Message::Commit);
            assert_eq!(m.portal.max_fps, None);
            assert_eq!(
                m.drafts.get(&(0, Field::MaxFps)).map(String::as_str),
                Some("sixty"),
                "what was typed must survive"
            );
            assert!(m.error.is_some(), "and be reported");
        });
    }

    /// The portal's own defaults must not be baked into a file. A later
    /// xdph could change one and this file would keep the old value
    /// forever with nothing to say why.
    #[test]
    fn a_screen_sharing_save_writes_only_what_was_changed() {
        with_temp_config(|m| {
            m.tab = Tab::ScreenSharing;
            let _ = m.update(Message::PortalToggled(Field::ForceShm, true));
            // The switch is a draft; Apply is what writes it.
            let _ = m.update(Message::Commit);

            // `save` returns the apply as a Task, which no unit test
            // runs, so the generated file is produced here directly —
            // from the module's own state, which is what the wiring
            // under test actually decides.
            let generated = hyprforge_core::paths::hypr_hyprforge_dir().join("xdph.conf");
            let target = hyprforge_core::paths::hypr_config_dir().join("xdph.conf");
            hyprforge_ecosystem::apply::portal(&generated, &target, &m.portal)
                .expect("writing the generated config");
            let out = std::fs::read_to_string(&generated).expect("the generated file");
            assert!(out.contains("force_shm = true"), "{out}");
            assert!(!out.contains("max_fps"), "{out}");
            assert!(!out.contains("cursor_mode"), "{out}");
        });
    }

    /// Importing an `xdph.conf` someone wrote by hand replaces the
    /// block rather than appending — unlike listeners and wallpapers,
    /// `screencopy` is one settings block and there is only ever one.
    #[test]
    fn importing_screen_sharing_settings_replaces_rather_than_appends() {
        with_temp_config(|m| {
            let path = DesktopModule::daemon_config_path(Tab::ScreenSharing);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let body = "screencopy {\n    max_fps = 30\n    force_shm = true\n}\n";
            std::fs::write(&path, body).unwrap();
            std::fs::write(path.with_extension("conf.hyprforge.bak"), body).unwrap();

            m.tab = Tab::ScreenSharing;
            let _ = m.update(Message::AdoptOpen);
            assert_eq!(m.adopt.as_ref().unwrap().candidates.len(), 1);
            let _ = m.update(Message::AdoptConfirm);

            assert_eq!(m.portal.max_fps, Some(30));
            assert!(m.portal.force_shm);
        });
    }

    /// `general:toplevel_dynamic_bind` is real but undocumented, so the
    /// screen won't put a control on it. It still has to be *visible*,
    /// or a user who set it sees a clean import and loses it silently.
    #[test]
    fn an_unmodelled_portal_setting_is_shown_rather_than_swallowed() {
        with_temp_config(|m| {
            let path = DesktopModule::daemon_config_path(Tab::ScreenSharing);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "general {\n    toplevel_dynamic_bind = true\n}\n").unwrap();

            m.tab = Tab::ScreenSharing;
            let _ = m.update(Message::AdoptOpen);
            let review = m.adopt.as_ref().expect("a review");
            assert_eq!(review.problems.len(), 1, "{:?}", review.problems);
            assert!(review.problems[0].1.contains("general"), "{:?}", review.problems);
        });
    }

    #[test]
    fn a_new_module_has_nothing_configured() {
        with_temp_config(|m| {
            assert!(m.wallpapers.is_empty());
            assert!(m.sunset.is_empty());
            assert!(m.idle.is_empty());
        });
    }

    /// Typing a session command and pressing nothing else must still
    /// reach the disk, because there is nothing else to press: the field
    /// submits to `Commit`, and `Commit` only walks `self.drafts`, which
    /// this message never populated. `before_sleep_cmd` is what locks
    /// the screen before suspend.
    #[test]
    fn a_typed_session_command_reaches_the_disk() {
        with_temp_config(|m| {
            let _ = m.update(Message::GeneralCommandChanged(
                "before_sleep_cmd",
                "hyprforge-lock".to_string(),
            ));

            let written: idle::Settings =
                hyprforge_ecosystem::storage::load(&idle_toml())
                    .expect("the idle settings must have been written");
            assert_eq!(
                written.general.before_sleep_cmd, "hyprforge-lock",
                "the command was accepted on screen but never saved"
            );
        });
    }

    /// A new wallpaper starts as the fallback with no image, and
    /// `invalid()` says so until one is chosen — better than inventing a
    /// path nobody picked.
    #[test]
    fn a_new_wallpaper_starts_empty_and_is_reported_until_filled() {
        with_temp_config(|m| {
            let _ = m.update(Message::WallpaperAdded);
            assert_eq!(m.wallpapers.entries.len(), 1);
            assert!(m.wallpapers.entries[0].is_fallback());
            assert_eq!(m.wallpapers.invalid().len(), 1);

            let _ = m.update(Message::WallpaperChanged(0, Field::Path, "/w/a.png".into()));
            assert_eq!(m.wallpapers.entries[0].path, "/w/a.png");
            assert_eq!(m.wallpapers.invalid(), vec![]);
        });
    }

    /// "All screens" is the label for an empty `monitor =`, and it has to
    /// map back to empty — a literal "All screens" would be a monitor
    /// name hyprpaper never matches.
    #[test]
    fn choosing_all_screens_stores_an_empty_monitor() {
        with_temp_config(|m| {
            let _ = m.update(Message::WallpaperAdded);
            let _ = m.update(Message::WallpaperChanged(0, Field::Monitor, "eDP-2".into()));
            assert_eq!(m.wallpapers.entries[0].monitor, "eDP-2");
            let _ = m.update(Message::WallpaperChanged(0, Field::Monitor, String::new()));
            assert!(m.wallpapers.entries[0].is_fallback());
        });
    }

    /// Typed numbers wait for Apply; a picked value doesn't. Committing
    /// per keystroke would rewrite a config file and poke a daemon on
    /// every character.
    #[test]
    fn typed_fields_wait_for_apply_but_picked_ones_do_not() {
        with_temp_config(|m| {
            m.tab = Tab::NightLight;
            let _ = m.update(Message::ProfileAdded);
            let _ = m.update(Message::ProfileChanged(0, Field::Temperature, "4000".into()));
            assert_eq!(m.sunset.profiles[0].temperature, 6000, "still a draft");
            let _ = m.update(Message::Commit);
            assert_eq!(m.sunset.profiles[0].temperature, 4000);
            assert!(m.drafts.is_empty());
        });
    }

    /// One bad field must not discard the others — the user typed those
    /// too.
    #[test]
    fn a_bad_value_keeps_what_was_typed_and_lets_the_rest_through() {
        with_temp_config(|m| {
            m.tab = Tab::NightLight;
            let _ = m.update(Message::ProfileAdded);
            let _ = m.update(Message::ProfileChanged(0, Field::Time, "25:00".into()));
            let _ = m.update(Message::ProfileChanged(0, Field::Temperature, "4000".into()));
            let _ = m.update(Message::Commit);

            assert_eq!(m.sunset.profiles[0].temperature, 4000, "the good one applied");
            assert_eq!(m.sunset.profiles[0].time, "00:00", "the bad one didn't");
            assert_eq!(
                m.drafts.get(&(0, Field::Time)).map(String::as_str),
                Some("25:00"),
                "what was typed must survive"
            );
            assert!(m.error.is_some(), "and be reported");
        });
    }

    #[test]
    fn an_out_of_range_temperature_is_refused() {
        with_temp_config(|m| {
            m.tab = Tab::NightLight;
            let _ = m.update(Message::ProfileAdded);
            for bad in ["500", "99999", "warm"] {
                let _ = m.update(Message::ProfileChanged(0, Field::Temperature, bad.into()));
                let _ = m.update(Message::Commit);
                assert_ne!(m.sunset.profiles[0].temperature.to_string(), bad, "{bad}");
            }
        });
    }

    #[test]
    fn a_zero_idle_timeout_is_refused() {
        with_temp_config(|m| {
            m.tab = Tab::Idle;
            let _ = m.update(Message::ListenerAdded);
            let _ = m.update(Message::ListenerChanged(0, Field::IdleTimeout, "0".into()));
            let _ = m.update(Message::Commit);
            assert_eq!(m.idle.listeners[0].timeout, 300, "the default is kept");
        });
    }

    /// Shell commands are stored exactly as written — Hyprforge never
    /// runs them, and quoting or escaping would change what does.
    #[test]
    fn a_shell_command_is_stored_verbatim() {
        with_temp_config(|m| {
            m.tab = Tab::Idle;
            let _ = m.update(Message::ListenerAdded);
            let command = "pidof hyprlock || hyprlock";
            let _ = m.update(Message::ListenerChanged(0, Field::OnTimeout, command.into()));
            let _ = m.update(Message::Commit);
            assert_eq!(m.idle.listeners[0].on_timeout, command);
        });
    }

    /// A Set up step that removes a row moves the rows after it up, so a
    /// half-typed value must not follow the index onto another step.
    #[test]
    fn a_draft_does_not_land_on_the_step_that_moved_into_its_row_when_the_page_reloads() {
        with_temp_config(|m| {
            let step = |timeout: u32, command: &str| idle::Listener {
                timeout,
                on_timeout: command.into(),
                ..Default::default()
            };
            let all = vec![step(100, "a"), step(150, "b"), step(200, "c"), step(300, "d")];
            hyprforge_ecosystem::storage::save(&idle_toml(), &idle::Settings { listeners: all.clone(), ..Default::default() })
                .unwrap();
            m.reload_idle();
            // Typed on row 2 ("c") and not applied; row 0 too, which will not move.
            m.drafts.insert((2, Field::OnTimeout), "typed for c".into());
            m.drafts.insert((0, Field::OnTimeout), "typed for a".into());

            // Set up removes row 1, so "d" is now row 2.
            let after = vec![all[0].clone(), all[2].clone(), all[3].clone()];
            hyprforge_ecosystem::storage::save(&idle_toml(), &idle::Settings { listeners: after, ..Default::default() })
                .unwrap();
            m.reload_idle();
            assert!(!m.drafts.contains_key(&(2, Field::OnTimeout)), "it would be written to \"d\"");
            assert_eq!(m.drafts.get(&(0, Field::OnTimeout)).map(String::as_str), Some("typed for a"));
        });
    }

    /// Removing a row must take its half-typed drafts with it, or they'd
    /// reappear against whatever row slid into that index.
    #[test]
    fn removing_a_row_discards_its_drafts() {
        with_temp_config(|m| {
            let _ = m.update(Message::ProfileAdded);
            let _ = m.update(Message::ProfileChanged(0, Field::Time, "21:00".into()));
            let _ = m.update(Message::ProfileRemoved(0));
            assert!(m.sunset.profiles.is_empty());
            assert!(m.drafts.is_empty());
        });
    }

    /// The load-bearing honesty on this screen: hypridle has no IPC, so
    /// a save genuinely does nothing until it restarts, and the status
    /// must say which of the three things happened.
    #[test]
    fn each_apply_outcome_gets_its_own_message() {
        with_temp_config(|m| {
            let _ = m.update(Message::Applied(Tab::Idle, Ok(Applied::NeedsRestart)));
            assert!(m.idle_needs_restart);
            let status = m.status.clone().unwrap();
            assert!(status.contains("restart"), "{status}");

            let _ = m.update(Message::Applied(Tab::Wallpaper, Ok(Applied::Live)));
            assert!(!m.idle_needs_restart, "a live apply clears the restart notice");
            assert!(m.status.clone().unwrap().contains("applied"));

            let _ = m.update(Message::Applied(Tab::Wallpaper, Ok(Applied::DaemonNotRunning)));
            assert!(m.status.clone().unwrap().contains("isn't running"));

            let _ = m.update(Message::Applied(
                Tab::Wallpaper,
                Ok(Applied::PartlyRefused(vec!["/w/gone.png".into()])),
            ));
            assert!(m.error.is_some(), "a refusal is an error, not a status");
        });
    }

    /// The rule that keeps the data-loss bug from returning.
    #[test]
    fn an_unreadable_store_blocks_saving() {
        with_temp_config(|m| {
            m.store_unreadable = Some("bad toml".into());
            let _ = m.update(Message::WallpaperAdded);
            let _ = m.update(Message::WallpaperRemoved(0));
            assert!(m.error.is_some(), "the user has to be told why");
        });
    }

    /// An image on another disk, or a folder that moved, would otherwise
    /// vanish from its own picker — and the next pick would replace a
    /// working wallpaper.
    #[test]
    fn a_picker_keeps_a_path_discovery_did_not_find() {
        let known = vec!["/w/a.png".to_string()];
        let options = options_including(&known, "/elsewhere/b.png");
        assert_eq!(options.len(), 2);
        assert_eq!(options[0], "/elsewhere/b.png", "kept, and first so it's visible");
        assert_eq!(options_including(&known, "/w/a.png").len(), 1, "no duplicate");
        assert_eq!(options_including(&known, "").len(), 1);
    }

    /// Each page's Apply is that page's: the four tabs' drafts share a map,
    /// but pressing Apply on Sharing writing a wallpaper edit made elsewhere
    /// (and telling hyprpaper) — or Apply on Wallpaper writing Sharing's
    /// switches and leaving a Restart owed on a page nobody saw — is changes
    /// applied that the person was not looking at.
    #[test]
    fn applying_on_sharing_writes_only_sharing_and_applying_on_wallpaper_never_writes_sharing() {
        with_temp_config(|m| {
            let _ = m.update(Message::WallpaperAdded);
            let _ = m.update(Message::ProfileAdded);
            m.tab = Tab::Wallpaper;
            let _ = m.update(Message::WallpaperChanged(0, Field::Timeout, "45".into()));
            m.tab = Tab::NightLight;
            let _ = m.update(Message::ProfileChanged(0, Field::Temperature, "4000".into()));
            m.tab = Tab::ScreenSharing;
            let _ = m.update(Message::PortalToggled(Field::AllowToken, true));

            // On Sharing the bar counts Sharing's one change, not three.
            assert_eq!(m.pending().unwrap().summary, hyprforge_ui::widgets::pending_label(1));
            let _ = m.update(Message::Commit);
            assert!(settings_file::<portal::Settings>(&portal_toml()).allow_token_by_default);
            assert!(!wallpaper_toml().exists() && !sunset_toml().exists(), "the other pages' files are not written");
            assert_eq!(m.wallpapers.entries[0].timeout, None, "nor their stored values changed");
            assert_eq!(m.sunset.profiles[0].temperature, sunset::Profile::default().temperature);
            assert!(m.drafts.contains_key(&(0, Field::Timeout)) && m.drafts.contains_key(&(0, Field::Temperature)));

            // Sharing changes again; Apply on Wallpaper leaves that file alone.
            let _ = m.update(Message::PortalToggled(Field::AllowToken, false));
            let sharing_bytes = std::fs::read(portal_toml()).unwrap();
            m.tab = Tab::Wallpaper;
            assert_eq!(m.pending().unwrap().summary, hyprforge_ui::widgets::pending_label(1));
            let _ = m.update(Message::Commit);
            assert_eq!(m.wallpapers.entries[0].timeout, Some(45));
            assert!(wallpaper_toml().exists());
            assert_eq!(std::fs::read(portal_toml()).unwrap(), sharing_bytes, "Sharing's file is as it was");
            assert!(m.drafts.contains_key(&(0, Field::AllowToken)), "its draft still waits");
            assert!(m.has_pending(Tab::ScreenSharing) && m.has_pending(Tab::NightLight));
            assert!(!m.portal_needs_restart);
            assert!(!sunset_toml().exists(), "and Night light's is still its own");
        });
    }

    fn settings_file<T: serde::de::DeserializeOwned + Default>(path: &Path) -> T {
        hyprforge_ecosystem::storage::load(path).expect("the file reads")
    }

    /// Removing row 1 makes row 2 become row 1, so a draft keyed to index
    /// 2 would reappear against a different row's values.
    #[test]
    fn removing_a_row_shifts_the_later_rows_drafts_down() {
        with_temp_config(|m| {
            for _ in 0..3 {
                let _ = m.update(Message::ProfileAdded);
            }
            let _ = m.update(Message::ProfileChanged(2, Field::Temperature, "4000".into()));
            let _ = m.update(Message::ProfileRemoved(0));

            assert_eq!(m.sunset.profiles.len(), 2);
            assert_eq!(
                m.drafts.get(&(1, Field::Temperature)).map(String::as_str),
                Some("4000"),
                "the draft must follow its row down"
            );
            assert!(!m.drafts.contains_key(&(2, Field::Temperature)));
        });
    }

    /// The three lists share one draft map but have separate indices, so
    /// removing a wallpaper must not disturb a profile's drafts.
    #[test]
    fn removing_a_row_leaves_other_tabs_drafts_alone() {
        with_temp_config(|m| {
            let _ = m.update(Message::WallpaperAdded);
            let _ = m.update(Message::ProfileAdded);
            let _ = m.update(Message::ProfileChanged(0, Field::Temperature, "4000".into()));
            let _ = m.update(Message::WallpaperRemoved(0));
            assert_eq!(
                m.drafts.get(&(0, Field::Temperature)).map(String::as_str),
                Some("4000")
            );
        });
    }

    /// A refused push means the setting is saved but the screen did not
    /// change — calling that "applied" is the failure this project keeps
    /// meeting.
    #[test]
    fn a_refused_push_is_reported_as_an_error_not_a_success() {
        with_temp_config(|m| {
            let _ = m.update(Message::Applied(
                Tab::Wallpaper,
                Ok(Applied::PartlyRefused(vec!["/w/gone.png".into()])),
            ));
            assert!(m.status.is_none(), "it did not succeed");
            let error = m.error.clone().unwrap();
            assert!(error.contains("/w/gone.png"), "{error}");
        });
    }

    /// Builds every tab in each state it can be in.
    #[test]
    fn the_screen_builds_in_every_state() {
        with_temp_config(|m| {
            let scale = FontScale::default();
            for tab in Tab::ALL {
                let _ = m.update(Message::TabSelected(tab));
                let _ = m.view(scale);
            }

            let _ = m.update(Message::Loaded(Loaded {
                images: vec!["/w/a.png".into()],
                monitors: vec!["eDP-2".into()],
            }));
            let _ = m.update(Message::WallpaperAdded);
            let _ = m.update(Message::ProfileAdded);
            let _ = m.update(Message::ListenerAdded);
            m.idle_needs_restart = true;
            m.error = Some("something failed".into());
            m.status = Some("saved".into());
            m.store_unreadable = Some("bad toml".into());
            for tab in Tab::ALL {
                let _ = m.update(Message::TabSelected(tab));
                let _ = m.view(scale);
            }
        });
    }

    // --- tray preferences: keep awake / night light ------------------------

    /// Like `with_temp_config`, but `setup` runs against the temp directory
    /// *before* `DesktopModule::new()` is called — needed for a test that
    /// wants a `tray.toml` already on disk (or already corrupt) for the
    /// constructor itself to read. `with_temp_config` can't do this: its
    /// `f` only runs after the module is built.
    fn with_temp_config_setup<T>(
        setup: impl FnOnce(&std::path::Path),
        f: impl FnOnce(&mut DesktopModule) -> T,
    ) -> T {
        crate::modules::with_temp_env(|dir| {
            setup(dir);
            let (mut module, _) = DesktopModule::new();
            f(&mut module)
        })
    }

    /// A missing `tray.toml` is first run: the two icons this screen owns
    /// default to *off* (unlike network/bluetooth), and nothing about a
    /// missing file is reported as an error — the same distinction
    /// `hyprforge_tray::prefs::load` documents, one layer up.
    #[test]
    fn a_missing_tray_toml_is_first_run_and_both_new_icons_read_as_off() {
        with_temp_config(|m| {
            let prefs = m.tray_prefs.as_ref().expect("a missing file is defaults, not an error");
            assert!(!prefs.keep_awake, "keep_awake defaults to off");
            assert!(!prefs.night_light, "night_light defaults to off");
            assert!(m.error.is_none(), "a first run is not a load failure");
        });
    }

    /// The rule this feature is most likely to break: a `tray.toml` that
    /// exists and will not parse must be reported in the screen's own error
    /// banner, and a subsequent toggle (of either icon this screen owns)
    /// must not then overwrite it with a freshly-guessed default.
    #[test]
    fn an_unreadable_tray_toml_is_reported_and_not_overwritten_by_a_toggle() {
        with_temp_config_setup(
            |dir| {
                let tray_toml = dir.join("hyprforge").join("tray.toml");
                std::fs::create_dir_all(tray_toml.parent().unwrap()).unwrap();
                std::fs::write(&tray_toml, "night_light = yes please\n").unwrap();
            },
            |m| {
                assert!(m.tray_prefs.is_err(), "a malformed file must not be treated as defaults");
                assert!(
                    m.error.as_ref().is_some_and(|e| e.contains("tray.toml")),
                    "the failure must reach the screen's own error banner, got {:?}",
                    m.error
                );

                let tray_toml = hyprforge_tray::prefs::path();
                let before = std::fs::read_to_string(&tray_toml).unwrap();
                let _ = m.update(Message::NightLightTrayToggled(false));
                let _ = m.update(Message::KeepAwakeTrayToggled(true));
                let after = std::fs::read_to_string(&tray_toml).unwrap();
                assert_eq!(
                    before, after,
                    "a toggle must never overwrite a file it could not read"
                );
            },
        );
    }

    /// Toggling the icon this screen owns must leave the *other three*
    /// icons' settings exactly as they were — never re-derived as a
    /// default, or switching keep-awake on would silently also flip
    /// network, bluetooth or night light.
    #[test]
    fn toggling_the_keep_awake_tray_setting_preserves_the_other_three() {
        with_temp_config(|m| {
            let _ = m.update(Message::KeepAwakeTrayToggled(true));
            let prefs = hyprforge_tray::prefs::load().unwrap();
            assert!(prefs.keep_awake, "the icon this screen owns was switched on");
            assert!(prefs.network, "network's setting must survive untouched");
            assert!(prefs.bluetooth, "bluetooth's setting must survive untouched");
            assert!(!prefs.night_light, "night_light's setting must survive untouched");
        });
    }

    /// Same property as above, for the other icon this screen owns.
    #[test]
    fn toggling_the_night_light_tray_setting_preserves_the_other_three() {
        with_temp_config(|m| {
            let _ = m.update(Message::NightLightTrayToggled(true));
            let prefs = hyprforge_tray::prefs::load().unwrap();
            assert!(prefs.night_light, "the icon this screen owns was switched on");
            assert!(prefs.network, "network's setting must survive untouched");
            assert!(prefs.bluetooth, "bluetooth's setting must survive untouched");
            assert!(!prefs.keep_awake, "keep_awake's setting must survive untouched");
        });
    }
}

/// Sharing and More sharing settings: what every row does, what they say, and
/// what is never done without a press.
#[cfg(test)]
mod sharing_tests {
    use super::*;
    use crate::modules::testing::outputs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn with_temp_config<T>(f: impl FnOnce(&mut DesktopModule) -> T) -> T {
        crate::modules::with_temp_env(|_dir| {
            let (mut module, _) = DesktopModule::new();
            module.tab = Tab::ScreenSharing;
            f(&mut module)
        })
    }

    fn simulator(element: Element<'_, Message>) -> iced_test::Simulator<'_, Message> {
        iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(900.0, 1400.0), element)
    }

    fn scale() -> FontScale {
        FontScale::default()
    }

    fn sharing(m: &DesktopModule, names: bool) -> Element<'_, Message> {
        m.sharing_page(scale(), names, Instant::now())
    }

    fn more(m: &DesktopModule, names: bool) -> Element<'_, Message> {
        m.more_sharing_page(scale(), names, Instant::now())
    }

    fn says(element: Element<'_, Message>, text: &str) -> bool {
        simulator(element).find(text).is_ok()
    }

    /// Whether any text on the page *contains* `needle`. `Simulator::find`
    /// matches a whole line, which is right for "the page says X" and
    /// useless for "the page never names Y": a line that says "Unit
    /// xdg-desktop-portal-hyprland.service not found." is not the line
    /// "xdg-desktop-portal".
    fn mentions(element: Element<'_, Message>, needle: &str) -> bool {
        use iced_test::selector::Candidate;
        let mut sim = simulator(element);
        sim.find(|candidate: Candidate<'_>| match candidate {
            Candidate::Text { content, .. } if content.contains(needle) => Some(()),
            _ => None,
        })
        .is_ok()
    }

    fn pressing(element: Element<'_, Message>, text: &str) -> Vec<Message> {
        let mut sim = simulator(element);
        sim.click(text).unwrap_or_else(|_| panic!("a row or button saying {text:?}"));
        sim.into_messages().collect()
    }

    fn settings_on_disk() -> portal::Settings {
        hyprforge_ecosystem::storage::load(&portal_toml()).expect("screen-sharing.toml reads")
    }

    #[test]
    fn sharing_has_the_link_to_more_sharing_settings_first_then_two_rows() {
        with_temp_config(|m| {
            let mut sim = simulator(sharing(m, false));
            let y = |sim: &mut iced_test::Simulator<'_, Message>, label: &str| crate::modules::testing::row_y(sim, label);
            let link = y(&mut sim, "More sharing settings");
            let remember = y(&mut sim, "Apps remember what I chose to share");
            let pointer = y(&mut sim, "Show the pointer in a shared screen");
            assert!(link < remember && remember < pointer, "{link} {remember} {pointer}");
            // A gap, and not a hairline, between the link and the rows.
            let row = remember - link;
            let rows = pointer - remember;
            assert!(row > rows + 10.0, "the link stands a gap clear of the rows ({row} against {rows})");
            // Nothing else is on the page: no caption, no restart, no import.
            drop(sim);
            for absent in ["Restart", "still using", "Frame rate", "xdg-desktop-portal", "Firefox", "Chrome", "Discord"] {
                assert!(!mentions(sharing(m, false), absent), "{absent:?} is on the page");
            }
            assert_eq!(opens(&Message::OpenMore), Some(Page::MoreSharingSettings));
            assert_eq!(pressing(sharing(m, false), "More sharing settings").len(), 1);
        });
    }

    #[test]
    fn every_sharing_row_waits_for_apply_and_apply_writes_them_together() {
        with_temp_config(|m| {
            for message in [
                Message::PortalToggled(Field::AllowToken, true),
                Message::PortalCursorMode(portal::CursorMode::Embedded),
                Message::PortalChanged(Field::MaxFps, "60".into()),
                Message::PortalChanged(Field::PickerBinary, "my-picker".into()),
                Message::PortalToggled(Field::ForceShm, true),
            ] {
                let task = m.update(message);
                assert_eq!(task.units(), 0, "a row changing does nothing but hold a draft");
            }
            assert!(!portal_toml().exists(), "nothing is on disk before Apply");
            assert_eq!(m.portal, portal::Settings::default(), "and nothing is stored");
            let waiting = m.pending().expect("the Apply bar has something to say");
            assert!(waiting.summary.contains('5'), "{}", waiting.summary);

            let _ = m.update(Message::Commit);
            let written = settings_on_disk();
            assert!(written.allow_token_by_default && written.force_shm);
            assert_eq!(written.cursor_mode, portal::CursorMode::Embedded);
            assert_eq!(written.max_fps, Some(60));
            assert_eq!(written.custom_picker_binary, "my-picker");
            assert!(m.pending().is_none(), "applied, so nothing waits");
        });
    }

    #[test]
    fn a_switch_pressed_twice_is_not_a_change() {
        with_temp_config(|m| {
            let _ = m.update(Message::PortalToggled(Field::AllowToken, true));
            assert!(m.pending().is_some());
            let _ = m.update(Message::PortalToggled(Field::AllowToken, false));
            assert!(m.pending().is_none(), "back to what is stored: nothing to apply");
            let _ = m.update(Message::PortalChanged(Field::PickerBinary, "  ".into()));
            assert!(m.pending().is_none(), "a space typed in an empty field is not a picker");
        });
    }

    #[test]
    fn discard_puts_every_sharing_row_back_and_leaves_another_pages_drafts_alone() {
        with_temp_config(|m| {
            let _ = m.update(Message::PortalToggled(Field::AllowToken, true));
            let _ = m.update(Message::PortalChanged(Field::MaxFps, "30".into()));
            let _ = m.update(Message::WallpaperChanged(0, Field::Timeout, "9".into()));
            let discard = m.pending().and_then(|p| p.discard).expect("Sharing's changes can be taken back");
            let _ = m.update(discard);
            assert!(!m.has_pending(Tab::ScreenSharing));
            assert!(!m.flag(Field::AllowToken), "the switch is back where it was");
            assert_eq!(m.frame_rate(), FrameRate::new(None));
            assert!(m.has_pending(Tab::Wallpaper), "the other page's draft is not Sharing's to drop");
            assert!(!portal_toml().exists(), "and discarding writes nothing");
        });
    }

    #[test]
    fn the_pointer_choices_are_settings_own_words_and_store_the_portals_values() {
        let table = [
            (portal::CursorMode::Default, "When the app asks", 0),
            (portal::CursorMode::Hidden, "Never", 1),
            (portal::CursorMode::Embedded, "Always", 2),
        ];
        assert_eq!(Pointer::ALL.map(|p| p.to_string()), ["When the app asks", "Never", "Always"]);
        with_temp_config(|m| {
            // From Embedded round to Default last, so every choice differs
            // from what is stored when it is made.
            for (mode, words, int) in [table[1], table[2], table[0]] {
                let _ = m.update(Message::PortalCursorMode(mode));
                assert_eq!(m.pointer().to_string(), words);
                let _ = m.update(Message::Commit);
                assert_eq!(m.portal.cursor_mode.as_int(), int, "{words}");
                assert_eq!(settings_on_disk().cursor_mode.as_int(), int, "{words} on disk");
            }
        });
        // The library's own labels are untouched by this.
        assert_eq!(portal::CursorMode::Embedded.label(), "Show the pointer");
    }

    #[test]
    fn the_frame_rate_list_offers_30_60_the_default_and_no_limit_and_shows_any_other_value_as_itself() {
        let names = |current: Option<i64>| -> Vec<String> {
            FrameRate::choices(FrameRate::new(current)).iter().map(|r| r.to_string()).collect()
        };
        assert_eq!(names(None), ["Up to 30 a second", "Up to 60 a second", "Up to 120 a second", "No limit"]);
        assert_eq!(
            names(Some(75)),
            ["Up to 30 a second", "Up to 60 a second", "Up to 75 a second", "Up to 120 a second", "No limit"],
            "a value set by hand is listed as itself, in its place"
        );
        assert_eq!(names(Some(120)), names(None), "the default written out is not a second entry");
        assert_eq!(FrameRate::new(Some(120)), FrameRate::new(None), "it is the same choice, so the row never offers to change it to itself");
        with_temp_config(|m| {
            m.portal.max_fps = Some(120);
            let _ = m.update(Message::PortalChanged(Field::MaxFps, FrameRate::new(None).text()));
            assert!(m.pending().is_none(), "choosing the default over a stored 120 is not a change");
        });
        assert_eq!(names(Some(0)), names(None), "no limit is already there");
        with_temp_config(|m| {
            m.portal.max_fps = Some(75);
            assert_eq!(m.frame_rate().to_string(), "Up to 75 a second", "and it is what the row shows");
            assert!(says(more(m, false), "Frame rate"));
        });
    }

    #[test]
    fn the_portals_default_frame_rate_and_no_limit_are_different_choices() {
        assert_ne!(FrameRate(None), FrameRate(Some(0)));
        assert_ne!(FrameRate(None).text(), FrameRate(Some(0)).text());
        with_temp_config(|m| {
            let _ = m.update(Message::PortalChanged(Field::MaxFps, FrameRate(Some(0)).text()));
            let _ = m.update(Message::Commit);
            assert_eq!(m.portal.max_fps, Some(0), "no limit is stored as 0");
            let _ = m.update(Message::PortalChanged(Field::MaxFps, FrameRate(None).text()));
            let _ = m.update(Message::Commit);
            assert_eq!(m.portal.max_fps, None, "the default leaves the portal's own, and is not 0");
            assert_eq!(FrameRate(Some(0)).to_string(), "No limit");
            assert_eq!(FrameRate(None).to_string(), "Up to 120 a second");
        });
    }

    #[test]
    fn the_restart_row_appears_after_apply_and_says_what_restarting_costs_before_it_is_pressed() {
        with_temp_config(|m| {
            assert!(!says(sharing(m, false), "Screen sharing is still using the old settings"), "not before an Apply");
            let _ = m.update(Message::Applied(Tab::ScreenSharing, Ok(Applied::NeedsRestart)));
            for page in [sharing(m, false), more(m, false)] {
                let mut sim = simulator(page);
                assert!(sim.find("Screen sharing is still using the old settings").is_ok());
                assert!(sim.find("Restarting it ends a share that's running").is_ok(), "said before it is pressed");
                assert!(sim.find("Restart").is_ok());
            }
            // Nothing began: applying is not restarting.
            assert!(!m.portal_restarting);
        });
    }

    #[test]
    fn the_restart_row_stays_until_the_restart_is_done_whatever_else_is_applied() {
        with_temp_config(|m| {
            let _ = m.update(Message::Applied(Tab::ScreenSharing, Ok(Applied::NeedsRestart)));
            // Wallpaper applied a minute later; the user left and came back.
            let _ = m.update(Message::Applied(Tab::Wallpaper, Ok(Applied::Live)));
            let _ = m.update(Message::TabSelected(Tab::Wallpaper));
            let _ = m.update(Message::TabSelected(Tab::ScreenSharing));
            assert!(says(sharing(m, false), "Screen sharing is still using the old settings"));
            // A save that could not tell whether the portal is running is owed one too.
            let _ = m.update(Message::Applied(Tab::ScreenSharing, Ok(Applied::DaemonNotRunning)));
            assert!(!says(sharing(m, false), "Screen sharing is still using the old settings"), "nothing runs on old settings");
            let _ = m.update(Message::Applied(Tab::ScreenSharing, Ok(Applied::DaemonUnknown)));
            assert!(says(sharing(m, false), "Screen sharing is still using the old settings"));
        });
    }

    static ASKED_ONCE: AtomicUsize = AtomicUsize::new(0);
    fn restarts_once() -> Result<(), String> {
        ASKED_ONCE.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    #[test]
    fn restart_runs_off_the_window_and_a_second_press_waits_for_it() {
        with_temp_config(|m| {
            m.set_restarter(restarts_once);
            // No restart is owed: a stray message is not a press.
            assert_eq!(m.update(Message::RestartPortal).units(), 0);
            assert!(!m.portal_restarting);

            let _ = m.update(Message::Applied(Tab::ScreenSharing, Ok(Applied::NeedsRestart)));
            assert_eq!(ASKED_ONCE.load(Ordering::SeqCst), 0, "applying asked for nothing");
            let task = m.update(Message::RestartPortal);
            assert!(task.units() > 0, "the restart is a task, not a call inside update");
            assert!(m.portal_restarting);
            assert_eq!(ASKED_ONCE.load(Ordering::SeqCst), 0, "update itself ran nothing: the window did not wait");
            // While it runs the row says so, and pressing again does nothing.
            assert!(says(sharing(m, false), "Restarting\u{2026}"));
            assert_eq!(m.update(Message::RestartPortal).units(), 0, "a second press waits");
            assert!(pressing_sends_nothing(sharing(m, false), "Restarting\u{2026}"));

            // Run against the stand-in, which asks nothing of this machine.
            let sent = outputs(task);
            assert_eq!(ASKED_ONCE.load(Ordering::SeqCst), 1, "asked exactly once");
            assert!(matches!(sent.as_slice(), [Message::PortalRestarted(Ok(()))]), "{sent:?}");
            let _ = m.update(sent.into_iter().next().unwrap());
            assert!(!m.portal_restarting && !m.portal_needs_restart, "done: the row goes");
        });
    }

    fn pressing_sends_nothing(element: Element<'_, Message>, text: &str) -> bool {
        let mut sim = simulator(element);
        let _ = sim.click(text);
        sim.into_messages().count() == 0
    }

    #[test]
    fn a_failed_restart_says_couldnt_restart_screen_sharing_on_its_row() {
        with_temp_config(|m| {
            let _ = m.update(Message::Applied(Tab::ScreenSharing, Ok(Applied::NeedsRestart)));
            m.portal_restarting = true;
            let reason = "Unit xdg-desktop-portal-hyprland.service not found.";
            let _ = m.update(Message::PortalRestarted(Err(reason.into())));
            assert!(!m.portal_restarting);
            assert!(m.portal_needs_restart, "it is still owed");
            assert!(says(sharing(m, false), "Couldn't restart screen sharing"));
            assert!(!says(sharing(m, false), "Restarting it ends a share that's running"), "the hint is the failure");
            for named in ["xdg-desktop-portal", "systemctl", "Unit", "not found"] {
                assert!(!mentions(sharing(m, false), named), "{named:?} is said on the row");
            }
            assert!(says(sharing(m, true), "Unit xdg-desktop-portal-hyprland.service not found."), "the reason is on the config-names line");
            // And it can be tried again.
            assert!(matches!(pressing(sharing(m, false), "Restart").as_slice(), [Message::RestartPortal]));
        });
    }

    static ASKED_NEVER: AtomicUsize = AtomicUsize::new(0);
    fn restarts_never() -> Result<(), String> {
        ASKED_NEVER.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    #[test]
    fn apply_never_restarts_screen_sharing_by_itself() {
        with_temp_config(|m| {
            m.set_restarter(restarts_never);
            let _ = m.update(Message::PortalToggled(Field::AllowToken, true));
            let _ = m.update(Message::Commit);
            for outcome in [Applied::NeedsRestart, Applied::DaemonUnknown, Applied::DaemonNotRunning] {
                let after = m.update(Message::Applied(Tab::ScreenSharing, Ok(outcome)));
                assert_eq!(after.units(), 0, "an apply that finished starts nothing");
                assert!(!m.portal_restarting);
            }
            assert_eq!(ASKED_NEVER.load(Ordering::SeqCst), 0);
        });
    }

    #[test]
    fn an_unreadable_portal_file_leaves_one_row_and_apply_never_writes_over_it() {
        crate::modules::with_temp_env(|_dir| {
            let path = portal_toml();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let bytes = "max_fps = [this is not toml\n";
            std::fs::write(&path, bytes).unwrap();
            let (mut m, _) = DesktopModule::new();
            assert!(m.unreadable_in(Tab::ScreenSharing));
            m.tab = Tab::ScreenSharing;
            assert!(says(sharing(&m, false), "Couldn't read your screen sharing settings"));
            assert!(says(more(&m, false), "Couldn't read your screen sharing settings"));
            for gone in ["Apps remember", "More sharing settings", "Frame rate", "Restart", "Import"] {
                assert!(!mentions(sharing(&m, false), gone), "{gone:?} is drawn over a file that will not read");
                assert!(!mentions(more(&m, false), gone), "{gone:?} is drawn over a file that will not read");
            }
            assert!(m.sharing_search_entries().is_empty() && m.more_sharing_search_entries().is_empty());
            // Even a draft that got in cannot be applied over it.
            let _ = m.update(Message::PortalToggled(Field::AllowToken, true));
            let _ = m.update(Message::Commit);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), bytes, "the file is as it was");
            assert!(m.sharing_error.is_some(), "and the failure is not swallowed");
        });
    }

    #[test]
    fn a_value_the_page_cannot_use_is_said_on_its_own_row() {
        with_temp_config(|m| {
            m.portal.max_fps = Some(-5);
            m.portal.custom_picker_binary = "/no/such/program".into();
            let mut sim = simulator(more(m, false));
            assert!(sim.find("Frame rate can't be negative").is_ok());
            assert!(sim.find("There's no program at /no/such/program").is_ok());
            // Each on its own row: the frame rate's problem is above the picker's row.
            let frame = crate::modules::testing::row_y(&mut sim, "Frame rate");
            let problem = crate::modules::testing::row_y(&mut sim, "Frame rate can't be negative");
            let picker = crate::modules::testing::row_y(&mut sim, "Program that asks what to share");
            assert!((problem - frame).abs() < 40.0 && problem < picker, "{frame} {problem} {picker}");
            // And Sharing, which has neither row, says neither.
            assert!(!says(sharing(m, false), "negative") && !says(sharing(m, false), "no program"));
        });
    }

    #[test]
    fn a_failed_save_is_one_plain_row_at_the_top_with_its_reason_only_on_the_config_line() {
        crate::modules::with_temp_env(|_dir| {
            let (mut m, _) = DesktopModule::new();
            m.tab = Tab::ScreenSharing;
            make_the_store_refuse_a_save();
            let _ = m.update(Message::PortalToggled(Field::AllowToken, true));
            let _ = m.update(Message::Commit);
            for page in [sharing(&m, false), more(&m, false)] {
                assert!(mentions(page, "Couldn't save your screen sharing settings"));
            }
            assert!(!mentions(sharing(&m, false), "screen-sharing.toml"), "the reason is not plain words");
            assert!(!mentions(more(&m, false), "screen-sharing.toml"));
            assert!(mentions(sharing(&m, true), "screen-sharing.toml"));
            {
                let mut sim = simulator(sharing(&m, false));
                let failed = crate::modules::testing::row_y(&mut sim, "Couldn't save your screen sharing settings");
                let link = crate::modules::testing::row_y(&mut sim, "More sharing settings");
                assert!(failed < link, "at the page's top");
            }
            // Not in the old pages' banner either.
            assert!(m.error.is_none());
            // A try that works takes it away.
            std::fs::write(portal_toml(), "").unwrap();
            let _ = m.update(Message::Commit);
            assert!(!says(sharing(&m, false), "Couldn't save your screen sharing settings"));
        });
    }

    /// The file `screen-sharing.toml` now holds something that will not
    /// parse, after the module loaded it: the library refuses to write over
    /// it, which is a real failing save and no stand-in.
    fn make_the_store_refuse_a_save() {
        let path = portal_toml();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "max_fps = [broken\n").unwrap();
    }

    #[test]
    fn a_save_that_fails_keeps_the_choices_waiting_and_the_store_as_it_was_and_apply_can_be_retried() {
        crate::modules::with_temp_env(|_dir| {
            let path = portal_toml();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "max_fps = 30\n").unwrap();
            let (mut m, _) = DesktopModule::new();
            m.tab = Tab::ScreenSharing;
            let before = m.portal.clone();
            assert_eq!(before.max_fps, Some(30));

            make_the_store_refuse_a_save();
            let broken = std::fs::read(&path).unwrap();
            let _ = m.update(Message::PortalToggled(Field::AllowToken, true));
            let _ = m.update(Message::PortalCursorMode(portal::CursorMode::Embedded));
            let _ = m.update(Message::PortalChanged(Field::MaxFps, "60".into()));
            let failed = m.update(Message::Commit);

            assert_eq!(failed.units(), 0, "nothing is handed to the portal's config");
            assert_eq!(m.portal, before, "the stored value is what was stored");
            assert_eq!(std::fs::read(&path).unwrap(), broken, "and the file is as it was");
            assert_eq!(m.drafts.len(), 3, "the choices still wait");
            assert_eq!(m.pending().unwrap().summary, hyprforge_ui::widgets::pending_label(3), "so does the bar");
            assert!(m.flag(Field::AllowToken) && m.frame_rate().stored() == Some(60), "the rows show the choices");
            assert!(m.sharing_error.is_some());
            assert!(says(sharing(&m, false), "Couldn't save your screen sharing settings"));

            // The cause fixed, the same Apply goes through.
            std::fs::write(&path, "max_fps = 30\n").unwrap();
            let retry = m.update(Message::Commit);
            assert!(retry.units() > 0, "now it is handed on");
            assert!(m.drafts.is_empty() && m.sharing_error.is_none());
            let written = settings_on_disk();
            assert!(written.allow_token_by_default);
            assert_eq!(written.max_fps, Some(60));
            assert_eq!(written.cursor_mode, portal::CursorMode::Embedded);
        });
    }

    #[test]
    fn a_wallpaper_save_that_fails_gives_the_same_back_what_was_taken() {
        crate::modules::with_temp_env(|_dir| {
            let (mut m, _) = DesktopModule::new();
            m.tab = Tab::Wallpaper;
            let _ = m.update(Message::WallpaperAdded);
            let path = wallpaper_toml();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "entries = [broken\n").unwrap();
            let _ = m.update(Message::WallpaperChanged(0, Field::Timeout, "45".into()));
            let _ = m.update(Message::Commit);
            assert_eq!(m.wallpapers.entries[0].timeout, None, "not stored: it was not written");
            assert!(m.drafts.contains_key(&(0, Field::Timeout)), "still waiting");
            assert!(m.error.is_some(), "and said, in the banner that page has");
            std::fs::remove_file(&path).unwrap();
            assert!(m.update(Message::Commit).units() > 0);
            assert_eq!(m.wallpapers.entries[0].timeout, Some(45));
            assert!(m.drafts.is_empty());
        });
    }

    #[test]
    fn a_store_written_but_not_applied_says_couldnt_apply_not_couldnt_save() {
        with_temp_config(|m| {
            let _ = m.update(Message::Applied(Tab::ScreenSharing, Err("couldn't write xdph.conf".into())));
            assert!(mentions(sharing(m, false), "Couldn't apply your screen sharing settings"));
            assert!(!mentions(sharing(m, false), "Couldn't save"));
            assert!(!mentions(sharing(m, false), "xdph.conf"), "the reason is the config line's");
            assert!(mentions(sharing(m, true), "xdph.conf"));
            assert!(m.error.is_none());
            let _ = m.update(Message::Applied(Tab::ScreenSharing, Ok(Applied::DaemonNotRunning)));
            assert!(!mentions(sharing(m, false), "Couldn't apply"));
        });
    }

    fn sleeps_past_the_bound() -> Result<(), String> {
        std::thread::sleep(std::time::Duration::from_millis(400));
        Ok(())
    }

    #[test]
    fn a_restart_that_never_answers_ends_busy_and_says_it_could_not_restart() {
        with_temp_config(|m| {
            m.set_restarter(sleeps_past_the_bound);
            m.set_restart_bound(std::time::Duration::from_millis(20));
            let _ = m.update(Message::Applied(Tab::ScreenSharing, Ok(Applied::NeedsRestart)));
            let sent = outputs(m.update(Message::RestartPortal));
            assert!(matches!(sent.as_slice(), [Message::PortalRestarted(Err(_))]), "{sent:?}");
            let _ = m.update(sent.into_iter().next().unwrap());
            assert!(!m.portal_restarting, "no longer busy");
            assert!(m.portal_needs_restart, "still owed");
            assert!(says(sharing(m, false), "Couldn't restart screen sharing"));
            assert!(matches!(pressing(sharing(m, false), "Restart").as_slice(), [Message::RestartPortal]));
        });
    }

    #[test]
    fn sharing_names_no_portal_program_or_browser_unless_config_names_are_shown() {
        with_temp_config(|m| {
            let _ = m.update(Message::Applied(Tab::ScreenSharing, Ok(Applied::NeedsRestart)));
            let _ = m.update(Message::PortalRestarted(Err("Unit xdg-desktop-portal-hyprland.service not found.".into())));
            for named in ["xdg-desktop-portal", "xdph", "Firefox", "Chrome", "Discord", "systemctl", "screencopy"] {
                assert!(!mentions(sharing(m, false), named), "Sharing names {named:?}");
                assert!(!mentions(more(m, false), named), "More sharing settings names {named:?}");
            }
            assert!(mentions(sharing(m, true), "xdg-desktop-portal"), "with names shown the reason is there");
            assert!(says(sharing(m, true), "screencopy:allow_token_by_default"));
            assert!(says(sharing(m, true), "screencopy:custom_cursor_mode"));
            assert!(says(more(m, true), "screencopy:max_fps"));
            assert!(says(more(m, true), "screencopy:custom_picker_binary"));
            assert!(says(more(m, true), "screencopy:force_shm"));
        });
    }

    #[test]
    fn a_sharing_setting_is_found_by_its_words_and_by_its_screencopy_key_while_names_are_shown() {
        with_temp_config(|m| {
            let labels: Vec<_> = m.sharing_search_entries().iter().map(|e| (e.label, e.key)).collect();
            assert_eq!(
                labels,
                [
                    ("Apps remember what I chose to share", "screencopy:allow_token_by_default"),
                    ("Show the pointer in a shared screen", "screencopy:custom_cursor_mode"),
                ]
            );
            let labels: Vec<_> = m.more_sharing_search_entries().iter().map(|e| (e.label, e.key)).collect();
            assert_eq!(
                labels,
                [
                    ("Frame rate", "screencopy:max_fps"),
                    ("Program that asks what to share", "screencopy:custom_picker_binary"),
                    ("Use the slower capture path", "screencopy:force_shm"),
                ]
            );
            // Each brings its own row into view.
            let every = m.sharing_search_entries().into_iter().chain(m.more_sharing_search_entries());
            let rows: Vec<_> = every.map(|e| format!("{:?}", e.reveal)).collect();
            assert_eq!(rows.len(), 5);
            assert!(rows.iter().all(|r| r.starts_with("[Highlight(")), "{rows:?}");
            let revealed = m.more_sharing_search_entries().into_iter().find(|e| e.key == "screencopy:max_fps").unwrap();
            for message in revealed.reveal {
                let _ = m.update(message);
            }
            assert!(m.is_outlined(Row::FrameRate) && !m.is_outlined(Row::Picker));
        });
    }

    #[test]
    fn the_old_import_offer_is_still_there_while_xdph_conf_exists() {
        with_temp_config(|m| {
            assert!(!says(sharing(m, false), "Import from this daemon's own config"), "nothing to read, nothing offered");
            let path = DesktopModule::daemon_config_path(Tab::ScreenSharing);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "screencopy {\n    max_fps = 30\n}\n").unwrap();
            assert!(says(sharing(m, false), "Import from this daemon's own config"));
            assert!(!says(more(m, false), "Import from this daemon's own config"), "on Sharing only");
            let _ = m.update(Message::AdoptOpen);
            assert!(says(sharing(m, false), "Import what's ticked"));
        });
    }
}
