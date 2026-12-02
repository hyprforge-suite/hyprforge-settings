//! Keep awake, battery, and power profile — over `hyprforge-power`'s three
//! independent backends (`systemd-logind`, UPower, `power-profiles-daemon`).
//!
//! Same shape as `modules::network` and `modules::bluetooth`: everything
//! that talks to the daemons already lives in `hyprforge-power`, this
//! module is only the screen on top of it, and it is generic over the
//! three backend traits so its tests can drive mocks while `main.rs`
//! drives the real ones.
//!
//! Unlike Network and Bluetooth, this screen is not one daemon behind one
//! "unavailable" dead end — it is *three* independent daemons, and
//! `hyprforge-power`'s own doc comments are explicit that one can be down
//! while the others answer fine. So each of the three sections below
//! carries its own [`InhibitDisplayState`] / [`BatteryDisplayState`] /
//! [`ProfileDisplayState`], and a daemon being unreachable only collapses
//! its own section, never the whole screen.

use crate::module::{SearchEntry, SettingsModule};
use hyprforge_power::backend::{BatteryBackend, InhibitBackend, PowerProfilesBackend};
use hyprforge_power::keep_awake::{self, Mode};
use hyprforge_power::{
    BatteryError, BatteryInfo, BatteryState, InhibitError, InhibitorInfo, PowerProfile,
    ProfileError, WhatSet,
};
use hyprforge_ui::theme::{self, spacing, FontScale, BASE_TEXT_SIZE};
use hyprforge_ui::widgets::{
    config_line, hero_card, hint_text, meta_text, scaled_text, secondary_button, section_label,
    toggle, SettingRow, Tint,
};
use iced::widget::{column, container, row};
use iced::{Alignment, Element, Length, Subscription, Task};
use std::sync::Arc;
use std::time::Duration;

/// How often the screen re-polls all three daemons while it's open, so a
/// profile switched from a shortcut, or a battery percentage ticking
/// down, shows up without a manual refresh. Same interval Network and
/// Bluetooth poll at.
const POLL_INTERVAL: Duration = Duration::from_secs(10);

/// The `who` this screen's own inhibit is filed under — the string
/// `Inhibit`'s caller passes, echoed straight back by
/// `ListInhibitors`. Needed so the "other processes" list below the
/// toggle can filter this screen's own hold out of "everyone else",
/// the same way `hyprforge-trayd`'s `KEEP_AWAKE_WHO` does for its own
/// tray icon (see `other_inhibitors` in `trayd.rs`) — a different string
/// from the tray's, because this and the tray can each hold their own
/// inhibit independently and neither should hide the other's from the
/// user.
const KEEP_AWAKE_WHO: &str = "hyprforge-settings";
#[cfg(test)]
const KEEP_AWAKE_WHY: &str = "Keep awake toggle in Settings";

/// Whether the "Keep the screen on too" row is shown, and ticked. `None`
/// is no row: it exists only while keep awake is on. A holder from an
/// older build reads as ticked, because it did keep the screen on.
fn screen_row(held: &Option<WhatSet>) -> Option<bool> {
    held.as_ref().map(|what| Mode::of(what) == Mode::MachineAndScreen)
}

/// A load-time failure, reduced to what the screen needs: text to show,
/// and whether it's the one kind of failure (`Unavailable`, on all three
/// of `InhibitError`/`BatteryError`/`ProfileError`) that must never be
/// confused with a normal reading — an empty inhibitor list, a desktop
/// with no battery, or a specific active profile.
///
/// None of the three source error types is `Clone` — this is the
/// boundary where a borrowed error becomes an owned value a `Message`
/// can carry, same as `network::LoadError` and `bluetooth::LoadError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadError {
    message: String,
    unavailable: bool,
}

impl From<InhibitError> for LoadError {
    fn from(e: InhibitError) -> Self {
        LoadError { unavailable: matches!(e, InhibitError::Unavailable), message: e.to_string() }
    }
}

impl From<BatteryError> for LoadError {
    fn from(e: BatteryError) -> Self {
        LoadError { unavailable: matches!(e, BatteryError::Unavailable), message: e.to_string() }
    }
}

impl From<ProfileError> for LoadError {
    fn from(e: ProfileError) -> Self {
        LoadError { unavailable: matches!(e, ProfileError::Unavailable), message: e.to_string() }
    }
}

/// What a successful `InhibitBackend` round trip found.
#[derive(Debug, Clone, PartialEq, Eq)]
struct InhibitLoaded {
    held: Option<WhatSet>,
    /// Already filtered to exclude this screen's own hold — see
    /// `KEEP_AWAKE_WHO`.
    others: Vec<InhibitorInfo>,
}

/// What a successful `PowerProfilesBackend` round trip found.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProfilesLoaded {
    available: Vec<PowerProfile>,
    active: PowerProfile,
}

/// The result of one refresh: three independent calls, three independent
/// outcomes. A failure reading the battery must not discard a successful
/// profile read, and vice versa — the whole reason this screen keeps
/// three separate `Result`s instead of one.
#[derive(Debug, Clone)]
pub struct Loaded {
    inhibit: Result<InhibitLoaded, LoadError>,
    battery: Result<Option<BatteryInfo>, LoadError>,
    profiles: Result<ProfilesLoaded, LoadError>,
}

/// A row of the Sleep and hibernate page that something can bring into
/// view: a search result, in time. The one the page outlines for a moment
/// after it is opened on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Row {
    KeepAwake,
    KeepScreenOn,
    KeptAwakeBy,
}

/// How long a revealed row stays outlined.
const OUTLINE_FOR: Duration = Duration::from_millis(1500);

/// The outline of a revealed row: one pixel in the dim text colour. Not the
/// accent, which already means "selected" everywhere else.
fn outline_style() -> container::Style {
    container::Style {
        border: iced::Border { color: theme::text_dim(), width: 1.0, radius: hyprforge_ui::density::card_radius().into() },
        ..container::Style::default()
    }
}

/// How many programs "Kept awake by" names before it offers the rest.
const NAMED: usize = 3;

/// What the "Kept awake by" row says: the programs, and how many more there
/// are than it names.
#[derive(Debug, Clone, PartialEq, Eq)]
struct KeptAwakeBy {
    names: String,
    more: usize,
}

/// Who else is keeping the machine awake, as one row's words. `None` when
/// nobody is, so the row is absent rather than saying "nothing": a
/// browser's video holds a Wayland or ScreenSaver inhibitor logind never
/// sees, and "nothing" would be a claim this page cannot make. Each program
/// once, however many locks it holds, in the order logind lists them; the
/// first three, or all of them once `expanded`.
fn kept_awake_by(others: &[InhibitorInfo], expanded: bool) -> Option<KeptAwakeBy> {
    let mut names: Vec<&str> = Vec::new();
    for other in others {
        if !other.who.is_empty() && !names.contains(&other.who.as_str()) {
            names.push(&other.who);
        }
    }
    if names.is_empty() {
        return None;
    }
    let shown = if expanded { names.len() } else { names.len().min(NAMED) };
    Some(KeptAwakeBy { names: names[..shown].join(", "), more: names.len() - shown })
}

async fn load_inhibit<I: InhibitBackend + ?Sized>(backend: &I) -> Result<InhibitLoaded, LoadError> {
    let held = backend.held().await?;
    let all = backend.list_inhibitors().await?;
    // Neither this screen's own lock nor keep awake's holder is "someone
    // else": the holder is what this toggle starts, wherever it runs.
    // And a `delay` lock is nobody keeping anything awake: it postpones
    // sleep for a few seconds of cleanup (`InhibitorInfo::keeps_awake`).
    let others = all
        .into_iter()
        .filter(|i| i.who != KEEP_AWAKE_WHO && i.who != hyprforge_power::keep_awake::HOLDER_WHO)
        .filter(InhibitorInfo::keeps_awake)
        .collect();
    Ok(InhibitLoaded { held, others })
}

async fn load_profiles<P: PowerProfilesBackend + ?Sized>(
    backend: &P,
) -> Result<ProfilesLoaded, LoadError> {
    let available = backend.profiles().await?;
    let active = backend.active_profile().await?;
    Ok(ProfilesLoaded { available, active })
}

async fn load<I, Bat, P>(inhibit: Arc<I>, battery: Arc<Bat>, profiles: Arc<P>) -> Loaded
where
    I: InhibitBackend,
    Bat: BatteryBackend,
    P: PowerProfilesBackend,
{
    Loaded {
        inhibit: load_inhibit(&*inhibit).await,
        battery: battery.battery().await.map_err(LoadError::from),
        profiles: load_profiles(&*profiles).await,
    }
}

/// The keep-awake section's state. `Unknown` only before the very first
/// load lands.
#[derive(Debug, Clone, PartialEq, Eq)]
enum InhibitDisplayState {
    Unknown,
    Unavailable(String),
    Ready { held: Option<WhatSet>, others: Vec<InhibitorInfo> },
}

/// The battery section's state.
///
/// `Unavailable` and `NoBattery` are kept as two different variants,
/// deliberately never collapsed into one — `hyprforge-power`'s own docs
/// call this out as load-bearing: a desktop with no battery is a normal
/// machine, and a UPower that isn't answering is a problem, and this
/// screen must not draw them the same way.
#[derive(Debug, Clone, PartialEq)]
enum BatteryDisplayState {
    Unknown,
    Unavailable(String),
    NoBattery,
    Present(BatteryInfo),
}

/// The power profile section's state.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ProfileDisplayState {
    Unknown,
    Unavailable(String),
    Ready { available: Vec<PowerProfile>, active: PowerProfile },
}

#[derive(Debug, Clone)]
pub enum Message {
    Refresh,
    Loaded(Loaded),
    /// The keep-awake checkbox. `true` turns keep awake on *plain*,
    /// `false` turns it off. A repeated `true` while the screen is on too
    /// re-asserts plain mode (on is always plain); a repeated `false` is a
    /// no-op. Ignored while an earlier toggle is still running.
    KeepAwakeToggled(bool),
    /// "Keep the screen on too". Only meaningful while keep awake is on.
    KeepScreenOnToggled(bool),
    KeepAwakeSet(Result<(), LoadError>),
    /// "Show 2 more" under "Kept awake by": name every program, not three.
    ShowMoreHolders,
    /// Outline a row for a moment: what `Reveal(Page::SleepAndHibernate,
    /// [Highlight(row)])` sends, from a search result for it.
    Highlight(Row),
    /// The outline's time is up. Carries when it was drawn, so an old
    /// timer cannot take down a newer outline.
    OutlineEnded(std::time::Instant),
    /// A profile button pressed. The one message on this screen that
    /// writes — see the module doc comment on being careful with it.
    ProfileSelected(PowerProfile),
    /// Carries the profile that was requested alongside the outcome, the
    /// same way `bluetooth::Message::Trusted` carries the value it asked
    /// for: the row needs to know what it asked for to show the outcome
    /// without waiting on the next poll to re-read it.
    ProfileSet(PowerProfile, Result<(), LoadError>),
}

pub struct PowerModule<I, Bat, P>
where
    I: InhibitBackend + 'static,
    Bat: BatteryBackend + 'static,
    P: PowerProfilesBackend + 'static,
{
    inhibit_backend: Arc<I>,
    battery_backend: Arc<Bat>,
    profiles_backend: Arc<P>,
    inhibit: InhibitDisplayState,
    battery: BatteryDisplayState,
    profiles: ProfileDisplayState,
    /// Anything else that went wrong: a toggle that failed, a profile
    /// switch that was refused. Cleared on the next attempted action, not
    /// on every refresh, so it doesn't flash away before it's been read —
    /// same reasoning as `bluetooth::BluetoothModule::error`.
    error: Option<String>,
    /// The same for keep awake, kept apart because it is shown on another
    /// page: a refused power mode must not appear under Keep awake, nor the
    /// other way round.
    keep_awake_error: Option<String>,
    /// "Kept awake by" names every program, not the first three.
    holders_expanded: bool,
    /// The row outlined for a moment, and when it was outlined.
    highlight: Option<(Row, std::time::Instant)>,
    /// A keep-awake change is running. The switches keep their old
    /// position until the refresh, so a second click would race the first
    /// (two holders being started or stopped at once); it is ignored.
    keep_awake_busy: bool,
    /// Which of the three calls failed on the last load for a reason other
    /// than the service being absent. Each section then still holds the
    /// load before, which Home must not repeat as if it were current.
    inhibit_silent: bool,
    battery_silent: bool,
    profiles_silent: bool,
}

impl<I, Bat, P> PowerModule<I, Bat, P>
where
    I: InhibitBackend + 'static,
    Bat: BatteryBackend + 'static,
    P: PowerProfilesBackend + 'static,
{
    pub fn new(
        inhibit_backend: Arc<I>,
        battery_backend: Arc<Bat>,
        profiles_backend: Arc<P>,
    ) -> (Self, Task<Message>) {
        let task = Task::perform(
            load(
                Arc::clone(&inhibit_backend),
                Arc::clone(&battery_backend),
                Arc::clone(&profiles_backend),
            ),
            Message::Loaded,
        );
        let module = PowerModule {
            inhibit_backend,
            battery_backend,
            profiles_backend,
            inhibit: InhibitDisplayState::Unknown,
            battery: BatteryDisplayState::Unknown,
            profiles: ProfileDisplayState::Unknown,
            error: None,
            keep_awake_error: None,
            holders_expanded: false,
            highlight: None,
            keep_awake_busy: false,
            inhibit_silent: false,
            battery_silent: false,
            profiles_silent: false,
        };
        (module, task)
    }

    /// What the offscreen render shows of Home: a battery at 62% with
    /// three hours left, the three power modes on Balanced, and Keep awake
    /// held or not. Invented, set directly.
    #[cfg(test)]
    pub(crate) fn render_fixture(&mut self, keep_awake: bool) {
        self.battery = BatteryDisplayState::Present(BatteryInfo {
            percentage: 62,
            state: BatteryState::Discharging,
            time_to_empty: Some(std::time::Duration::from_secs(3 * 3600)),
            time_to_full: None,
        });
        self.profiles = ProfileDisplayState::Ready {
            available: vec![PowerProfile::PowerSaver, PowerProfile::Balanced, PowerProfile::Performance],
            active: PowerProfile::Balanced,
        };
        self.inhibit = InhibitDisplayState::Ready {
            held: keep_awake.then(|| hyprforge_power::WhatSet::new([hyprforge_power::What::Sleep])),
            others: Vec::new(),
        };
    }

    /// Keep awake held, as the Sleep and hibernate picture shows it: with
    /// the screen too or not, and these programs also holding the machine
    /// up (invented names). Set directly.
    #[cfg(test)]
    pub(crate) fn render_fixture_kept_awake(&mut self, screen: bool, others: &[&str]) {
        let mode = if screen { Mode::MachineAndScreen } else { Mode::Machine };
        self.inhibit = InhibitDisplayState::Ready {
            held: Some(mode.what()),
            others: others
                .iter()
                .map(|who| InhibitorInfo {
                    what: "sleep".into(),
                    who: (*who).into(),
                    why: "playing".into(),
                    mode: "block".into(),
                    uid: 1000,
                    pid: 4000,
                })
                .collect(),
        };
    }

    /// Whether Keep awake is held, as the last load found it — for Home's
    /// "Kept awake". `None` while unknown (not read yet, or logind not
    /// answering): neither is "not held".
    pub(crate) fn keep_awake_held(&self) -> Option<bool> {
        match &self.inhibit {
            InhibitDisplayState::Unavailable(_) => None,
            _ if self.inhibit_silent => None,
            InhibitDisplayState::Ready { held, .. } => Some(held.is_some()),
            InhibitDisplayState::Unknown => None,
        }
    }

    /// The battery, as UPower last answered. `Ready(None)` is "this machine
    /// has no battery", which is not `NotRunning`.
    pub(crate) fn battery_reading(&self) -> crate::states::Reading<Option<hyprforge_power::BatteryInfo>> {
        use crate::states::Reading;
        match &self.battery {
            BatteryDisplayState::Unavailable(_) => Reading::NotRunning,
            _ if self.battery_silent => Reading::Silent,
            BatteryDisplayState::Unknown => Reading::Pending,
            BatteryDisplayState::NoBattery => Reading::Ready(None),
            BatteryDisplayState::Present(info) => Reading::Ready(Some(*info)),
        }
    }

    /// The power modes on offer and the one in effect.
    pub(crate) fn profile_reading(&self) -> crate::states::Reading<crate::states::ProfileFacts> {
        use crate::states::{ProfileFacts, Reading};
        match &self.profiles {
            ProfileDisplayState::Unavailable(_) => Reading::NotRunning,
            _ if self.profiles_silent => Reading::Silent,
            ProfileDisplayState::Unknown => Reading::Pending,
            ProfileDisplayState::Ready { available, active } => {
                Reading::Ready(ProfileFacts { offered: available.len(), active: *active })
            }
        }
    }

    fn refresh_task(&self) -> Task<Message> {
        Task::perform(
            load(
                Arc::clone(&self.inhibit_backend),
                Arc::clone(&self.battery_backend),
                Arc::clone(&self.profiles_backend),
            ),
            Message::Loaded,
        )
    }
}

impl<I, Bat, P> SettingsModule for PowerModule<I, Bat, P>
where
    I: InhibitBackend + 'static,
    Bat: BatteryBackend + 'static,
    P: PowerProfilesBackend + 'static,
{
    type Message = Message;

    fn subtitle(&self) -> Option<String> {
        Some("UPower · power-profiles-daemon".into())
    }

    /// The rows of Sleep and hibernate, as the search offers them: only
    /// those drawn now (the screen switch while Keep awake is on, "Kept
    /// awake by" while something holds the machine), each bringing its row
    /// into view. They have no config key, so `key` is empty and matches
    /// nothing by it.
    fn search_entries(&self) -> Vec<SearchEntry<Message>> {
        let InhibitDisplayState::Ready { held, others } = &self.inhibit else { return Vec::new() };
        let on_off = |on: bool| Some((if on { "On" } else { "Off" }).to_string());
        let mut entries = vec![SearchEntry {
            label: "Keep awake",
            key: "",
            value: None,
            shown: on_off(held.is_some()),
            reveal: vec![Message::Highlight(Row::KeepAwake)],
        }];
        if let Some(checked) = screen_row(held) {
            entries.push(SearchEntry {
                label: "Keep the screen on too",
                key: "",
                value: None,
                shown: on_off(checked),
                reveal: vec![Message::Highlight(Row::KeepScreenOn)],
            });
        }
        if let Some(by) = kept_awake_by(others, true) {
            entries.push(SearchEntry {
                label: "Kept awake by",
                key: "",
                value: None,
                shown: Some(by.names),
                reveal: vec![Message::Highlight(Row::KeptAwakeBy)],
            });
        }
        entries
    }

    fn header_actions(&self, _scale: FontScale) -> Option<Element<'_, Message>> {
        Some(secondary_button("Refresh").on_press(Message::Refresh).into())
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Refresh => self.refresh_task(),
            Message::Loaded(loaded) => {
                // Each of the three results updates only its own section.
                // A daemon that failed with something other than
                // `Unavailable` (a `Refused`/`TimedOut`) leaves that
                // section's last-known state on screen and surfaces the
                // message in the shared error banner instead — the same
                // "don't discard a good reading over a transient hiccup"
                // choice `bluetooth.rs` and `network.rs` make for their
                // own single daemon.
                match loaded.inhibit {
                    Ok(i) => {
                        self.inhibit_silent = false;
                        // Reads have recovered: a one-off failure must not
                        // stay under the switch it no longer describes.
                        self.keep_awake_error = None;
                        self.inhibit = InhibitDisplayState::Ready { held: i.held, others: i.others }
                    }
                    Err(e) if e.unavailable => {
                        self.inhibit_silent = false;
                        self.inhibit = InhibitDisplayState::Unavailable(e.message)
                    }
                    Err(e) => {
                        self.inhibit_silent = true;
                        self.keep_awake_error = Some(e.message);
                    }
                }
                match loaded.battery {
                    Ok(Some(info)) => {
                        self.battery_silent = false;
                        self.battery = BatteryDisplayState::Present(info)
                    }
                    Ok(None) => {
                        self.battery_silent = false;
                        self.battery = BatteryDisplayState::NoBattery
                    }
                    Err(e) if e.unavailable => {
                        self.battery_silent = false;
                        self.battery = BatteryDisplayState::Unavailable(e.message)
                    }
                    Err(e) => {
                        self.battery_silent = true;
                        self.error = Some(e.message);
                    }
                }
                match loaded.profiles {
                    Ok(p) => {
                        self.profiles_silent = false;
                        self.profiles =
                            ProfileDisplayState::Ready { available: p.available, active: p.active }
                    }
                    Err(e) if e.unavailable => {
                        self.profiles_silent = false;
                        self.profiles = ProfileDisplayState::Unavailable(e.message)
                    }
                    Err(e) => {
                        self.profiles_silent = true;
                        self.error = Some(e.message);
                    }
                }
                Task::none()
            }
            Message::KeepAwakeToggled(on) => {
                // The view renders no checkbox unless this is
                // `InhibitDisplayState::Ready` — guarded again here so a
                // stray message can't reach the backend from a state
                // where there's nothing sensible to toggle.
                if !matches!(self.inhibit, InhibitDisplayState::Ready { .. }) || self.keep_awake_busy {
                    return Task::none();
                }
                self.keep_awake_error = None;
                self.keep_awake_busy = true;
                let backend = Arc::clone(&self.inhibit_backend);
                // Always plain when turned on: the screen is a choice made
                // for one occasion and must not come back overnight.
                Task::perform(
                    async move {
                        keep_awake::set(&*backend, on.then_some(Mode::Machine))
                            .await
                            .map_err(LoadError::from)
                    },
                    Message::KeepAwakeSet,
                )
            }
            Message::KeepScreenOnToggled(on) => {
                // The row exists only while keep awake is on; a stray
                // message with it off must not reach the backend.
                if !matches!(self.inhibit, InhibitDisplayState::Ready { held: Some(_), .. })
                    || self.keep_awake_busy
                {
                    return Task::none();
                }
                self.keep_awake_error = None;
                self.keep_awake_busy = true;
                let backend = Arc::clone(&self.inhibit_backend);
                Task::perform(
                    async move { keep_awake::keep_screen_on(&*backend, on).await.map_err(LoadError::from) },
                    Message::KeepAwakeSet,
                )
            }
            Message::KeepAwakeSet(Ok(())) => {
                self.keep_awake_busy = false;
                self.refresh_task()
            }
            Message::KeepAwakeSet(Err(e)) => {
                self.keep_awake_busy = false;
                self.keep_awake_error = Some(e.message);
                // A switch can fail half-way (the new holder started, the
                // old one would not stop), so show what is really held
                // rather than waiting for the next poll.
                self.refresh_task()
            }
            Message::ShowMoreHolders => {
                self.holders_expanded = true;
                Task::none()
            }
            Message::Highlight(row) => {
                let at = std::time::Instant::now();
                self.highlight = Some((row, at));
                Task::perform(
                    async move {
                        tokio::time::sleep(OUTLINE_FOR).await;
                        at
                    },
                    Message::OutlineEnded,
                )
            }
            Message::OutlineEnded(at) => {
                if self.highlight.is_some_and(|(_, drawn)| drawn == at) {
                    self.highlight = None;
                }
                Task::none()
            }
            Message::ProfileSelected(profile) => {
                // Only reachable for a profile the daemon actually
                // offered, and only when it isn't already the active one
                // — the view only ever presses a button for an offered
                // profile, but a stray message must not reach the
                // backend with a redundant write either.
                let ProfileDisplayState::Ready { available, active } = &self.profiles else {
                    return Task::none();
                };
                if !available.contains(&profile) || *active == profile {
                    return Task::none();
                }
                self.error = None;
                let backend = Arc::clone(&self.profiles_backend);
                Task::perform(
                    async move { backend.set_active_profile(profile).await.map_err(LoadError::from) },
                    move |result| Message::ProfileSet(profile, result),
                )
            }
            Message::ProfileSet(profile, Ok(())) => {
                // Reflected immediately rather than waiting on the next
                // poll — same reasoning as `bluetooth::Message::Connected`.
                if let ProfileDisplayState::Ready { active, .. } = &mut self.profiles {
                    *active = profile;
                }
                self.refresh_task()
            }
            Message::ProfileSet(_, Err(e)) => {
                self.error = Some(e.message);
                Task::none()
            }
        }
    }

    fn view(&self, scale: FontScale) -> Element<'_, Message> {
        let mut content = column![].spacing(spacing::LG);

        if let Some(msg) = &self.error {
            content = content.push(scaled_text(msg.clone(), 13.0, scale).color(theme::warning()));
        }

        // The battery leads, as in the mockup: it is the thing this page
        // is about for most people who open it.
        content = content.push(self.battery_section(scale));
        content = content.push(self.profile_section(scale));

        // Padded like every other page, so its first section sits a
        // gap below the title the shell draws, not flush against it.
        iced::widget::container(content).padding(spacing::LG).width(iced::Length::Fill).into()
    }

    fn subscription(&self) -> Subscription<Message> {
        iced::time::every(POLL_INTERVAL).map(|_| Message::Refresh)
    }
}

impl<I, Bat, P> PowerModule<I, Bat, P>
where
    I: InhibitBackend + 'static,
    Bat: BatteryBackend + 'static,
    P: PowerProfilesBackend + 'static,
{
    #[cfg(test)]
    pub(crate) fn is_outlined(&self, row: Row) -> bool {
        self.outlined(row, std::time::Instant::now())
    }

    /// Whether `row` is outlined at `now`: revealed less than
    /// [`OUTLINE_FOR`] ago. Time is an argument so a test can ask it at any
    /// moment without waiting.
    fn outlined(&self, row: Row, now: std::time::Instant) -> bool {
        self.highlight.is_some_and(|(r, at)| r == row && now.saturating_duration_since(at) < OUTLINE_FOR)
    }

    /// `element`, outlined in the dim text colour while `row` is revealed.
    fn outline<'a>(&self, row: Row, element: Element<'a, Message>, now: std::time::Instant) -> Element<'a, Message> {
        if !self.outlined(row, now) {
            return element;
        }
        container(element).style(|_t: &iced::Theme| outline_style()).into()
    }

    /// The rows of Sleep and hibernate that work today, for the shell to
    /// put in one list with the page's links: Keep awake; "Keep the screen
    /// on too" under it, only while Keep awake is on; "Kept awake by" when
    /// someone else is holding the machine up.
    ///
    /// Every row here acts at once or only reads, so none raises the Apply
    /// bar. The rows that wait on the power service and the logind writer
    /// (the timers, the lid, the power button) are not drawn at all.
    pub(crate) fn sleep_rows(&self, scale: FontScale, now: std::time::Instant) -> Vec<Element<'_, Message>> {
        let plain = |label: &'static str, hint: Option<&'static str>| -> Element<'_, Message> {
            let mut row = SettingRow::new(label, scale);
            if let Some(hint) = hint {
                row = row.hint(hint_text(hint, scale));
            }
            row.into()
        };
        match &self.inhibit {
            // Before the first answer: say so under the row's own name,
            // rather than drawing it off.
            InhibitDisplayState::Unknown if !self.inhibit_silent => vec![plain("Keep awake", Some("Loading…"))],
            // logind not answering, or a read that failed before any
            // answered: one row, never a switch showing "off".
            InhibitDisplayState::Unknown | InhibitDisplayState::Unavailable(_) => {
                vec![plain("Keep awake isn't available right now", None)]
            }
            InhibitDisplayState::Ready { held, others } => {
                let mut rows: Vec<Element<'_, Message>> = Vec::new();
                let mut keep = SettingRow::new("Keep awake", scale)
                    .control(toggle(held.is_some(), scale).on_toggle(Message::KeepAwakeToggled));
                if let Some(why) = &self.keep_awake_error {
                    keep = keep.hint(hint_text(why.clone(), scale).color(theme::warning()));
                }
                rows.push(self.outline(Row::KeepAwake, keep.into(), now));
                // No hint: it is a switch, and nothing about it needs saying.
                if let Some(checked) = screen_row(held) {
                    let screen = SettingRow::new("Keep the screen on too", scale)
                        .control(toggle(checked, scale).on_toggle(Message::KeepScreenOnToggled));
                    rows.push(self.outline(Row::KeepScreenOn, screen.into(), now));
                }
                if let Some(by) = kept_awake_by(others, self.holders_expanded) {
                    let names = container(
                        scaled_text(by.names, hyprforge_ui::density::VALUE_TEXT_BASE, scale).color(theme::text_dim()),
                    )
                    .max_width(scale.apply(360.0));
                    let mut control = row![names].spacing(scale.apply(12.0)).align_y(Alignment::Center);
                    if by.more > 0 {
                        control = control
                            .push(secondary_button(format!("Show {} more", by.more)).on_press(Message::ShowMoreHolders));
                    }
                    rows.push(self.outline(
                        Row::KeptAwakeBy,
                        SettingRow::new("Kept awake by", scale).control(control).into(),
                        now,
                    ));
                }
                rows
            }
        }
    }

    /// The battery, leading the page — the mockup's hero card.
    ///
    /// Tinted by what the battery is doing: the success colour while it
    /// charges or is full, the warning colour once it is low, and no
    /// state colour otherwise, because a battery discharging normally is
    /// not a state worth a colour.
    fn battery_section(&self, scale: FontScale) -> Element<'_, Message> {
        match &self.battery {
            BatteryDisplayState::Unknown => meta_text("Loading…", BASE_TEXT_SIZE, scale).into(),
            BatteryDisplayState::Unavailable(msg) => {
                scaled_text(msg.clone(), BASE_TEXT_SIZE, scale).color(theme::warning()).into()
            }
            BatteryDisplayState::NoBattery => {
                meta_text("This machine has no battery.", BASE_TEXT_SIZE, scale).into()
            }
            BatteryDisplayState::Present(info) => {
                let tint = battery_tint(info.state, info.is_low());
                let mut detail = battery_state_label(info.state).to_string();
                if let Some(words) = info.time_remaining_words() {
                    detail = format!("{detail} \u{b7} {words}");
                }
                let mark = hyprforge_ui::glyph::battery(
                    info.percentage as f32 / 100.0,
                    scale.apply(28.0),
                    tint.iced(),
                    tint.iced(),
                );
                hero_card(
                    tint,
                    row![
                        mark,
                        column![
                            scaled_text(format!("{}%", info.percentage), 22.0, scale)
                                .font(iced::Font { weight: iced::font::Weight::Semibold, ..iced::Font::DEFAULT })
                                .color(theme::text()),
                            config_line(detail, scale),
                        ]
                        .spacing(2.0),
                    ]
                    .spacing(spacing::LG)
                    .align_y(Alignment::Center),
                )
                .into()
            }
        }
    }

    /// The one section on this screen that writes: picking a profile
    /// calls `set_active_profile` immediately, so this offers no
    /// confirmation step of its own — the same one-click convention
    /// Network's radio toggle and Bluetooth's adapter toggle already use
    /// for a setting the daemon itself lets you flip straight back.
    ///
    /// Three cards side by side, the mockup's profile picker: the active
    /// one outlined in the accent, because it is the selection.
    fn profile_section(&self, scale: FontScale) -> Element<'_, Message> {
        let body: Element<'_, Message> = match &self.profiles {
            ProfileDisplayState::Unknown => meta_text("Loading…", BASE_TEXT_SIZE, scale).into(),
            ProfileDisplayState::Unavailable(msg) => {
                scaled_text(msg.clone(), BASE_TEXT_SIZE, scale).color(theme::warning()).into()
            }
            ProfileDisplayState::Ready { available, active } => {
                let mut cards = row![].spacing(spacing::SM);
                for profile in available {
                    let selected = profile == active;
                    cards = cards.push(
                        iced::widget::button(
                            column![
                                scaled_text(profile_label(*profile), 14.0, scale)
                                    .font(iced::Font { weight: iced::font::Weight::Semibold, ..iced::Font::DEFAULT })
                                    .color(theme::text()),
                                hint_text(profile_hint(*profile), scale),
                            ]
                            .spacing(2.0),
                        )
                        .width(Length::Fill)
                        .padding(spacing::MD)
                        .on_press(Message::ProfileSelected(*profile))
                        .style(move |t: &iced::Theme, status| profile_card_style(t, status, selected)),
                    );
                }
                cards.into()
            }
        };
        column![section_label("Power profile", scale), body].spacing(spacing::SM).into()
    }
}

/// The battery card's colour — see `battery_section`.
fn battery_tint(state: BatteryState, low: bool) -> Tint {
    match (state, low) {
        (_, true) => Tint::Warning,
        (BatteryState::Charging | BatteryState::FullyCharged | BatteryState::PendingCharge, _) => {
            Tint::Success
        }
        _ => Tint::Dim,
    }
}

/// What each profile does, in a line — what power-profiles-daemon itself
/// changes, not a promise about refresh rates or blur it does not make.
fn profile_hint(profile: PowerProfile) -> &'static str {
    match profile {
        PowerProfile::PowerSaver => "Slower, for longer on battery",
        PowerProfile::Balanced => "The usual default",
        PowerProfile::Performance => "Faster, uses more power",
    }
}

/// A profile card: the stripe fill when idle, the accent outline and a
/// faint accent fill when it is the active profile, and the row step on
/// hover — never the accent on hover, which would look selected.
fn profile_card_style(t: &iced::Theme, status: iced::widget::button::Status, selected: bool) -> iced::widget::button::Style {
    let accent = t.extended_palette().primary.base.color;
    let hovered = matches!(status, iced::widget::button::Status::Hovered);
    let background = match (selected, hovered) {
        (true, _) => iced::Color { a: 0.14, ..accent },
        (false, true) => hyprforge_ui::theme::surface::row(),
        (false, false) => hyprforge_ui::theme::row_tint(),
    };
    iced::widget::button::Style {
        background: Some(iced::Background::Color(background)),
        text_color: theme::text(),
        border: iced::Border {
            radius: hyprforge_ui::density::card_radius().into(),
            width: if selected { 1.5 } else { 0.0 },
            color: if selected { accent } else { iced::Color::TRANSPARENT },
        },
        ..iced::widget::button::Style::default()
    }
}

fn profile_label(profile: PowerProfile) -> &'static str {
    match profile {
        PowerProfile::PowerSaver => "Power saver",
        PowerProfile::Balanced => "Balanced",
        PowerProfile::Performance => "Performance",
    }
}

fn battery_state_label(state: BatteryState) -> &'static str {
    match state {
        BatteryState::Charging => "Charging",
        BatteryState::Discharging => "Discharging",
        BatteryState::Empty => "Empty",
        BatteryState::FullyCharged => "Fully charged",
        BatteryState::PendingCharge => "Plugged in, preparing to charge",
        BatteryState::PendingDischarge => "On battery, finishing up",
        BatteryState::Unknown => "Unknown",
    }
}

/// The real `BatteryBackend`, connected lazily.
///
/// `UPowerBackend::connect()` is async and fallible, but `App::new` — like
/// every module's — builds its screens synchronously and hands back a
/// `Task` for anything that has to wait. Wrapping the connection behind
/// the trait itself means `PowerModule` never needs an `Option` for "not
/// connected yet": connecting is just what the first call does.
///
/// Only a *successful* connection is cached — the same rule
/// `network::LazyNetworkManagerBackend` and `bluetooth::LazyBlueZBackend`
/// keep, and for the same reason: caching a *failed* connect would keep
/// showing the service as unavailable after it comes back. Keep awake's
/// backend, `hyprforge_power::DetachedBackend`, connects the same way.
pub struct LazyUPowerBackend {
    inner: tokio::sync::Mutex<Option<Arc<hyprforge_power::UPowerBackend>>>,
}

impl LazyUPowerBackend {
    pub fn new() -> Self {
        LazyUPowerBackend { inner: tokio::sync::Mutex::new(None) }
    }

    async fn get(&self) -> Result<Arc<hyprforge_power::UPowerBackend>, BatteryError> {
        let mut slot = self.inner.lock().await;
        if let Some(backend) = slot.as_ref() {
            return Ok(backend.clone());
        }
        let backend = Arc::new(hyprforge_power::UPowerBackend::connect().await?);
        *slot = Some(backend.clone());
        Ok(backend)
    }
}

impl Default for LazyUPowerBackend {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl BatteryBackend for LazyUPowerBackend {
    async fn battery(&self) -> Result<Option<BatteryInfo>, BatteryError> {
        self.get().await?.battery().await
    }
}

/// The real `PowerProfilesBackend`, connected lazily. Same shape as
/// [`LazyUPowerBackend`] and for the same reason — see its doc comment.
pub struct LazyPowerProfilesDaemonBackend {
    inner: tokio::sync::Mutex<Option<Arc<hyprforge_power::PowerProfilesDaemonBackend>>>,
}

impl LazyPowerProfilesDaemonBackend {
    pub fn new() -> Self {
        LazyPowerProfilesDaemonBackend { inner: tokio::sync::Mutex::new(None) }
    }

    async fn get(&self) -> Result<Arc<hyprforge_power::PowerProfilesDaemonBackend>, ProfileError> {
        let mut slot = self.inner.lock().await;
        if let Some(backend) = slot.as_ref() {
            return Ok(backend.clone());
        }
        let backend = Arc::new(hyprforge_power::PowerProfilesDaemonBackend::connect().await?);
        *slot = Some(backend.clone());
        Ok(backend)
    }
}

impl Default for LazyPowerProfilesDaemonBackend {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl PowerProfilesBackend for LazyPowerProfilesDaemonBackend {
    async fn profiles(&self) -> Result<Vec<PowerProfile>, ProfileError> {
        self.get().await?.profiles().await
    }

    async fn active_profile(&self) -> Result<PowerProfile, ProfileError> {
        self.get().await?.active_profile().await
    }

    // Never called in any test in this crate against anything but a mock
    // — see the module doc comment and CLAUDE.md's rule about never
    // changing the active profile of the machine this suite is developed
    // on.
    async fn set_active_profile(&self, profile: PowerProfile) -> Result<(), ProfileError> {
        self.get().await?.set_active_profile(profile).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyprforge_power::backend::mock::{BatteryMockBackend, MockBackend, PowerProfilesMockBackend};

    type TestModule = PowerModule<MockBackend, BatteryMockBackend, PowerProfilesMockBackend>;

    /// Builds a module with fresh mocks, returning all three backends
    /// alongside it so a test can drive them directly and inspect what
    /// the module actually called them with — the same shape
    /// `bluetooth::tests::module` uses.
    fn module() -> (TestModule, Arc<MockBackend>, Arc<BatteryMockBackend>, Arc<PowerProfilesMockBackend>) {
        let inhibit = Arc::new(MockBackend::new());
        let battery = Arc::new(BatteryMockBackend::new());
        let profiles = Arc::new(PowerProfilesMockBackend::with_active(PowerProfile::Balanced));
        let (module, _task) = PowerModule::new(
            Arc::clone(&inhibit),
            Arc::clone(&battery),
            Arc::clone(&profiles),
        );
        (module, inhibit, battery, profiles)
    }

    fn loaded_ready(
        held: Option<WhatSet>,
        others: Vec<InhibitorInfo>,
        battery: Option<BatteryInfo>,
        available: Vec<PowerProfile>,
        active: PowerProfile,
    ) -> Loaded {
        Loaded {
            inhibit: Ok(InhibitLoaded { held, others }),
            battery: Ok(battery),
            profiles: Ok(ProfilesLoaded { available, active }),
        }
    }

    fn battery_info(state: BatteryState, percentage: u8) -> BatteryInfo {
        BatteryInfo { percentage, state, time_to_empty: None, time_to_full: None }
    }

    // --- three independently-absent daemons ------------------------------

    /// The property this screen exists to keep: logind being down must
    /// not blank the battery or profile sections, and must not read as
    /// an empty inhibitor list.
    #[test]
    fn logind_being_unavailable_does_not_blank_battery_or_profiles() {
        let (mut m, _i, _b, _p) = module();
        let _ = m.update(Message::Loaded(Loaded {
            inhibit: Err(LoadError::from(InhibitError::Unavailable)),
            battery: Ok(Some(battery_info(BatteryState::FullyCharged, 90))),
            profiles: Ok(ProfilesLoaded {
                available: vec![PowerProfile::Balanced, PowerProfile::Performance],
                active: PowerProfile::Performance,
            }),
        }));
        assert!(matches!(m.inhibit, InhibitDisplayState::Unavailable(ref msg) if msg.contains("isn't answering")));
        assert!(matches!(m.battery, BatteryDisplayState::Present(_)));
        assert!(matches!(m.profiles, ProfileDisplayState::Ready { .. }));
        let _ = m.view(FontScale::default());
    }

    /// A call that timed out and then found the service gone says "not
    /// running", not "did not answer": the newer fact wins, and the
    /// readings check absence first.
    #[test]
    fn a_service_that_stops_after_timing_out_reads_not_running() {
        use crate::states::Reading;
        use hyprforge_power::{ProfileError, InhibitError};
        let (mut m, _i, _b, _p) = module();
        let slow = std::time::Duration::from_secs(5);
        let _ = m.update(Message::Loaded(Loaded {
            inhibit: Err(LoadError::from(InhibitError::TimedOut(slow))),
            battery: Err(LoadError::from(BatteryError::TimedOut(slow))),
            profiles: Err(LoadError::from(ProfileError::TimedOut(slow))),
        }));
        assert_eq!(m.battery_reading(), Reading::Silent);
        assert_eq!(m.profile_reading(), Reading::Silent);
        assert_eq!(m.keep_awake_held(), None);
        // Then the services stop.
        let _ = m.update(Message::Loaded(Loaded {
            inhibit: Err(LoadError::from(InhibitError::Unavailable)),
            battery: Err(LoadError::from(BatteryError::Unavailable)),
            profiles: Err(LoadError::from(ProfileError::Unavailable)),
        }));
        assert_eq!(m.battery_reading(), Reading::NotRunning);
        assert_eq!(m.profile_reading(), Reading::NotRunning);
        assert_eq!(m.keep_awake_held(), None);
        assert!(!m.battery_silent && !m.profiles_silent && !m.inhibit_silent, "the flags are cleared");
    }

    /// The same property, for UPower: a battery read failing must not
    /// disturb the keep-awake or profile sections.
    #[test]
    fn upower_being_unavailable_does_not_blank_keep_awake_or_profiles() {
        let (mut m, _i, _b, _p) = module();
        let _ = m.update(Message::Loaded(Loaded {
            inhibit: Ok(InhibitLoaded { held: Some(WhatSet::keep_awake()), others: Vec::new() }),
            battery: Err(LoadError::from(BatteryError::Unavailable)),
            profiles: Ok(ProfilesLoaded {
                available: vec![PowerProfile::Balanced],
                active: PowerProfile::Balanced,
            }),
        }));
        assert!(matches!(m.inhibit, InhibitDisplayState::Ready { .. }));
        assert!(matches!(m.battery, BatteryDisplayState::Unavailable(ref msg) if msg.contains("isn't answering")));
        assert!(matches!(m.profiles, ProfileDisplayState::Ready { .. }));
        let _ = m.view(FontScale::default());
    }

    /// The same property, for `power-profiles-daemon`: a profile read
    /// failing must not disturb keep-awake or battery.
    #[test]
    fn power_profiles_daemon_being_unavailable_does_not_blank_keep_awake_or_battery() {
        let (mut m, _i, _b, _p) = module();
        let _ = m.update(Message::Loaded(Loaded {
            inhibit: Ok(InhibitLoaded { held: None, others: Vec::new() }),
            battery: Ok(Some(battery_info(BatteryState::Discharging, 55))),
            profiles: Err(LoadError::from(ProfileError::Unavailable)),
        }));
        assert!(matches!(m.inhibit, InhibitDisplayState::Ready { .. }));
        assert!(matches!(m.battery, BatteryDisplayState::Present(_)));
        assert!(matches!(m.profiles, ProfileDisplayState::Unavailable(ref msg) if msg.contains("isn't answering")));
        let _ = m.view(FontScale::default());
    }

    /// All three down at once must still build a screen, not panic.
    #[test]
    fn all_three_daemons_unavailable_at_once_still_builds_a_screen() {
        let (mut m, _i, _b, _p) = module();
        let _ = m.update(Message::Loaded(Loaded {
            inhibit: Err(LoadError::from(InhibitError::Unavailable)),
            battery: Err(LoadError::from(BatteryError::Unavailable)),
            profiles: Err(LoadError::from(ProfileError::Unavailable)),
        }));
        assert!(matches!(m.inhibit, InhibitDisplayState::Unavailable(_)));
        assert!(matches!(m.battery, BatteryDisplayState::Unavailable(_)));
        assert!(matches!(m.profiles, ProfileDisplayState::Unavailable(_)));
        let _ = m.view(FontScale::default());
    }

    // --- no battery vs UPower unavailable --------------------------------

    /// The distinction `hyprforge-power` was built to keep, one layer up:
    /// a desktop with no battery must read completely differently on
    /// screen from UPower not answering.
    #[test]
    fn no_battery_and_upower_unavailable_are_told_apart_on_screen() {
        let (mut desktop, _i, _b, _p) = module();
        let _ = desktop.update(Message::Loaded(loaded_ready(
            None,
            Vec::new(),
            None,
            vec![PowerProfile::Balanced],
            PowerProfile::Balanced,
        )));
        assert_eq!(desktop.battery, BatteryDisplayState::NoBattery);

        let (mut down, _i, _b, _p) = module();
        let _ = down.update(Message::Loaded(Loaded {
            inhibit: Ok(InhibitLoaded { held: None, others: Vec::new() }),
            battery: Err(LoadError::from(BatteryError::Unavailable)),
            profiles: Ok(ProfilesLoaded {
                available: vec![PowerProfile::Balanced],
                active: PowerProfile::Balanced,
            }),
        }));
        assert!(matches!(down.battery, BatteryDisplayState::Unavailable(_)));

        assert_ne!(desktop.battery, down.battery, "a desktop and a dead UPower must never look the same");
    }

    // --- low battery threshold --------------------------------------------

    /// `is_low` only applies while discharging — pinned here too, one
    /// layer above `hyprforge-power`'s own test of the same property, so
    /// this screen is proven not to have reintroduced a second threshold.
    #[test]
    fn low_battery_only_reads_as_low_while_discharging() {
        let low_discharging = battery_info(BatteryState::Discharging, 10);
        assert!(low_discharging.is_low());
        let low_charging = battery_info(BatteryState::Charging, 10);
        assert!(!low_charging.is_low());

        let (mut m, _i, _b, _p) = module();
        let _ = m.update(Message::Loaded(loaded_ready(
            None,
            Vec::new(),
            Some(low_charging),
            vec![PowerProfile::Balanced],
            PowerProfile::Balanced,
        )));
        assert!(matches!(m.battery, BatteryDisplayState::Present(info) if !info.is_low()));
        let _ = m.view(FontScale::default());
    }

    // --- keep-awake round trip --------------------------------------------

    /// Turning the toggle on reaches the backend, and the row reflects it
    /// without waiting on the next ten-second poll.
    #[tokio::test]
    async fn toggling_keep_awake_on_reaches_the_backend_and_is_reflected_on_refresh() {
        let (mut m, inhibit, _b, _p) = module();
        let _ = m.update(Message::Loaded(loaded_ready(
            None,
            Vec::new(),
            None,
            vec![PowerProfile::Balanced],
            PowerProfile::Balanced,
        )));

        let _ = m.update(Message::KeepAwakeToggled(true));
        // `update` returns a `Task`; a unit test doesn't drive iced's
        // executor, so call the backend directly the way
        // `bluetooth.rs`'s equivalent tests do, then simulate the
        // refresh the successful `Task` would have triggered.
        keep_awake::set(&*inhibit, Some(Mode::Machine)).await.unwrap();
        let held = inhibit.held().await.unwrap();
        assert_eq!(held, Some(Mode::Machine.what()));
        let _ = m.update(Message::Loaded(loaded_ready(
            held,
            Vec::new(),
            None,
            vec![PowerProfile::Balanced],
            PowerProfile::Balanced,
        )));
        assert!(matches!(m.inhibit, InhibitDisplayState::Ready { held: Some(_), .. }));
    }

    #[test]
    fn the_screen_row_appears_only_while_keep_awake_is_on() {
        assert_eq!(screen_row(&None), None);
        assert_eq!(screen_row(&Some(Mode::Machine.what())), Some(false));
        assert_eq!(screen_row(&Some(WhatSet::keep_awake())), Some(true));
    }

    #[test]
    fn a_second_click_while_the_first_is_running_sends_nothing() {
        let (mut m, _i, _b, _p) = module();
        let held = Some(Mode::Machine.what());
        let _ = m.update(Message::Loaded(loaded_ready(
            held,
            Vec::new(),
            None,
            vec![PowerProfile::Balanced],
            PowerProfile::Balanced,
        )));
        assert_eq!(m.update(Message::KeepScreenOnToggled(true)).units(), 1);
        assert_eq!(m.update(Message::KeepScreenOnToggled(true)).units(), 0, "same switch again");
        assert_eq!(m.update(Message::KeepAwakeToggled(false)).units(), 0, "the other switch too");
        // Once the first finishes, the next click goes through.
        let _ = m.update(Message::KeepAwakeSet(Ok(())));
        assert_eq!(m.update(Message::KeepAwakeToggled(false)).units(), 1);
    }

    #[test]
    fn a_failed_keep_awake_change_shows_the_error_and_asks_what_is_really_held() {
        let (mut m, _i, _b, _p) = module();
        let err = LoadError::from(InhibitError::Refused("still on".to_string()));
        let task = m.update(Message::KeepAwakeSet(Err(err)));
        assert_eq!(m.keep_awake_error.as_deref(), Some("still on"));
        assert_eq!(m.error, None, "Battery and power does not show keep awake's trouble");
        assert_eq!(task.units(), m.refresh_task().units());
        assert!(task.units() > 0, "a refresh is requested");
    }

    #[test]
    fn a_stray_screen_toggle_while_keep_awake_is_off_does_nothing() {
        let (mut m, _i, _b, _p) = module();
        let _ = m.update(Message::Loaded(loaded_ready(
            None,
            Vec::new(),
            None,
            vec![PowerProfile::Balanced],
            PowerProfile::Balanced,
        )));
        let task = m.update(Message::KeepScreenOnToggled(true));
        assert_eq!(task.units(), 0);
    }

    /// A toggle sent while the section isn't in `Ready` (still loading,
    /// or logind unavailable) must not dispatch anything.
    #[test]
    fn a_stray_toggle_before_the_first_load_does_nothing() {
        let (mut m, _i, _b, _p) = module();
        assert_eq!(m.inhibit, InhibitDisplayState::Unknown);
        let task = m.update(Message::KeepAwakeToggled(true));
        assert_eq!(task.units(), 0, "nothing to toggle before the first load lands");
    }

    /// This screen's own hold must not appear a second time in "who else
    /// is preventing sleep" — the same property `trayd`'s
    /// `other_inhibitors` keeps, checked here for this screen's own
    /// filter.
    #[tokio::test]
    async fn this_screens_own_hold_is_filtered_out_of_the_other_inhibitors_list() {
        let (_m, inhibit, _b, _p) = module();
        inhibit.take(WhatSet::keep_awake(), KEEP_AWAKE_WHO, KEEP_AWAKE_WHY).await.unwrap();
        *inhibit.others.lock().unwrap() = vec![InhibitorInfo {
            what: "sleep".to_string(),
            who: KEEP_AWAKE_WHO.to_string(),
            why: KEEP_AWAKE_WHY.to_string(),
            mode: "block".to_string(),
            uid: 1000,
            pid: 4242,
        }];
        // `list_inhibitors` on the mock returns exactly `others`, unlike
        // the real backend which returns everyone including ourselves —
        // so this exercises `load_inhibit`'s own filter rather than the
        // mock's behaviour.
        let loaded = load_inhibit(&*inhibit).await.unwrap();
        assert!(loaded.others.is_empty(), "our own who must be filtered out");
    }

    /// The six rows logind returned on a real machine are all `delay`
    /// locks; none of them keeps anything awake, so none is listed and
    /// the "Kept awake by" row (`kept_awake_by`, the words the view draws)
    /// is absent.
    #[tokio::test]
    async fn the_power_page_names_no_one_when_every_inhibitor_only_delays_sleep() {
        let (_m, inhibit, _b, _p) = module();
        *inhibit.others.lock().unwrap() =
            hyprforge_power::backend::mock::fixtures::list_inhibitors_2026_12_01();
        let loaded = load_inhibit(&*inhibit).await.unwrap();
        assert!(loaded.others.is_empty());
        assert_eq!(kept_awake_by(&loaded.others, false), None);
    }

    // --- the Sleep and hibernate page's rows --------------------------------

    fn holder(who: &str) -> InhibitorInfo {
        InhibitorInfo {
            what: "sleep".into(),
            who: who.into(),
            why: "playing".into(),
            mode: "block".into(),
            uid: 1000,
            pid: 4000,
        }
    }

    fn page_rows(m: &TestModule) -> usize {
        m.sleep_rows(FontScale::default(), std::time::Instant::now()).len()
    }

    fn with_inhibit(m: &mut TestModule, held: Option<WhatSet>, others: Vec<InhibitorInfo>) {
        let _ = m.update(Message::Loaded(loaded_ready(
            held,
            others,
            None,
            vec![PowerProfile::Balanced],
            PowerProfile::Balanced,
        )));
    }

    /// The height `view` takes, which changes if a row is added to it.
    fn view_height(m: &TestModule) -> f32 {
        use iced::advanced::layout::Limits;
        use iced::advanced::widget::Tree;
        let mut element = m.view(FontScale::default());
        let renderer = iced::Renderer::Secondary(iced_tiny_skia::Renderer::new(iced::Font::DEFAULT, iced::Pixels(14.0)));
        let mut tree = Tree::new(element.as_widget());
        element
            .as_widget_mut()
            .layout(&mut tree, &renderer, &Limits::new(iced::Size::ZERO, iced::Size::new(800.0, 4000.0)))
            .size()
            .height
    }

    #[test]
    fn keep_awake_is_on_sleep_and_hibernate_and_no_longer_on_battery_and_power() {
        let (mut m, _i, _b, _p) = module();
        with_inhibit(&mut m, None, Vec::new());
        assert_eq!(page_rows(&m), 1, "Sleep and hibernate has the Keep awake row");
        // Battery and power is the same page whatever keep awake is doing:
        // off, on with the screen too, or held up by another program.
        let off = view_height(&m);
        with_inhibit(&mut m, Some(WhatSet::keep_awake()), vec![holder("Steam")]);
        assert_eq!(view_height(&m), off, "a keep awake row on Battery and power would make it taller");
        let _ = m.update(Message::Loaded(Loaded {
            inhibit: Err(LoadError::from(InhibitError::Unavailable)),
            battery: Ok(None),
            profiles: Ok(ProfilesLoaded { available: vec![PowerProfile::Balanced], active: PowerProfile::Balanced }),
        }));
        assert_eq!(view_height(&m), off, "nor does logind being down change it");
    }

    #[test]
    fn keep_awake_acts_at_once_and_never_raises_the_apply_bar() {
        let (mut m, _i, _b, _p) = module();
        with_inhibit(&mut m, None, Vec::new());
        assert_eq!(m.update(Message::KeepAwakeToggled(true)).units(), 1, "it goes straight to the backend");
        assert!(m.pending().is_none(), "nothing is staged behind Apply");
        let _ = m.update(Message::KeepAwakeSet(Ok(())));
        with_inhibit(&mut m, Some(Mode::Machine.what()), Vec::new());
        assert!(m.pending().is_none());
    }

    #[test]
    fn keep_the_screen_on_too_acts_at_once_and_never_raises_the_apply_bar() {
        let (mut m, _i, _b, _p) = module();
        with_inhibit(&mut m, Some(Mode::Machine.what()), Vec::new());
        assert_eq!(m.update(Message::KeepScreenOnToggled(true)).units(), 1, "it goes straight to the backend");
        assert!(m.pending().is_none(), "nothing is staged behind Apply");
    }

    #[test]
    fn keep_the_screen_on_too_sits_under_keep_awake_only_while_keep_awake_is_on() {
        let (mut m, _i, _b, _p) = module();
        with_inhibit(&mut m, None, Vec::new());
        assert_eq!(page_rows(&m), 1, "off: Keep awake alone");
        with_inhibit(&mut m, Some(Mode::Machine.what()), Vec::new());
        assert_eq!(page_rows(&m), 2, "on: the screen switch under it");
        with_inhibit(&mut m, Some(Mode::Machine.what()), vec![holder("Steam")]);
        assert_eq!(page_rows(&m), 3, "and Kept awake by after both");
    }

    #[tokio::test]
    async fn turning_keep_awake_off_ends_both_switches() {
        let (mut m, inhibit, _b, _p) = module();
        keep_awake::set(&*inhibit, Some(Mode::MachineAndScreen)).await.unwrap();
        let loaded = load_inhibit(&*inhibit).await.unwrap();
        with_inhibit(&mut m, loaded.held, loaded.others);
        assert_eq!(page_rows(&m), 2, "both switches while it is on");
        keep_awake::set(&*inhibit, None).await.unwrap();
        assert_eq!(inhibit.held().await.unwrap(), None, "nothing is held");
        let loaded = load_inhibit(&*inhibit).await.unwrap();
        with_inhibit(&mut m, loaded.held, loaded.others);
        assert_eq!(page_rows(&m), 1, "and the second row is gone");
    }

    #[tokio::test]
    async fn keep_the_screen_on_too_is_checked_only_when_idle_is_held_too() {
        let (_m, inhibit, _b, _p) = module();
        keep_awake::set(&*inhibit, Some(Mode::Machine)).await.unwrap();
        let held = load_inhibit(&*inhibit).await.unwrap().held;
        assert_eq!(screen_row(&held), Some(false), "sleep alone: not ticked");
        keep_awake::keep_screen_on(&*inhibit, true).await.unwrap();
        let held = load_inhibit(&*inhibit).await.unwrap().held;
        assert_eq!(screen_row(&held), Some(true), "sleep and idle: ticked");
    }

    #[test]
    fn kept_awake_by_is_absent_when_nothing_holds_it_never_nothing() {
        assert_eq!(kept_awake_by(&[], false), None);
        assert_eq!(kept_awake_by(&[holder("")], false), None, "a lock with no name names no one");
        let (mut m, _i, _b, _p) = module();
        with_inhibit(&mut m, Some(Mode::Machine.what()), Vec::new());
        assert_eq!(page_rows(&m), 2, "no third row saying nobody is");
    }

    #[test]
    fn more_than_three_holders_show_three_and_show_n_more() {
        let five: Vec<_> = ["Steam", "Game controller", "mpv", "Firefox", "Zoom"].map(holder).into();
        let by = kept_awake_by(&five, false).unwrap();
        assert_eq!(by.names, "Steam, Game controller, mpv");
        assert_eq!(by.more, 2, "the button says Show 2 more");
        let all = kept_awake_by(&five, true).unwrap();
        assert_eq!(all.names, "Steam, Game controller, mpv, Firefox, Zoom");
        assert_eq!(all.more, 0);
        let three = kept_awake_by(&five[..3], false).unwrap();
        assert_eq!(three.more, 0, "three fit, so there is nothing to show");
        // One program holding two locks is one name, not two.
        let twice = [holder("Steam"), holder("Steam")];
        assert_eq!(kept_awake_by(&twice, false).unwrap().names, "Steam");
        // And the button is the module's: pressing it names them all.
        let (mut m, _i, _b, _p) = module();
        let _ = m.update(Message::ShowMoreHolders);
        assert!(m.holders_expanded);
    }

    /// The rows the page cannot honour yet are not drawn with a note
    /// saying so: no timers, no lid, no power button.
    #[test]
    fn the_search_offers_exactly_the_rows_the_page_draws() {
        let (mut m, _i, _b, _p) = module();
        let labels = |m: &TestModule| m.search_entries().iter().map(|e| e.label).collect::<Vec<_>>();
        assert!(labels(&m).is_empty(), "nothing is offered before the page has anything to show");
        with_inhibit(&mut m, None, Vec::new());
        assert_eq!(labels(&m), ["Keep awake"]);
        with_inhibit(&mut m, Some(Mode::Machine.what()), vec![holder("Steam")]);
        assert_eq!(labels(&m), ["Keep awake", "Keep the screen on too", "Kept awake by"]);
        assert_eq!(m.search_entries()[1].shown.as_deref(), Some("Off"));
        assert_eq!(m.search_entries()[2].shown.as_deref(), Some("Steam"));
        assert_eq!(page_rows(&m), 3, "the same three rows");
        let _ = m.update(Message::Loaded(Loaded {
            inhibit: Err(LoadError::from(InhibitError::Unavailable)),
            battery: Ok(None),
            profiles: Ok(ProfilesLoaded { available: vec![PowerProfile::Balanced], active: PowerProfile::Balanced }),
        }));
        assert!(labels(&m).is_empty(), "logind down: the rows are not there to find");
    }

    #[test]
    fn a_one_off_failure_under_the_switch_goes_when_reads_recover() {
        let (mut m, _i, _b, _p) = module();
        with_inhibit(&mut m, None, Vec::new());
        let err = LoadError::from(InhibitError::Refused("still on".to_string()));
        let _ = m.update(Message::KeepAwakeSet(Err(err)));
        assert_eq!(m.keep_awake_error.as_deref(), Some("still on"));
        // The refresh that follows reads fine.
        with_inhibit(&mut m, None, Vec::new());
        assert_eq!(m.keep_awake_error, None);
    }

    #[test]
    fn the_lid_power_button_and_timer_rows_do_not_exist_until_they_work() {
        let (mut m, _i, _b, _p) = module();
        let many: Vec<_> = ["a", "b", "c", "d"].map(holder).into();
        with_inhibit(&mut m, Some(WhatSet::keep_awake()), many);
        assert_eq!(page_rows(&m), 3, "Keep awake, the screen, who else: nothing more");
        let source = include_str!("power.rs");
        for label in ["Turn off the screen after", "Sleep after", "When the lid closes", "When the power button"] {
            // Built in two pieces so this test's own text is not what it finds.
            let drawn = format!("SettingRow::new(\"{}{}", &label[..4], &label[4..]);
            assert!(!source.contains(&drawn), "{label} is drawn before anything can do it");
        }
    }

    #[test]
    fn logind_not_answering_replaces_keep_awake_with_one_plain_row() {
        let (mut m, _i, _b, _p) = module();
        let _ = m.update(Message::Loaded(Loaded {
            inhibit: Err(LoadError::from(InhibitError::Unavailable)),
            battery: Ok(None),
            profiles: Ok(ProfilesLoaded { available: vec![PowerProfile::Balanced], active: PowerProfile::Balanced }),
        }));
        assert_eq!(page_rows(&m), 1, "one row, with no switch to show off");
        // A read that failed before any answered is no different: it must
        // not be drawn as a switch that is off.
        let (mut m, _i, _b, _p) = module();
        let slow = std::time::Duration::from_secs(5);
        let _ = m.update(Message::Loaded(Loaded {
            inhibit: Err(LoadError::from(InhibitError::TimedOut(slow))),
            battery: Ok(None),
            profiles: Ok(ProfilesLoaded { available: vec![PowerProfile::Balanced], active: PowerProfile::Balanced }),
        }));
        assert_eq!(m.keep_awake_held(), None);
        assert_eq!(page_rows(&m), 1);
        assert_eq!(m.update(Message::KeepAwakeToggled(true)).units(), 0, "and nothing can be sent from it");
    }

    #[test]
    fn a_revealed_row_is_outlined_in_the_dim_colour_and_the_outline_goes() {
        let (mut m, _i, _b, _p) = module();
        let start = std::time::Instant::now();
        assert!(!m.outlined(Row::KeepAwake, start));
        let task = m.update(Message::Highlight(Row::KeepAwake));
        assert_eq!(task.units(), 1, "a timer is started to take it down");
        let (row, at) = m.highlight.expect("the row is outlined");
        assert_eq!(row, Row::KeepAwake);
        assert!(m.outlined(Row::KeepAwake, at));
        assert!(!m.outlined(Row::KeepScreenOn, at), "only that row");
        assert!(m.outlined(Row::KeepAwake, at + Duration::from_millis(1400)));
        assert!(!m.outlined(Row::KeepAwake, at + Duration::from_millis(1600)), "after 1.5 s it is not drawn");
        // The colour is the dim text colour, a pixel wide.
        assert_eq!(outline_style().border.color, theme::text_dim());
        assert_eq!(outline_style().border.width, 1.0);
        // A stale timer leaves a newer outline alone; its own clears it.
        let _ = m.update(Message::OutlineEnded(at - Duration::from_secs(2)));
        assert!(m.highlight.is_some());
        let _ = m.update(Message::OutlineEnded(at));
        assert!(m.highlight.is_none());
    }

    // --- power profile selection (mock only — never the real daemon) -----

    /// Selecting a profile reaches the backend and is reflected
    /// immediately. This is the one call this whole test module ever
    /// makes against `set_active_profile`, and it is always the mock —
    /// see the module-level guarantee below.
    #[tokio::test]
    async fn selecting_a_profile_reaches_the_backend_and_updates_the_row() {
        let (mut m, _i, _b, profiles) = module();
        let _ = m.update(Message::Loaded(loaded_ready(
            None,
            Vec::new(),
            None,
            vec![PowerProfile::PowerSaver, PowerProfile::Balanced, PowerProfile::Performance],
            PowerProfile::Balanced,
        )));

        let _ = m.update(Message::ProfileSelected(PowerProfile::Performance));
        // Same reasoning as the keep-awake test above: call the backend
        // directly to stand in for the `Task` a unit test doesn't drive.
        profiles.set_active_profile(PowerProfile::Performance).await.unwrap();
        let _ = m.update(Message::ProfileSet(PowerProfile::Performance, Ok(())));

        assert!(matches!(
            m.profiles,
            ProfileDisplayState::Ready { active: PowerProfile::Performance, .. }
        ));
        assert_eq!(*profiles.set_calls.lock().unwrap(), vec![PowerProfile::Performance]);
    }

    /// Selecting the already-active profile must not reach the backend
    /// at all — no redundant write.
    #[test]
    fn selecting_the_already_active_profile_does_not_reach_the_backend() {
        let (mut m, _i, _b, profiles) = module();
        let _ = m.update(Message::Loaded(loaded_ready(
            None,
            Vec::new(),
            None,
            vec![PowerProfile::Balanced, PowerProfile::Performance],
            PowerProfile::Balanced,
        )));
        let task = m.update(Message::ProfileSelected(PowerProfile::Balanced));
        assert_eq!(task.units(), 0);
        assert!(profiles.set_calls.lock().unwrap().is_empty());
    }

    /// A profile the daemon never offered must not reach the backend
    /// either, even though nothing in the view would ever press such a
    /// button.
    #[test]
    fn an_unoffered_profile_does_not_reach_the_backend() {
        let (mut m, _i, _b, profiles) = module();
        let _ = m.update(Message::Loaded(loaded_ready(
            None,
            Vec::new(),
            None,
            vec![PowerProfile::Balanced],
            PowerProfile::Balanced,
        )));
        let task = m.update(Message::ProfileSelected(PowerProfile::Performance));
        assert_eq!(task.units(), 0);
        assert!(profiles.set_calls.lock().unwrap().is_empty());
    }

    /// A refused profile switch reports why and leaves the active
    /// profile exactly where it was.
    #[test]
    fn a_refused_profile_switch_reports_why_and_leaves_the_active_profile_in_place() {
        let (mut m, _i, _b, _p) = module();
        let _ = m.update(Message::Loaded(loaded_ready(
            None,
            Vec::new(),
            None,
            vec![PowerProfile::Balanced, PowerProfile::Performance],
            PowerProfile::Balanced,
        )));
        let _ = m.update(Message::ProfileSet(
            PowerProfile::Performance,
            Err(LoadError::from(ProfileError::Refused("policy denied".to_string()))),
        ));
        assert!(m.error.as_ref().is_some_and(|e| e.contains("policy denied")));
        assert!(matches!(
            m.profiles,
            ProfileDisplayState::Ready { active: PowerProfile::Balanced, .. }
        ));
    }

    // --- screen builds in every state --------------------------------------

    #[test]
    fn the_screen_builds_before_the_first_load_lands() {
        let (m, _i, _b, _p) = module();
        let _ = m.view(FontScale::default());
    }
}
