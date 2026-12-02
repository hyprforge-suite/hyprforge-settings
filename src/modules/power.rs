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
    BatteryError, BatteryHealth, BatteryInfo, BatteryState, HistoryPoint, InhibitError, InhibitorInfo, PowerProfile,
    ProfileError, ProfileHold, WhatSet,
};
use hyprforge_ui::theme::{self, spacing, FontScale};
use hyprforge_ui::widgets::{
    hint_text, level_chart, scaled_text, secondary_button, section_heading, segmented_choice, setting_list, state_line,
    toggle, LevelPoint, SettingRow, Tint,
};
use iced::widget::{column, container, row};
use iced::{Alignment, Element, Length, Subscription, Task};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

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

/// An application's name as a person would say it, from the id it gave the
/// daemon. `powerprofilesctl launch`, the commonest holder, sends its
/// `argv[0]`, so the id is as often a command or a path as a reverse-DNS id:
///
/// - a path is its last part;
/// - `.desktop`, `.sh` and `.py` are dropped, and no other suffix: what
///   follows a dot is an extension only when it is one of those;
/// - a reverse-DNS id (three or more parts, the first all letters: `com`,
///   `org`, `io`) is its last part, and anything else is kept whole —
///   `python3.12` is not "12";
/// - a few programs are called something other than their id;
/// - a name that is one lower-case word starts with a capital, and one with
///   digits, underscores or capitals of its own is left as written;
/// - nothing letter-like left is "an app".
fn holder_name(application_id: &str) -> String {
    let mut id = application_id.trim();
    if let Some((_, base)) = id.rsplit_once('/') {
        id = base;
    }
    for suffix in [".desktop", ".sh", ".py"] {
        id = id.strip_suffix(suffix).unwrap_or(id);
    }
    let parts: Vec<&str> = id.split('.').collect();
    let reverse_dns = parts.len() >= 3
        && parts.iter().all(|p| !p.is_empty())
        && parts[0].chars().all(char::is_alphabetic);
    let name = if reverse_dns { parts[parts.len() - 1] } else { id.trim_matches('.') }.trim();
    if !name.chars().any(char::is_alphanumeric) {
        return "an app".to_string();
    }
    // Programs whose id is not how anyone says their name.
    const KNOWN: &[(&str, &str)] = &[("gamemoded", "GameMode"), ("kde", "KDE")];
    if let Some((_, product)) = KNOWN.iter().find(|(id, _)| id.eq_ignore_ascii_case(name)) {
        return (*product).to_string();
    }
    if name.chars().all(|c| c.is_alphabetic() && c.is_lowercase()) {
        let mut chars = name.chars();
        let first = chars.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
        return format!("{first}{}", chars.as_str());
    }
    name.to_string()
}

/// "Held at Performance by Steam": who is holding the power mode in force,
/// so a mode that will not change is explained. Only the holds for the mode
/// that is active are said (a hold for another one is not what is in
/// effect); each application once; "Steam and one more", "Steam and 2
/// more". `None` when nothing holds it — and never a guess at who.
fn held_by(holds: &[ProfileHold], active: PowerProfile) -> Option<String> {
    let mut names: Vec<String> = Vec::new();
    for hold in holds.iter().filter(|h| h.profile == active) {
        let name = holder_name(&hold.application_id);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let first = names.first()?;
    let who = match names.len() {
        1 => first.clone(),
        2 => format!("{first} and one more"),
        n => format!("{first} and {} more", n - 1),
    };
    Some(format!("Held at {} by {who}", crate::states::profile_name(active)))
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

/// What the battery says that changes slowly: how worn it is, and its last
/// day. Read together, and not on every poll — a day of history does not
/// change in ten seconds, and each is a call to UPower.
#[derive(Debug, Clone)]
pub struct Extras {
    health: Option<BatteryHealth>,
    history: Vec<HistoryPoint>,
}

async fn load_extras<Bat: BatteryBackend + ?Sized>(battery: &Bat) -> Result<Extras, LoadError> {
    let health = battery.health().await?;
    let history = battery.history(CHART_SPAN, CHART_POINTS).await?;
    Ok(Extras { health, history })
}

/// The chart's whole width, fixed: so a point's place is a fraction of a
/// span that can be neither zero nor not-a-number.
const CHART_SPAN: Duration = Duration::from_secs(24 * 3600);
/// What is asked of UPower: one reading per quarter hour.
const CHART_POINTS: u32 = 96;
/// Less history than this is not a chart, it is a short line.
const CHART_MIN: Duration = Duration::from_secs(2 * 3600);
/// The gap between the labels under the chart.
const CHART_TICK: Duration = Duration::from_secs(4 * 3600);
/// The chart's height at 100%.
const CHART_HEIGHT: f32 = 96.0;
/// How long the last read of health and history is kept before asking
/// again. 5 minutes is a third of one of the chart's points, so nothing
/// drawn is ever visibly older than the picture it makes; asked at the first
/// answer, on Refresh, and whenever a poll finds it older than this — not on
/// each 10 second poll, which would be thirty times the calls for no
/// difference on screen.
const EXTRAS_EVERY: Duration = Duration::from_secs(300);

/// The chart's points from UPower's: a place along the last 24 hours, how
/// full, and whether plugged in (charging, full, or held at a charge limit).
/// A reading with no percent is a gap and is passed on as one — the chart
/// draws nothing across it.
fn level_points(history: &[HistoryPoint], now: SystemTime) -> Vec<LevelPoint> {
    let start = now.checked_sub(CHART_SPAN).unwrap_or(now);
    let points = history
        .iter()
        .filter_map(|p| {
            let along = p.at.duration_since(start).ok()?.as_secs_f32() / CHART_SPAN.as_secs_f32();
            Some(LevelPoint {
                at: along.min(1.0),
                level: p.percent.filter(|v| v.is_finite()).map(|v| (v / 100.0).clamp(0.0, 1.0)),
                lighter: matches!(
                    p.state,
                    BatteryState::Charging | BatteryState::FullyCharged | BatteryState::PendingCharge
                ),
            })
        })
        .collect();
    with_sleep_gaps(points)
}

/// Readings further apart than this are not one line.
const STEP: Duration = Duration::from_secs(CHART_SPAN.as_secs() / CHART_POINTS as u64);
/// How many steps apart two readings may be and still be joined.
///
/// A judgement: no capture of UPower's history spanning a sleep has been
/// seen here, so what it records around one (nothing, or a reading as the
/// machine wakes) is not known. Two and a half steps is more than the jitter
/// of the sampling and far less than a night.
const JOINED_WITHIN_STEPS: f32 = 2.5;

/// Two levels this close are the same level: a rounding, not a change.
const SAME_LEVEL: f32 = 0.01;

/// Whether the battery could have drained or charged between two known
/// readings without either showing it. UPower records on change, so a
/// battery held at 100%, or at a charge limit, on AC for a whole night has
/// no readings for hours and was steady the whole time: both neighbours
/// plugged in, or the same level, and the line is honest. Otherwise (the
/// earlier one was discharging and the level moved, or the states differ and
/// so do the levels) it could have gone anywhere, and the line is not.
fn could_have_changed_unseen(before: &LevelPoint, after: &LevelPoint) -> bool {
    let (Some(a), Some(b)) = (before.level, after.level) else { return false };
    if before.lighter && after.lighter {
        return false;
    }
    (a - b).abs() > SAME_LEVEL
}

/// `points` (in time order) with a gap put between two known readings more
/// than [`JOINED_WITHIN_STEPS`] apart when the battery
/// [could have changed unseen](could_have_changed_unseen) between them, so
/// a machine that was asleep or off on battery is drawn as missing, not as
/// a smooth line from the evening to the morning — and one plugged in and
/// steady is not. A gap UPower already marked is left as it is.
fn with_sleep_gaps(points: Vec<LevelPoint>) -> Vec<LevelPoint> {
    let limit = JOINED_WITHIN_STEPS * STEP.as_secs_f32() / CHART_SPAN.as_secs_f32();
    let mut out: Vec<LevelPoint> = Vec::with_capacity(points.len());
    for point in points {
        if let Some(last) = out.last() {
            if last.level.is_some() && point.level.is_some() && point.at - last.at > limit && could_have_changed_unseen(last, &point) {
                out.push(LevelPoint { at: (last.at + point.at) / 2.0, level: None, lighter: false });
            }
        }
        out.push(point);
    }
    out
}

/// Whether there is enough to draw: at least two readings, two hours apart
/// or more. A gap is not a reading.
fn chart_has_enough(history: &[HistoryPoint]) -> bool {
    let known = history.iter().filter(|p| p.percent.is_some_and(f32::is_finite));
    let first = known.clone().map(|p| p.at).min();
    let last = known.map(|p| p.at).max();
    match (first, last) {
        (Some(first), Some(last)) => last.duration_since(first).is_ok_and(|span| span >= CHART_MIN),
        _ => false,
    }
}

/// How the user's clock writes an hour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clock {
    /// "2 PM".
    Twelve,
    /// "14:00".
    TwentyFour,
}

impl Clock {
    /// From the `strftime` string the suite draws its clock with
    /// (`Theme::clock_format`, what the lock screen shows): twelve-hour when
    /// it asks for the hour on a twelve-hour clock or for AM/PM (`%I`, `%l`,
    /// `%p`, `%P`, and `%r`, which is both), twenty-four otherwise. A string
    /// chrono cannot read as a format falls back to twenty-four too — the
    /// default clock — rather than guessing which was meant.
    fn of(format: &str) -> Clock {
        use chrono::format::{Fixed, Item, Numeric, StrftimeItems};
        let items: Vec<Item<'_>> = StrftimeItems::new(format).collect();
        if items.iter().any(|item| matches!(item, Item::Error)) {
            return Clock::TwentyFour;
        }
        let twelve = items.iter().any(|item| {
            matches!(
                item,
                Item::Numeric(Numeric::Hour12, _) | Item::Fixed(Fixed::UpperAmPm | Fixed::LowerAmPm)
            )
        });
        if twelve { Clock::Twelve } else { Clock::TwentyFour }
    }

    /// The hour at `at` in the machine's timezone, as this clock writes it.
    /// `None` for a moment that is not a single local time (outside what
    /// can be represented): the label is left off, not made up.
    fn label(self, at: SystemTime) -> Option<String> {
        use chrono::{TimeZone, Timelike};
        let secs = match at.duration_since(std::time::UNIX_EPOCH) {
            Ok(after) => i64::try_from(after.as_secs()).ok()?,
            Err(before) => -i64::try_from(before.duration().as_secs()).ok()?,
        };
        let hour = chrono::Local.timestamp_opt(secs, 0).single()?.hour();
        Some(match self {
            Clock::Twelve => format!("{} {}", if hour % 12 == 0 { 12 } else { hour % 12 }, if hour < 12 { "AM" } else { "PM" }),
            Clock::TwentyFour => format!("{hour:02}:00"),
        })
    }
}

/// The labels under the chart: the hour every four hours from where it
/// starts, and "Now" at its right end.
fn chart_ticks(now: SystemTime, clock: Clock) -> Vec<(f32, String)> {
    let start = now.checked_sub(CHART_SPAN).unwrap_or(now);
    let mut ticks = Vec::new();
    let mut at = Duration::ZERO;
    while at < CHART_SPAN {
        if let Some(label) = clock.label(start + at) {
            ticks.push((at.as_secs_f32() / CHART_SPAN.as_secs_f32(), label));
        }
        at += CHART_TICK;
    }
    ticks.push((1.0, "Now".to_string()));
    ticks
}

/// A row of the Sleep and hibernate page that something can bring into
/// view: a search result, in time. The one the page outlines for a moment
/// after it is opened on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Row {
    KeepAwake,
    KeepScreenOn,
    KeptAwakeBy,
    PowerMode,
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
    /// Battery and power is the page on screen (or no longer): health and
    /// history are asked for only while it is, and at once when it opens.
    Viewing(bool),
    /// Health and the last day's history, with the generation they were
    /// asked in: dropped, like a poll's, when a mode change has happened
    /// since.
    ExtrasLoaded(u64, Result<Extras, LoadError>),
    /// Who holds the power mode, read with the profiles on the same poll,
    /// with the generation it was asked in.
    HoldsLoaded(u64, Result<Vec<ProfileHold>, LoadError>),
    /// A poll's answer, with the generation it was asked in. One asked
    /// before the last successful mode change is dropped: it describes the
    /// mode before it.
    Polled(u64, Loaded),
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
    /// The last power mode change was refused. Cleared on the next attempt,
    /// not on every refresh, so it doesn't flash away before it's been
    /// read. The daemon's own words go to the log: the page says one fixed
    /// sentence, and a failed *read* says nothing at all (it is not a
    /// refusal, and its row is simply not drawn).
    mode_refused: bool,
    /// A power mode change is running; a second press is ignored until it
    /// answers, as Keep awake's is.
    mode_busy: bool,
    /// Bumped by every mode change that worked. A poll carries the number
    /// it was asked under, so one asked earlier cannot put the old mode
    /// back for ten seconds (as Displays does for its layout reads).
    generation: u64,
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
    /// What the battery reported about its wear, if it did.
    health: Option<BatteryHealth>,
    /// The last day's charge, as UPower recorded it.
    history: Vec<HistoryPoint>,
    /// The last read of the two above failed: neither is drawn, and what
    /// they said before is not kept.
    extras_silent: bool,
    /// When health and history were last asked for.
    extras_asked: Option<std::time::Instant>,
    /// A failure has been retried once already; the next waits out the
    /// usual five minutes.
    extras_retried: bool,
    /// Applications holding a power mode, as the daemon lists them. Empty
    /// when nothing does, and when the read failed (`holds_silent`): a
    /// failed read says nothing, never what it said before.
    holds: Vec<ProfileHold>,
    holds_silent: bool,
    /// Battery and power is the open page. Nothing else shows a day's
    /// history, and Home's battery phrase does not use it.
    viewing: bool,
    /// How the user's clock writes an hour, from the theme the app started
    /// with.
    clock: Clock,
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
            mode_refused: false,
            mode_busy: false,
            generation: 0,
            keep_awake_error: None,
            holders_expanded: false,
            highlight: None,
            keep_awake_busy: false,
            inhibit_silent: false,
            battery_silent: false,
            profiles_silent: false,
            health: None,
            history: Vec::new(),
            extras_silent: false,
            extras_asked: None,
            extras_retried: false,
            holds: Vec::new(),
            holds_silent: false,
            viewing: false,
            clock: Clock::of(&hyprforge_ui::theme::active().clock_format),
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

    /// Battery and power in one of the states the picture set shows,
    /// invented: set directly, nothing read.
    #[cfg(test)]
    pub(crate) fn render_fixture_battery(&mut self, state: BatteryFixture) {
        let info = |state, percentage, to_empty: Option<u64>, to_full: Option<u64>| {
            BatteryDisplayState::Present(BatteryInfo {
                percentage,
                state,
                time_to_empty: to_empty.map(|m| std::time::Duration::from_secs(m * 60)),
                time_to_full: to_full.map(|m| std::time::Duration::from_secs(m * 60)),
            })
        };
        self.battery = match state {
            BatteryFixture::OnBattery
            | BatteryFixture::ModeHeld
            | BatteryFixture::NoHistoryYet
            | BatteryFixture::NoHealth
            | BatteryFixture::HistoryReadFailed => info(BatteryState::Discharging, 62, Some(180), None),
            BatteryFixture::Charging => info(BatteryState::Charging, 40, None, Some(80)),
            BatteryFixture::HeldAtALimit => info(BatteryState::PendingCharge, 80, None, None),
            BatteryFixture::NoBattery => BatteryDisplayState::NoBattery,
            BatteryFixture::ServiceNotRunning => BatteryDisplayState::Unavailable("not running".into()),
        };
        self.battery_silent = false;
        let day = sample_day(SystemTime::now());
        let health = Some(BatteryHealth { capacity_percent: 86, charge_cycles: Some(207) });
        (self.health, self.history, self.extras_silent) = match state {
            BatteryFixture::NoHistoryYet => (None, Vec::new(), false),
            BatteryFixture::NoHealth => (None, day, false),
            BatteryFixture::HistoryReadFailed => (None, Vec::new(), true),
            BatteryFixture::NoBattery | BatteryFixture::ServiceNotRunning => (None, Vec::new(), false),
            _ => (health, day, false),
        };
        let held = matches!(state, BatteryFixture::ModeHeld);
        self.holds = if held {
            vec![ProfileHold {
                profile: PowerProfile::Performance,
                reason: "Running a game".into(),
                application_id: "com.valvesoftware.Steam".into(),
            }]
        } else {
            Vec::new()
        };
        self.holds_silent = false;
        self.profiles = ProfileDisplayState::Ready {
            available: vec![PowerProfile::PowerSaver, PowerProfile::Balanced, PowerProfile::Performance],
            active: if held { PowerProfile::Performance } else { PowerProfile::Balanced },
        };
        self.profiles_silent = false;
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

    /// Asks for health and history when there is a battery to ask about and
    /// the last answer (or failure) is older than [`EXTRAS_EVERY`]. Also
    /// forgets them when there is no battery, or UPower did not answer for
    /// it: nothing is drawn from a battery that is not there.
    fn maybe_extras(&mut self, now: std::time::Instant) -> Task<Message> {
        if !matches!(self.battery, BatteryDisplayState::Present(_)) || self.battery_silent {
            self.health = None;
            self.history = Vec::new();
            self.extras_silent = false;
            self.extras_asked = None;
            return Task::none();
        }
        if !self.viewing
            || self.extras_asked.is_some_and(|at| now.saturating_duration_since(at) < EXTRAS_EVERY)
        {
            return Task::none();
        }
        self.extras_asked = Some(now);
        let backend = Arc::clone(&self.battery_backend);
        let generation = self.generation;
        Task::perform(async move { load_extras(&*backend).await }, move |result| Message::ExtrasLoaded(generation, result))
    }

    fn refresh_task(&self) -> Task<Message> {
        let generation = self.generation;
        let poll = Task::perform(
            load(
                Arc::clone(&self.inhibit_backend),
                Arc::clone(&self.battery_backend),
                Arc::clone(&self.profiles_backend),
            ),
            move |loaded| Message::Polled(generation, loaded),
        );
        // Who holds the mode is read on the same poll, while Battery and
        // power is the page open — nothing else shows it, and Home's phrase
        // does not use it.
        if self.viewing { Task::batch([poll, self.holds_task()]) } else { poll }
    }

    /// Asks the daemon who holds the power mode, under the current
    /// generation: an answer asked before a mode change is not believed
    /// after it.
    fn holds_task(&self) -> Task<Message> {
        let generation = self.generation;
        let profiles = Arc::clone(&self.profiles_backend);
        Task::perform(
            async move { profiles.holds().await.map_err(LoadError::from) },
            move |result| Message::HoldsLoaded(generation, result),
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

    /// None: the page polls itself, and Ctrl+R still refreshes it. Neither
    /// of the approved pictures has a button there.
    fn header_actions(&self, _scale: FontScale) -> Option<Element<'_, Message>> {
        None
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Refresh => {
                // An explicit refresh asks for everything, health and history
                // included.
                self.extras_asked = None;
                self.refresh_task()
            }
            Message::Polled(generation, loaded) => {
                if generation != self.generation {
                    return Task::none();
                }
                self.update(Message::Loaded(loaded))
            }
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
                        if self.inhibit_silent {
                            tracing::debug!("logind answers again");
                        }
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
                        // Said when it stops answering, not on every poll
                        // that finds it still not answering.
                        if !self.inhibit_silent {
                            tracing::warn!(error = %e.message, "logind did not answer");
                        }
                        self.inhibit_silent = true;
                        self.keep_awake_error = Some(e.message);
                    }
                }
                match loaded.battery {
                    Ok(Some(info)) => {
                        if self.battery_silent {
                            tracing::debug!("UPower answers again");
                        }
                        self.battery_silent = false;
                        self.battery = BatteryDisplayState::Present(info)
                    }
                    Ok(None) => {
                        if self.battery_silent {
                            tracing::debug!("UPower answers again");
                        }
                        self.battery_silent = false;
                        self.battery = BatteryDisplayState::NoBattery
                    }
                    Err(e) if e.unavailable => {
                        self.battery_silent = false;
                        self.battery = BatteryDisplayState::Unavailable(e.message)
                    }
                    Err(e) => {
                        if !self.battery_silent {
                            tracing::warn!(error = %e.message, "UPower did not answer");
                        }
                        self.battery_silent = true;
                    }
                }
                match loaded.profiles {
                    Ok(p) => {
                        if self.profiles_silent {
                            tracing::debug!("power-profiles-daemon answers again");
                        }
                        self.profiles_silent = false;
                        self.profiles =
                            ProfileDisplayState::Ready { available: p.available, active: p.active }
                    }
                    Err(e) if e.unavailable => {
                        if !matches!(self.profiles, ProfileDisplayState::Unavailable(_)) {
                            tracing::debug!(error = %e.message, "power-profiles-daemon is not running");
                        }
                        self.profiles_silent = false;
                        self.profiles = ProfileDisplayState::Unavailable(e.message)
                    }
                    Err(e) => {
                        if !self.profiles_silent {
                            tracing::warn!(error = %e.message, "power-profiles-daemon did not answer");
                        }
                        self.profiles_silent = true;
                    }
                }
                self.maybe_extras(std::time::Instant::now())
            }
            Message::HoldsLoaded(generation, result) => {
                if generation != self.generation {
                    return Task::none();
                }
                match result {
                    Ok(holds) => {
                        self.holds_silent = false;
                        self.holds = holds;
                    }
                    Err(e) => {
                        // An older daemon has no list of holds at all, so
                        // this is not worth a warning every time: said at
                        // the change, at debug.
                        if !self.holds_silent {
                            tracing::debug!(error = %e.message, "couldn't read who holds the power mode");
                        }
                        self.holds_silent = true;
                        self.holds = Vec::new();
                    }
                }
                Task::none()
            }
            Message::Viewing(on) => {
                self.viewing = on;
                if on {
                    // Opened: who holds the mode is asked at once, with the
                    // health and history if they are due.
                    Task::batch([self.holds_task(), self.maybe_extras(std::time::Instant::now())])
                } else {
                    // Away: nothing is kept that would be old on return.
                    self.holds = Vec::new();
                    Task::none()
                }
            }
            Message::ExtrasLoaded(generation, result) => {
                if generation != self.generation {
                    // Asked before a change that has since happened: not
                    // believed, and asked again at the next poll.
                    self.extras_asked = None;
                    return Task::none();
                }
                match result {
                    Ok(extras) => {
                        if self.extras_silent {
                            tracing::debug!("UPower's health and history answer again");
                        }
                        self.extras_silent = false;
                        self.extras_retried = false;
                        self.health = extras.health;
                        self.history = extras.history;
                    }
                    Err(e) => {
                        if !self.extras_silent {
                            tracing::warn!(error = %e.message, "UPower did not answer for health and history");
                        }
                        // Neither is drawn, and neither is kept: a chart
                        // from before the failure is a stale one.
                        self.extras_silent = true;
                        self.health = None;
                        self.history = Vec::new();
                        // One transient failure must not hide the chart for
                        // five minutes: the next poll tries once more, and
                        // only a second failure waits out the cadence.
                        if !self.extras_retried {
                            self.extras_retried = true;
                            self.extras_asked = None;
                        }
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
                // While the read failed nothing is selected, and what was
                // read before is not a reason to refuse a press.
                let already = !self.profiles_silent && *active == profile;
                if !available.contains(&profile) || already || self.mode_busy {
                    return Task::none();
                }
                self.mode_busy = true;
                self.mode_refused = false;
                let backend = Arc::clone(&self.profiles_backend);
                Task::perform(
                    async move { backend.set_active_profile(profile).await.map_err(LoadError::from) },
                    move |result| Message::ProfileSet(profile, result),
                )
            }
            Message::ProfileSet(profile, Ok(())) => {
                // Reflected immediately rather than waiting on the next
                // poll — same reasoning as `bluetooth::Message::Connected`.
                // A poll asked before this is now stale, and is dropped.
                self.mode_busy = false;
                self.generation += 1;
                self.mode_refused = false;
                if let ProfileDisplayState::Ready { active, .. } = &mut self.profiles {
                    *active = profile;
                }
                self.refresh_task()
            }
            // Nothing changed on the daemon's side, and nothing here moved
            // either: the control stays where it was.
            Message::ProfileSet(_, Err(e)) => {
                tracing::warn!(error = %e.message, "the power mode change was refused");
                self.mode_busy = false;
                self.mode_refused = true;
                Task::none()
            }
        }
    }

    fn view(&self, scale: FontScale) -> Element<'_, Message> {
        // Padded like every other old-style body, which the shell takes
        // back with `flush`, so the rows meet the title's edges.
        iced::widget::container(self.battery_page(scale, std::time::Instant::now()))
            .padding(spacing::LG)
            .width(iced::Length::Fill)
            .into()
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

    /// For the shell's tests: whether Battery and power is the page open.
    #[cfg(test)]
    pub(crate) fn is_viewing(&self) -> bool {
        self.viewing
    }

    /// Draws the chart's hours as `format` (a `strftime` clock) says.
    #[cfg(test)]
    pub(crate) fn render_fixture_clock(&mut self, format: &str) {
        self.clock = Clock::of(format);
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

    /// Battery and power: how the battery stands as one line, then Power
    /// mode. Without a battery there is no line; if UPower is not running
    /// there is one row saying so; a read that failed draws nothing for the
    /// battery, never what it said before.
    ///
    /// Power mode acts at once, as it always has: the daemon takes the
    /// change in a call, there is nothing to stage, and a refusal leaves
    /// the choice where it was with a hint.
    ///
    /// Not drawn, because nothing can fill them yet: the 24-hour chart,
    /// "Used the most battery", the low-battery switch, the charge limit,
    /// battery health, game mode.
    pub(crate) fn battery_page(&self, scale: FontScale, now: std::time::Instant) -> Element<'_, Message> {
        let mut page = column![].spacing(spacing::LG).width(Length::Fill);
        let mut rows: Vec<Element<'_, Message>> = Vec::new();
        match self.battery_head() {
            BatteryHead::Nothing => {}
            BatteryHead::NoService => rows.push(SettingRow::new(NO_BATTERY_SERVICE, scale).into()),
            BatteryHead::Line(info) => {
                let tint = battery_tint(info.state, info.is_low());
                let fill = match tint {
                    Tint::Dim => theme::text(),
                    other => other.iced(),
                };
                let mark = hyprforge_ui::glyph::battery(
                    info.percentage as f32 / 100.0,
                    scale.apply(10.0),
                    theme::text(),
                    fill,
                );
                page = page.push(state_line(Some(mark), crate::states::battery_phrase(&info), None, scale));
                // The last day, on the page itself and not in a card (the
                // chart's fill assumes the page behind it). Not drawn at
                // all without two hours of readings, and never from a read
                // that failed.
                if self.chart_is_drawn() {
                    let at = SystemTime::now();
                    page = page.push(
                        column![
                            section_heading("Last 24 hours", scale),
                            // Its ends are the row labels' and the controls',
                            // not the list's own edge, which hangs the
                            // gutter further out (s04).
                            container(level_chart(level_points(&self.history, at), chart_ticks(at, self.clock), CHART_HEIGHT, scale))
                                .padding(iced::Padding {
                                    left: hyprforge_ui::density::row_gutter(scale) + scale.apply(4.0),
                                    right: scale.apply(4.0),
                                    ..iced::Padding::ZERO
                                }),
                        ]
                        .spacing(spacing::SM),
                    );
                }
            }
        }
        if let Some(mode) = self.power_mode_row(scale, now) {
            rows.push(mode);
        }
        // Only when the battery said how worn it is: one that reports
        // nothing has no row, not "100%" and not "0 cycles".
        if let (Some(health), BatteryHead::Line(_)) = (&self.health, self.battery_head()) {
            rows.push(
                SettingRow::new("Battery health", scale)
                    .control(
                        scaled_text(crate::states::health_phrase(health), hyprforge_ui::density::VALUE_TEXT_BASE, scale)
                            .color(theme::text_dim()),
                    )
                    .into(),
            );
        }
        if !rows.is_empty() {
            page = page.push(setting_list(rows));
        }
        page.into()
    }

    /// Whether the last day is drawn: UPower answered for it, and recorded
    /// enough to make a line.
    fn chart_is_drawn(&self) -> bool {
        !self.extras_silent && chart_has_enough(&self.history)
    }

    /// What leads the page, from what UPower last said. A failed read is
    /// `Nothing`, never what it said before; no battery is `Nothing` too,
    /// because a desktop's page is its Power mode alone.
    fn battery_head(&self) -> BatteryHead {
        match (&self.battery, self.battery_silent) {
            (_, true) => BatteryHead::Nothing,
            (BatteryDisplayState::Unavailable(_), _) => BatteryHead::NoService,
            (BatteryDisplayState::Present(info), _) => BatteryHead::Line(*info),
            (BatteryDisplayState::Unknown | BatteryDisplayState::NoBattery, _) => BatteryHead::Nothing,
        }
    }

    /// The power modes the control offers, in the daemon's own order of
    /// least to most power; none when there is not a choice to make.
    fn power_modes(&self) -> Vec<PowerProfile> {
        match &self.profiles {
            ProfileDisplayState::Ready { available, .. } if available.len() >= 2 => {
                let mut modes = available.clone();
                modes.sort();
                modes
            }
            _ => Vec::new(),
        }
    }

    /// The power modes on offer, as one three-way choice. Only the modes the
    /// service has, and not at all when there is one to choose from.
    fn power_mode_row(&self, scale: FontScale, now: std::time::Instant) -> Option<Element<'_, Message>> {
        let row = match (&self.profiles, self.profiles_silent) {
            // Plain words and the plain colour, as the battery row's: a
            // service that is not running is a state, not a fault.
            (ProfileDisplayState::Unavailable(_), _) => SettingRow::new(NO_MODE_SERVICE, scale),
            (ProfileDisplayState::Unknown, _) => return None,
            (ProfileDisplayState::Ready { active, .. }, silent) => {
                let options = self.power_modes();
                if options.is_empty() {
                    return None;
                }
                // A choice whose read failed has no selection: showing the
                // last one would be a value nobody just read.
                let selected = (!silent).then_some(active);
                let mut row = SettingRow::new("Power mode", scale).control(segmented_choice(
                    &options,
                    selected,
                    |p| crate::states::profile_name(*p).to_string(),
                    Message::ProfileSelected,
                    scale,
                ));
                // Under the row, dim: who holds the mode in force, when the
                // read says someone does (never from a read that failed).
                let mut hints = column![].spacing(2.0);
                let said = self.mode_hints();
                if self.mode_refused {
                    hints = hints.push(hint_text(MODE_REFUSED, scale).color(theme::warning()));
                }
                let any_hint = self.mode_refused || said.held.is_some();
                if let Some(held) = said.held {
                    hints = hints.push(hint_text(held, scale));
                }
                if any_hint {
                    row = row.hint(hints);
                }
                row
            }
        };
        Some(self.outline(Row::PowerMode, row.into(), now))
    }

    /// What is said under the Power mode row besides a refusal: who holds
    /// the mode in force. From a read that worked only: while the profile
    /// read failed nothing is in force that anyone read, so nothing is said.
    fn mode_hints(&self) -> ModeHints {
        let held = match (&self.profiles, self.profiles_silent) {
            (ProfileDisplayState::Ready { active, .. }, false) => held_by(&self.holds, *active),
            _ => None,
        };
        ModeHints { held }
    }

    /// Power mode, as the search offers it: while it is drawn, bringing its
    /// row into view.
    pub(crate) fn battery_search_entries(&self) -> Vec<SearchEntry<Message>> {
        let ProfileDisplayState::Ready { active, .. } = &self.profiles else { return Vec::new() };
        if self.power_modes().is_empty() || self.profiles_silent {
            return Vec::new();
        }
        vec![SearchEntry {
            label: "Power mode",
            key: "",
            value: None,
            shown: Some(crate::states::profile_name(*active).to_string()),
            reveal: vec![Message::Highlight(Row::PowerMode)],
        }]
    }
}

/// A day of UPower history for a laptop, invented: a quarter-hour apart,
/// ending at `now`. Down from 52% for six hours; charging for three; held at
/// 80% for five (a charge limit); asleep for an hour and a half (readings
/// missing); then down again to 62%.
#[cfg(test)]
pub(crate) fn sample_day(now: SystemTime) -> Vec<HistoryPoint> {
    let start = now - CHART_SPAN;
    (0..=96u32)
        .map(|i| {
            let hours = i as f32 / 4.0;
            let (percent, state) = match hours {
                h if h < 6.0 => (Some(52.0 - 12.0 * h / 6.0), BatteryState::Discharging),
                h if h < 9.0 => (Some(40.0 + 40.0 * (h - 6.0) / 3.0), BatteryState::Charging),
                h if h < 14.0 => (Some(80.0), BatteryState::PendingCharge),
                h if h < 15.5 => (None, BatteryState::Unknown),
                h => (Some(80.0 - 18.0 * (h - 15.5) / 8.5), BatteryState::Discharging),
            };
            HistoryPoint { at: start + Duration::from_secs(u64::from(i) * 900), percent, state }
        })
        .collect()
}

/// The battery states the offscreen render draws.
#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub(crate) enum BatteryFixture {
    OnBattery,
    Charging,
    HeldAtALimit,
    NoBattery,
    ServiceNotRunning,
    /// On battery, nothing recorded yet, and no health.
    NoHistoryYet,
    /// Performance, held by Steam.
    ModeHeld,
    /// On battery with a day recorded, and no health to report.
    NoHealth,
    /// On battery, and the read of health and history failed.
    HistoryReadFailed,
}

/// The lines under the Power mode row.
#[derive(Debug, PartialEq, Eq)]
struct ModeHints {
    /// "Held at Performance by Steam".
    held: Option<String>,
}

/// What leads Battery and power.
#[derive(Debug, Clone, Copy, PartialEq)]
enum BatteryHead {
    Nothing,
    /// UPower is not running: one row, no button to start it — nothing in
    /// the suite starts a system service from Settings.
    NoService,
    Line(BatteryInfo),
}

const NO_BATTERY_SERVICE: &str = "Battery information isn't available because the power service isn't running";
const NO_MODE_SERVICE: &str = "Power mode isn't available because its service isn't running";
const MODE_REFUSED: &str = "Couldn't change the power mode";

/// The mark's fill: the success colour while it charges or is held full,
/// the warning colour once it is low, and the text colour otherwise — a
/// battery discharging normally is not a state worth a colour.
fn battery_tint(state: BatteryState, low: bool) -> Tint {
    match (state, low) {
        (_, true) => Tint::Warning,
        (BatteryState::Charging | BatteryState::FullyCharged | BatteryState::PendingCharge, _) => {
            Tint::Success
        }
        _ => Tint::Dim,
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
    inner: tokio::sync::Mutex<Option<Arc<dyn BatteryBackend>>>,
}

impl LazyUPowerBackend {
    pub fn new() -> Self {
        LazyUPowerBackend { inner: tokio::sync::Mutex::new(None) }
    }

    /// Already connected to `backend`: for the test that asks what this
    /// forwards, which cannot connect to the real UPower.
    #[cfg(test)]
    fn connected_to(backend: Arc<dyn BatteryBackend>) -> Self {
        LazyUPowerBackend { inner: tokio::sync::Mutex::new(Some(backend)) }
    }

    async fn get(&self) -> Result<Arc<dyn BatteryBackend>, BatteryError> {
        let mut slot = self.inner.lock().await;
        if let Some(backend) = slot.as_ref() {
            return Ok(backend.clone());
        }
        let backend: Arc<dyn BatteryBackend> = Arc::new(hyprforge_power::UPowerBackend::connect().await?);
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

    // Both have default bodies in the trait that answer "not known" and an
    // empty history, so a wrapper that forgets them compiles and tells the
    // page, for a real battery, that it says nothing. Forwarded.
    async fn health(&self) -> Result<Option<BatteryHealth>, BatteryError> {
        self.get().await?.health().await
    }

    async fn history(&self, span: Duration, points: u32) -> Result<Vec<HistoryPoint>, BatteryError> {
        self.get().await?.history(span, points).await
    }
}

/// The real `PowerProfilesBackend`, connected lazily. Same shape as
/// [`LazyUPowerBackend`] and for the same reason — see its doc comment.
pub struct LazyPowerProfilesDaemonBackend {
    inner: tokio::sync::Mutex<Option<Arc<dyn PowerProfilesBackend>>>,
}

impl LazyPowerProfilesDaemonBackend {
    pub fn new() -> Self {
        LazyPowerProfilesDaemonBackend { inner: tokio::sync::Mutex::new(None) }
    }

    /// Already connected to `backend`: for the test that asks what this
    /// forwards.
    #[cfg(test)]
    fn connected_to(backend: Arc<dyn PowerProfilesBackend>) -> Self {
        LazyPowerProfilesDaemonBackend { inner: tokio::sync::Mutex::new(Some(backend)) }
    }

    async fn get(&self) -> Result<Arc<dyn PowerProfilesBackend>, ProfileError> {
        let mut slot = self.inner.lock().await;
        if let Some(backend) = slot.as_ref() {
            return Ok(backend.clone());
        }
        let backend: Arc<dyn PowerProfilesBackend> = Arc::new(hyprforge_power::PowerProfilesDaemonBackend::connect().await?);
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

    // Read-only, and a default in the trait that answers "can't list holds":
    // forwarded, or every machine reads as one that cannot be asked. The
    // writes (`hold_profile`, `release_profile`) are not: Settings holds
    // nothing.
    async fn holds(&self) -> Result<Vec<ProfileHold>, ProfileError> {
        self.get().await?.holds().await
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
        assert!(!m.mode_refused, "Battery and power does not show keep awake's trouble");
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

    /// The lazy wrapper is what the app runs on, and a trait method it does
    /// not forward falls through to the trait's default — "not known",
    /// an empty history — which for a real battery is a silent lie. Every
    /// method of the trait must reach what is behind it.
    #[tokio::test]
    async fn the_lazy_upower_backend_forwards_health_and_history() {
        use hyprforge_power::{BatteryHealth, HistoryPoint};
        let behind = Arc::new(BatteryMockBackend::new());
        *behind.battery.lock().unwrap() = Some(battery_info(BatteryState::Discharging, 62));
        *behind.health.lock().unwrap() = Some(BatteryHealth { capacity_percent: 86, charge_cycles: Some(207) });
        let at = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000);
        *behind.history.lock().unwrap() =
            vec![HistoryPoint { at, percent: Some(62.0), state: BatteryState::Discharging }];
        let lazy = LazyUPowerBackend::connected_to(behind.clone());
        assert_eq!(lazy.battery().await.unwrap().map(|b| b.percentage), Some(62));
        assert_eq!(
            lazy.health().await.unwrap(),
            Some(BatteryHealth { capacity_percent: 86, charge_cycles: Some(207) }),
            "health is what the battery reported, not the trait's 'not known'"
        );
        let history = lazy.history(Duration::from_secs(24 * 3600), 96).await.unwrap();
        assert_eq!(history.len(), 1, "history is what UPower recorded, not the trait's empty one");
        assert_eq!(history[0].percent, Some(62.0));
    }

    /// Like the battery's: the trait's default for `holds` is "this backend
    /// can't list profile holds", so a wrapper that does not forward it makes
    /// every machine look as though the daemon could not be asked.
    #[tokio::test]
    async fn the_lazy_power_profiles_backend_forwards_who_holds_the_mode() {
        let behind = Arc::new(PowerProfilesMockBackend::with_active(PowerProfile::Performance));
        behind.hold_profile(PowerProfile::Performance, "running a game", "com.valvesoftware.Steam").await.unwrap();
        let lazy = LazyPowerProfilesDaemonBackend::connected_to(behind.clone());
        let holds = lazy.holds().await.expect("the daemon was asked, not refused by the wrapper");
        assert_eq!(holds.len(), 1);
        assert_eq!(holds[0].application_id, "com.valvesoftware.Steam");
        assert_eq!(holds[0].profile, PowerProfile::Performance);
    }

    // --- Battery and power ---------------------------------------------------

    fn with_battery(m: &mut TestModule, battery: Result<Option<BatteryInfo>, LoadError>, modes: &[PowerProfile]) {
        let _ = m.update(Message::Loaded(Loaded {
            inhibit: Ok(InhibitLoaded { held: None, others: Vec::new() }),
            battery,
            profiles: Ok(ProfilesLoaded { available: modes.to_vec(), active: PowerProfile::Balanced }),
        }));
    }

    const THREE: [PowerProfile; 3] = [PowerProfile::Performance, PowerProfile::PowerSaver, PowerProfile::Balanced];

    #[test]
    fn power_mode_is_one_three_way_control_offering_only_the_modes_the_service_has() {
        let (mut m, _i, _b, _p) = module();
        with_battery(&mut m, Ok(None), &THREE);
        assert_eq!(
            m.power_modes(),
            [PowerProfile::PowerSaver, PowerProfile::Balanced, PowerProfile::Performance],
            "in order, whatever order the service listed them"
        );
        assert!(m.power_mode_row(FontScale::default(), std::time::Instant::now()).is_some());
        with_battery(&mut m, Ok(None), &[PowerProfile::Balanced, PowerProfile::PowerSaver]);
        assert_eq!(m.power_modes(), [PowerProfile::PowerSaver, PowerProfile::Balanced], "two offered, two shown");
        with_battery(&mut m, Ok(None), &[PowerProfile::Balanced]);
        assert!(m.power_modes().is_empty(), "one mode is not a choice");
        assert!(m.power_mode_row(FontScale::default(), std::time::Instant::now()).is_none());
        // A mode the service never offered cannot be sent either.
        assert_eq!(m.update(Message::ProfileSelected(PowerProfile::Performance)).units(), 0);
    }

    #[test]
    fn choosing_a_power_mode_acts_at_once_and_never_raises_the_apply_bar() {
        let (mut m, _i, _b, _p) = module();
        with_battery(&mut m, Ok(None), &THREE);
        assert_eq!(m.update(Message::ProfileSelected(PowerProfile::Performance)).units(), 1, "straight to the daemon");
        assert!(m.pending().is_none());
    }

    #[test]
    fn a_refused_power_mode_snaps_back_and_says_so_in_the_warning_colour() {
        let (mut m, _i, _b, _p) = module();
        with_battery(&mut m, Ok(None), &THREE);
        let _ = m.update(Message::ProfileSet(
            PowerProfile::Performance,
            Err(LoadError::from(ProfileError::Refused("policy denied".to_string()))),
        ));
        assert!(m.mode_refused);
        assert!(matches!(m.profiles, ProfileDisplayState::Ready { active: PowerProfile::Balanced, .. }), "snapped back");
        assert_eq!(MODE_REFUSED, "Couldn't change the power mode");
        // The next attempt clears it, and so does one that works.
        let _ = m.update(Message::ProfileSelected(PowerProfile::Performance));
        assert!(!m.mode_refused);
        m.mode_refused = true;
        let _ = m.update(Message::ProfileSet(PowerProfile::Performance, Ok(())));
        assert!(!m.mode_refused);
        // And a battery that would not answer is not a refusal.
        let slow = std::time::Duration::from_secs(5);
        let _ = m.update(Message::Loaded(Loaded {
            inhibit: Ok(InhibitLoaded { held: None, others: Vec::new() }),
            battery: Err(LoadError::from(BatteryError::TimedOut(slow))),
            profiles: Ok(ProfilesLoaded { available: THREE.to_vec(), active: PowerProfile::Balanced }),
        }));
        assert!(!m.mode_refused, "no hint about changing a mode for a failed read");
    }

    #[test]
    fn upower_not_running_leaves_one_row_and_no_start_button() {
        let (mut m, _i, _b, _p) = module();
        with_battery(&mut m, Err(LoadError::from(BatteryError::Unavailable)), &THREE);
        assert_eq!(m.battery_head(), BatteryHead::NoService);
        assert_eq!(
            NO_BATTERY_SERVICE,
            "Battery information isn't available because the power service isn't running"
        );
        let source = include_str!("power.rs");
        assert!(!source.contains(concat!("Start the ", "service")), "nothing here starts a system service");
        let _ = m.view(FontScale::default());
    }

    #[test]
    fn a_battery_that_did_not_answer_is_drawn_as_nothing_never_as_what_it_last_said() {
        let (mut m, _i, _b, _p) = module();
        with_battery(&mut m, Ok(Some(battery_info(BatteryState::Discharging, 62))), &THREE);
        assert!(matches!(m.battery_head(), BatteryHead::Line(_)));
        let slow = std::time::Duration::from_secs(5);
        with_battery(&mut m, Err(LoadError::from(BatteryError::TimedOut(slow))), &THREE);
        assert_eq!(m.battery_head(), BatteryHead::Nothing, "the old 62% is not said again");
        // Nor is a power mode: its read failed too, so none is selected.
        let _ = m.update(Message::Loaded(Loaded {
            inhibit: Ok(InhibitLoaded { held: None, others: Vec::new() }),
            battery: Ok(None),
            profiles: Err(LoadError::from(ProfileError::TimedOut(slow))),
        }));
        assert!(m.battery_search_entries().is_empty(), "nothing to find for a mode that was not read");
        assert!(m.power_mode_row(FontScale::default(), std::time::Instant::now()).is_some(), "the choice stays");
        // A desktop has no line at all.
        with_battery(&mut m, Ok(None), &THREE);
        assert_eq!(m.battery_head(), BatteryHead::Nothing);
    }

    #[test]
    fn power_mode_not_running_says_one_plain_phrase_and_nothing_about_a_daemon() {
        let (mut m, _i, _b, _p) = module();
        let _ = m.update(Message::Loaded(Loaded {
            inhibit: Ok(InhibitLoaded { held: None, others: Vec::new() }),
            battery: Ok(None),
            profiles: Err(LoadError::from(ProfileError::Unavailable)),
        }));
        assert!(matches!(m.profiles, ProfileDisplayState::Unavailable(_)));
        assert!(m.power_mode_row(FontScale::default(), std::time::Instant::now()).is_some(), "one row");
        assert_eq!(NO_MODE_SERVICE, "Power mode isn't available because its service isn't running");
        assert!(!NO_MODE_SERVICE.contains("power-profiles-daemon") && !NO_MODE_SERVICE.contains('`'));
        assert!(m.battery_search_entries().is_empty(), "nothing to find in a row with no control");
        // The library's own text, with its command, is not what is drawn.
        let source = include_str!("power.rs");
        assert!(!source.contains(concat!("hint_text(msg", ".clone(), scale).color(theme::warning())")));
    }

    #[test]
    fn a_second_mode_press_while_one_is_running_sends_nothing() {
        let (mut m, _i, _b, _p) = module();
        with_battery(&mut m, Ok(None), &THREE);
        assert_eq!(m.update(Message::ProfileSelected(PowerProfile::Performance)).units(), 1);
        assert_eq!(m.update(Message::ProfileSelected(PowerProfile::PowerSaver)).units(), 0, "still in flight");
        let _ = m.update(Message::ProfileSet(PowerProfile::Performance, Ok(())));
        assert_eq!(m.update(Message::ProfileSelected(PowerProfile::PowerSaver)).units(), 1, "free again");
        // A refusal frees it too.
        let _ = m.update(Message::ProfileSet(
            PowerProfile::PowerSaver,
            Err(LoadError::from(ProfileError::Refused("no".to_string()))),
        ));
        assert_eq!(m.update(Message::ProfileSelected(PowerProfile::Balanced)).units(), 1);
    }

    #[test]
    fn a_poll_asked_before_the_last_mode_change_cannot_put_the_old_mode_back() {
        let (mut m, _i, _b, _p) = module();
        with_battery(&mut m, Ok(None), &THREE);
        let asked = m.generation;
        let _ = m.update(Message::ProfileSelected(PowerProfile::Performance));
        let _ = m.update(Message::ProfileSet(PowerProfile::Performance, Ok(())));
        // The poll that was already running answers late, with Balanced.
        let old = Loaded {
            inhibit: Ok(InhibitLoaded { held: None, others: Vec::new() }),
            battery: Ok(None),
            profiles: Ok(ProfilesLoaded { available: THREE.to_vec(), active: PowerProfile::Balanced }),
        };
        let _ = m.update(Message::Polled(asked, old.clone()));
        assert!(matches!(m.profiles, ProfileDisplayState::Ready { active: PowerProfile::Performance, .. }));
        // One asked after it is believed.
        let _ = m.update(Message::Polled(m.generation, old));
        assert!(matches!(m.profiles, ProfileDisplayState::Ready { active: PowerProfile::Balanced, .. }));
    }

    #[test]
    fn a_press_goes_through_while_the_read_failed_even_on_the_mode_last_read() {
        let (mut m, _i, _b, _p) = module();
        with_battery(&mut m, Ok(None), &THREE);
        let slow = std::time::Duration::from_secs(5);
        let _ = m.update(Message::Loaded(Loaded {
            inhibit: Ok(InhibitLoaded { held: None, others: Vec::new() }),
            battery: Ok(None),
            profiles: Err(LoadError::from(ProfileError::TimedOut(slow))),
        }));
        // Balanced was the last read, and nothing is selected now.
        assert_eq!(m.update(Message::ProfileSelected(PowerProfile::Balanced)).units(), 1);
    }

    /// The row is the battery's to give: drawn when it said how worn it is,
    /// and otherwise there is no row — not "100%", not "0 cycles".
    #[test]
    fn battery_health_is_absent_until_the_battery_reports_its_capacity() {
        let (mut m, _i, _b, _p) = module();
        with_battery(&mut m, Ok(Some(battery_info(BatteryState::Discharging, 62))), &THREE);
        let without = view_height(&m);
        m.health = Some(BatteryHealth { capacity_percent: 86, charge_cycles: Some(207) });
        assert!(view_height(&m) > without, "a row more once the battery reports");
        // A read that failed drops it with the chart: nothing from before.
        let _ = m.update(Message::ExtrasLoaded(
            m.generation,
            Err(LoadError::from(BatteryError::TimedOut(Duration::from_secs(5)))),
        ));
        assert_eq!(m.health, None);
        assert_eq!(view_height(&m), without);
        // And with no battery there is nothing to be worn.
        m.health = Some(BatteryHealth { capacity_percent: 86, charge_cycles: None });
        with_battery(&mut m, Ok(None), &THREE);
        assert_eq!(m.health, None);
        // The words: cycles only when counted, singular at one.
        use crate::states::health_phrase;
        let said = |capacity_percent, charge_cycles| health_phrase(&BatteryHealth { capacity_percent, charge_cycles });
        assert_eq!(said(86, Some(207)), "86% of new, 207 charge cycles");
        assert_eq!(said(100, Some(1)), "100% of new, 1 charge cycle");
        assert_eq!(said(91, None), "91% of new", "an uncounted battery is not 'new'");
        // What has no backend yet is still not drawn.
        let source = include_str!("power.rs");
        for word in ["Used the most battery", "Stop charging at"] {
            let drawn = format!("SettingRow::new(\"{}{}", &word[..4], &word[4..]);
            assert!(!source.contains(&drawn), "{word} is drawn before anything can fill it");
        }
    }

    #[test]
    fn hours_are_written_the_way_the_users_clock_format_writes_them() {
        for (format, clock) in [
            ("%H:%M", Clock::TwentyFour),
            ("%H:%M:%S", Clock::TwentyFour),
            ("", Clock::TwentyFour),
            ("%I:%M %p", Clock::Twelve),
            ("%l:%M", Clock::Twelve),
            ("%p", Clock::Twelve),
            ("%P", Clock::Twelve),
            ("%r", Clock::Twelve),
            ("%a %-I:%M%P", Clock::Twelve),
            // A literal percent sign is not the conversion after it.
            ("%%I %H", Clock::TwentyFour),
            // Not a format chrono can read: the default clock, not a guess.
            ("%Q %I", Clock::TwentyFour),
            ("%", Clock::TwentyFour),
        ] {
            assert_eq!(Clock::of(format), clock, "{format:?}");
        }
        let now = SystemTime::now();
        let twelve: Vec<_> = chart_ticks(now, Clock::Twelve).into_iter().map(|t| t.1).collect();
        let twenty_four: Vec<_> = chart_ticks(now, Clock::TwentyFour).into_iter().map(|t| t.1).collect();
        assert_eq!(twelve.last().map(String::as_str), Some("Now"));
        assert_eq!(twenty_four.last().map(String::as_str), Some("Now"));
        for label in &twelve[..6] {
            let (hour, half) = label.split_once(' ').expect("an hour and AM or PM");
            assert!(matches!(half, "AM" | "PM") && (1..=12).contains(&hour.parse::<u32>().unwrap()), "{label}");
        }
        for label in &twenty_four[..6] {
            let (hour, minutes) = label.split_once(':').expect("an hour and minutes");
            assert!(hour.len() == 2 && hour.parse::<u32>().unwrap() < 24 && minutes == "00", "{label}");
        }
        // Four hours between labels on either clock.
        let hours = |labels: &[String]| labels[..6].iter().map(|l| l.split([' ', ':']).next().unwrap().parse::<u32>().unwrap()).collect::<Vec<_>>();
        let h24 = hours(&twenty_four);
        assert!(h24.windows(2).all(|w| (w[0] + 4) % 24 == w[1]), "{h24:?}");
    }

    #[test]
    fn a_failed_read_of_health_and_history_is_tried_once_more_at_the_next_poll_and_then_waits() {
        let (mut m, _i, _b, _p) = module();
        let _ = m.update(Message::Viewing(true));
        let loaded = || loaded_ready(None, Vec::new(), Some(battery_info(BatteryState::Discharging, 62)), THREE.to_vec(), PowerProfile::Balanced);
        let timed_out = || Err(LoadError::from(BatteryError::TimedOut(Duration::from_secs(5))));
        assert_eq!(m.update(Message::Loaded(loaded())).units(), 1);
        let _ = m.update(Message::ExtrasLoaded(m.generation, timed_out()));
        assert!(m.extras_silent && !m.chart_is_drawn());
        assert_eq!(m.update(Message::Loaded(loaded())).units(), 1, "the next poll tries once more");
        let _ = m.update(Message::ExtrasLoaded(m.generation, timed_out()));
        assert_eq!(m.update(Message::Loaded(loaded())).units(), 0, "a second failure waits out the five minutes");
        assert_eq!(m.maybe_extras(m.extras_asked.unwrap() + Duration::from_secs(301)).units(), 1);
        // A read that works puts the one retry back.
        let _ = m.update(Message::ExtrasLoaded(m.generation, Ok(Extras { health: None, history: sample_day(SystemTime::now()) })));
        assert!(!m.extras_silent && m.chart_is_drawn());
        let _ = m.update(Message::ExtrasLoaded(m.generation, timed_out()));
        assert_eq!(m.update(Message::Loaded(loaded())).units(), 1, "a new failure gets its retry again");
    }

    #[test]
    fn health_and_history_are_asked_only_while_battery_and_power_is_open_and_at_once_when_it_opens() {
        let (mut m, _i, _b, _p) = module();
        let loaded = || loaded_ready(None, Vec::new(), Some(battery_info(BatteryState::Discharging, 62)), THREE.to_vec(), PowerProfile::Balanced);
        // Some other page is open: polls come and go, nothing is asked.
        for _ in 0..3 {
            assert_eq!(m.update(Message::Loaded(loaded())).units(), 0);
        }
        assert_eq!(m.maybe_extras(std::time::Instant::now() + Duration::from_secs(3600)).units(), 0, "not in an hour either");
        // Opening the page asks at once: nothing is held.
        assert_eq!(m.update(Message::Viewing(true)).units(), 2, "health and history, and who holds the mode");
        assert_eq!(m.update(Message::Viewing(true)).units(), 1, "and not health again within five minutes");
        let _ = m.update(Message::Viewing(false));
        assert_eq!(m.update(Message::Loaded(loaded())).units(), 0, "away again: nothing");
        // Back with the answer old: asked at once. Young: not.
        assert_eq!(m.update(Message::Viewing(true)).units(), 1);
        m.extras_asked = std::time::Instant::now().checked_sub(Duration::from_secs(600));
        let _ = m.update(Message::Viewing(false));
        assert_eq!(m.update(Message::Viewing(true)).units(), 2);
        // No battery: opening the page has nothing to ask about.
        let (mut desk, _i, _b, _p) = module();
        let _ = desk.update(Message::Loaded(loaded_ready(None, Vec::new(), None, THREE.to_vec(), PowerProfile::Balanced)));
        assert_eq!(desk.update(Message::Viewing(true)).units(), 1, "only who holds the mode");
    }

    #[test]
    fn a_night_powered_off_is_a_gap_in_the_chart_not_a_line_across_it() {
        let step = 1.0 / 96.0;
        let hours = |h: f32| h * 4.0 * step;
        let reading = |at: f32, level: f32, lighter: bool| LevelPoint { at, level: Some(level), lighter };
        let draining = |n: f32, level: f32| reading(n * step, level, false);
        let none = |n: f32| LevelPoint { at: n * step, level: None, lighter: false };
        let gaps = |points: Vec<LevelPoint>| with_sleep_gaps(points).iter().filter(|p| p.level.is_none()).count();
        // Steady readings on battery, then a jump of 30 steps (seven and a
        // half hours) to a lower level, then steady again.
        let joined = with_sleep_gaps(vec![
            draining(0.0, 0.62),
            draining(1.0, 0.61),
            draining(2.0, 0.60),
            draining(32.0, 0.40),
            draining(33.0, 0.39),
        ]);
        assert_eq!(joined.len(), 6, "one gap put in");
        assert_eq!(joined[3].level, None);
        assert!(joined[2].at < joined[3].at && joined[3].at < joined[4].at, "between the two, in order");
        // Just under 2.5 steps is still one line; a little more is not.
        assert_eq!(gaps(vec![draining(0.0, 0.6), draining(2.4, 0.5)]), 0);
        assert_eq!(gaps(vec![draining(0.0, 0.6), draining(2.6, 0.5)]), 1);
        // A gap UPower marked is left as it is, however long.
        let marked = with_sleep_gaps(vec![draining(0.0, 0.5), none(1.0), none(20.0), draining(21.0, 0.4)]);
        assert_eq!(marked.len(), 4);

        // UPower records on change. Plugged in and steady for a night: no
        // readings for hours, and nothing was hidden by that.
        assert_eq!(gaps(vec![reading(0.0, 1.0, true), reading(hours(8.0), 1.0, true)]), 0, "full on AC for 8 hours");
        assert_eq!(gaps(vec![reading(0.0, 0.8, true), reading(hours(8.0), 0.8, true)]), 0, "held at a charge limit");
        assert_eq!(gaps(vec![reading(0.0, 0.4, true), reading(hours(6.0), 0.8, true)]), 0, "charging the whole time on AC");
        // Where it could have drained or charged unseen, it is a gap.
        assert_eq!(gaps(vec![draining(0.0, 0.60), reading(hours(6.0), 0.40, false)]), 1, "60% then 40% six hours on");
        assert_eq!(gaps(vec![draining(0.0, 0.60), reading(hours(6.0), 0.80, true)]), 1, "discharging, then charging");
        assert_eq!(gaps(vec![reading(0.0, 0.80, true), reading(hours(6.0), 0.40, false)]), 1, "plugged in, then drained");
        // Discharging and the same level (within 1%) hours later: nothing
        // moved, so nothing is missing.
        assert_eq!(gaps(vec![draining(0.0, 0.50), reading(hours(3.0), 0.505, false)]), 0);
        assert_eq!(gaps(vec![draining(0.0, 0.50), reading(hours(3.0), 0.53, false)]), 1, "3% is a change");

        // And the page's own points go through it.
        let now = SystemTime::now();
        let at = |minutes_ago: u64, percent: f32| HistoryPoint {
            at: now - Duration::from_secs(minutes_ago * 60),
            percent: Some(percent),
            state: BatteryState::Discharging,
        };
        let points = level_points(&[at(600, 60.0), at(585, 59.0), at(120, 40.0), at(105, 39.0)], now);
        assert_eq!(points.iter().filter(|p| p.level.is_none()).count(), 1);
    }

    fn hold(profile: PowerProfile, application_id: &str) -> ProfileHold {
        ProfileHold { profile, reason: "running".into(), application_id: application_id.into() }
    }

    #[test]
    fn who_holds_the_mode_is_said_the_way_kept_awake_by_says_its_names() {
        use PowerProfile::{Balanced, Performance, PowerSaver};
        // The id the application gave the daemon, as a name.
        for (id, name) in [
            // What `powerprofilesctl launch` sends is argv[0]: words and
            // paths as often as reverse-DNS ids.
            ("./game.sh", "Game"),
            ("python3.12", "python3.12"),
            ("/usr/bin/steam", "Steam"),
            ("steam_app_1234", "steam_app_1234"),
            ("org.freedesktop.impl.portal.desktop.kde", "KDE"),
            ("gamemoded", "GameMode"),
            ("steam.desktop", "Steam"),
            ("com.valvesoftware.Steam", "Steam"),
            ("", "an app"),
            // And the rest of the rule.
            ("org.gnome.Games.desktop", "Games"),
            ("com.feralinteractive.GameMode", "GameMode"),
            ("gamemoded.desktop", "GameMode"),
            ("MyGame", "MyGame"),
            ("/home/me/bin/run-game.py", "run-game"),
            ("steam", "Steam"),
            ("   ", "an app"),
            (".", "an app"),
            ("/", "an app"),
            ("2048", "2048"),
        ] {
            assert_eq!(holder_name(id), name, "{id:?}");
        }
        assert_eq!(held_by(&[], Performance), None, "nothing holds it: nothing said");
        let steam = hold(Performance, "com.valvesoftware.Steam");
        assert_eq!(held_by(std::slice::from_ref(&steam), Performance).as_deref(), Some("Held at Performance by Steam"));
        let two = [steam.clone(), hold(Performance, "gamemoded")];
        assert_eq!(held_by(&two, Performance).as_deref(), Some("Held at Performance by Steam and one more"));
        let three = [steam.clone(), hold(Performance, "gamemoded"), hold(Performance, "")];
        assert_eq!(held_by(&three, Performance).as_deref(), Some("Held at Performance by Steam and 2 more"));
        // One application with two holds is one holder.
        assert_eq!(
            held_by(&[steam.clone(), hold(Performance, "steam")], Performance).as_deref(),
            Some("Held at Performance by Steam")
        );
        assert_eq!(held_by(&[hold(PowerSaver, "")], PowerSaver).as_deref(), Some("Held at Power saver by an app"));
        // A hold for a mode that is not the one in force is not what is said.
        assert_eq!(held_by(&[steam], Balanced), None);
    }

    #[tokio::test]
    async fn a_mode_held_by_an_app_is_said_under_the_power_mode_row_and_only_from_a_read_that_worked() {
        let (mut m, _i, _b, profiles) = module();
        profiles.hold_profile(PowerProfile::Performance, "running a game", "com.valvesoftware.Steam").await.unwrap();
        *profiles.active.lock().unwrap() = Some(PowerProfile::Performance);
        let _ = m.update(Message::Loaded(Loaded {
            inhibit: Ok(InhibitLoaded { held: None, others: Vec::new() }),
            battery: Ok(None),
            profiles: Ok(ProfilesLoaded { available: THREE.to_vec(), active: PowerProfile::Performance }),
        }));
        let said = |m: &TestModule| m.mode_hints().held;
        assert_eq!(said(&m), None, "nothing read yet: nothing said");
        // What the poll's second read gets from the daemon, handed over as
        // its message.
        let read = profiles.holds().await.map_err(LoadError::from);
        let _ = m.update(Message::HoldsLoaded(m.generation, read));
        assert_eq!(said(&m).as_deref(), Some("Held at Performance by Steam"));
        let _ = m.power_mode_row(FontScale::default(), std::time::Instant::now()).expect("the row, with its hint");
        // Released: nothing held, no hint.
        profiles.release_by_user();
        let read = profiles.holds().await.map_err(LoadError::from);
        let _ = m.update(Message::HoldsLoaded(m.generation, read));
        assert_eq!(said(&m), None);
        // A read that failed says nothing, and does not keep what it said.
        let _ = m.update(Message::HoldsLoaded(m.generation, Ok(vec![hold(PowerProfile::Performance, "steam")])));
        assert!(said(&m).is_some());
        let _ = m.update(Message::HoldsLoaded(
            m.generation,
            Err(LoadError::from(ProfileError::TimedOut(Duration::from_secs(5)))),
        ));
        assert!(m.holds.is_empty() && said(&m).is_none(), "no stale hint");
        // So does a daemon that cannot list holds at all.
        let _ = m.update(Message::HoldsLoaded(
            m.generation,
            Err(LoadError::from(ProfileError::Refused("can't list profile holds".into()))),
        ));
        assert_eq!(said(&m), None);
        // And while the mode itself was not read, a hold is not said either.
        let _ = m.update(Message::HoldsLoaded(m.generation, Ok(vec![hold(PowerProfile::Performance, "steam")])));
        let _ = m.update(Message::Loaded(Loaded {
            inhibit: Ok(InhibitLoaded { held: None, others: Vec::new() }),
            battery: Ok(None),
            profiles: Err(LoadError::from(ProfileError::TimedOut(Duration::from_secs(5)))),
        }));
        assert_eq!(said(&m), None);
    }

    #[test]
    fn who_holds_the_mode_is_read_on_the_poll_under_its_generation() {
        let (mut m, _i, _b, _p) = module();
        with_battery(&mut m, Ok(None), &THREE);
        assert_eq!(m.refresh_task().units(), 1, "Battery and power is not open: only the poll");
        let _ = m.update(Message::Viewing(true));
        assert_eq!(m.refresh_task().units(), 2, "open: the poll and who holds the mode, together");
        let _ = m.update(Message::HoldsLoaded(m.generation, Ok(vec![hold(PowerProfile::Performance, "steam")])));
        let _ = m.update(Message::Viewing(false));
        assert!(m.holds.is_empty(), "nothing kept that would be old on return");
        let _ = m.update(Message::Viewing(true));
        // An answer asked before a mode change is not believed after it.
        let asked = m.generation;
        let _ = m.update(Message::ProfileSelected(PowerProfile::Performance));
        let _ = m.update(Message::ProfileSet(PowerProfile::Performance, Ok(())));
        let _ = m.update(Message::HoldsLoaded(asked, Ok(vec![hold(PowerProfile::Performance, "steam")])));
        assert!(m.holds.is_empty(), "from before the change");
        let _ = m.update(Message::HoldsLoaded(m.generation, Ok(vec![hold(PowerProfile::Performance, "steam")])));
        assert_eq!(m.holds.len(), 1);
        // The Power group's phrase does not know about holds.
        assert!(m.battery_search_entries().iter().all(|e| e.shown.as_deref() != Some("Held at Performance by Steam")));
    }

    #[test]
    fn the_chart_is_absent_with_less_than_two_hours_of_history() {
        let now = SystemTime::now();
        let at = |minutes: u64, percent: Option<f32>| HistoryPoint {
            at: now - Duration::from_secs(minutes * 60),
            percent,
            state: BatteryState::Discharging,
        };
        assert!(!chart_has_enough(&[]), "nothing recorded yet");
        assert!(!chart_has_enough(&[at(0, Some(60.0))]), "one reading");
        assert!(!chart_has_enough(&[at(100, Some(70.0)), at(0, Some(60.0))]), "an hour and 40 minutes");
        assert!(!chart_has_enough(&[at(300, None), at(0, Some(60.0))]), "a gap is not a reading");
        assert!(chart_has_enough(&[at(120, Some(70.0)), at(0, Some(60.0))]), "two hours is enough");
        // The page draws nothing for it, and does not fail.
        let (mut m, _i, _b, _p) = module();
        with_battery(&mut m, Ok(Some(battery_info(BatteryState::Discharging, 62))), &THREE);
        let _ = m.update(Message::ExtrasLoaded(
            m.generation,
            Ok(Extras { health: None, history: vec![at(60, Some(70.0)), at(0, Some(60.0))] }),
        ));
        assert!(!m.chart_is_drawn());
        let _ = m.update(Message::ExtrasLoaded(m.generation, Ok(Extras { health: None, history: sample_day(now) })));
        assert!(m.chart_is_drawn());
        // A failed read is no chart, not the last one.
        let _ = m.update(Message::ExtrasLoaded(m.generation, Err(LoadError::from(BatteryError::Unavailable))));
        assert!(!m.chart_is_drawn());
        assert!(m.history.is_empty());
    }

    #[test]
    fn the_chart_is_built_from_the_sample_history_with_its_gap_kept() {
        let now = SystemTime::now();
        let day = sample_day(now);
        let points = level_points(&day, now);
        assert_eq!(points.len(), day.len(), "every reading is a point");
        assert!(points.iter().all(|p| (0.0..=1.0).contains(&p.at)), "each inside the day");
        assert!(points.windows(2).all(|w| w[0].at < w[1].at), "in time order");
        assert!(points[0].at.abs() < 1e-3 && (points[96].at - 1.0).abs() < 1e-3, "the day fixed at 24 hours");
        // The hour and a half asleep is no reading: a gap, not 0%.
        let gap: Vec<_> = points.iter().filter(|p| p.level.is_none()).collect();
        assert_eq!(gap.len(), 6, "{gap:?}");
        assert!(points.iter().filter_map(|p| p.level).all(|l| l > 0.3), "no cliff to empty");
        // Plugged in — charging, and held at the limit — is the lighter fill.
        let lighter: Vec<_> = points.iter().enumerate().filter(|(_, p)| p.lighter).map(|(i, _)| i).collect();
        assert_eq!(lighter.first(), Some(&24), "from the start of the charge at hour 6");
        assert_eq!(lighter.last(), Some(&55), "to the end of the stretch held at 80%");
        assert!((points[40].level.unwrap() - 0.8).abs() < 1e-3, "held at 80%");
        // Full counts as plugged in; a reading older than the day is dropped.
        let old = HistoryPoint { at: now - Duration::from_secs(25 * 3600), percent: Some(50.0), state: BatteryState::Discharging };
        let full = HistoryPoint { at: now, percent: Some(100.0), state: BatteryState::FullyCharged };
        let two = level_points(&[old, full], now);
        assert_eq!(two.len(), 1);
        assert!(two[0].lighter);
        // The ticks: every four hours from the left, and Now at the right.
        let ticks = chart_ticks(now, Clock::TwentyFour);
        assert_eq!(ticks.last(), Some(&(1.0, "Now".to_string())));
        assert_eq!(ticks.len(), 7, "six hours and Now");
        assert!((ticks[1].0 - 1.0 / 6.0).abs() < 1e-6);
    }

    #[tokio::test]
    async fn health_and_history_are_asked_at_the_first_answer_and_then_only_every_five_minutes() {
        let (mut m, _i, _b, _p) = module();
        let _ = m.update(Message::Viewing(true));
        let loaded = || loaded_ready(None, Vec::new(), Some(battery_info(BatteryState::Discharging, 62)), THREE.to_vec(), PowerProfile::Balanced);
        assert_eq!(m.update(Message::Loaded(loaded())).units(), 1, "the first answer asks");
        for _ in 0..30 {
            assert_eq!(m.update(Message::Loaded(loaded())).units(), 0, "a ten second poll does not");
        }
        let asked = m.extras_asked.unwrap();
        assert_eq!(m.maybe_extras(asked + Duration::from_secs(299)).units(), 0);
        assert_eq!(m.maybe_extras(asked + Duration::from_secs(301)).units(), 1, "stale: asked again");
        let _ = m.update(Message::Refresh);
        assert_eq!(m.update(Message::Loaded(loaded())).units(), 1, "an explicit refresh asks at once");
        // A machine with no battery has nothing to ask about.
        let (mut desk, _i, _b, _p) = module();
        assert_eq!(desk.update(Message::Loaded(loaded_ready(None, Vec::new(), None, THREE.to_vec(), PowerProfile::Balanced))).units(), 0);
        // And the call is the backend's own: what the mock holds comes back.
        let behind = Arc::new(BatteryMockBackend::new());
        *behind.history.lock().unwrap() = sample_day(SystemTime::now());
        let extras = load_extras(&*behind).await.unwrap();
        assert_eq!(extras.history.len(), 97);
        assert_eq!(extras.health, None);
        *behind.unavailable.lock().unwrap() = true;
        assert!(load_extras(&*behind).await.is_err(), "a failure is an error, not an empty day");
    }

    #[test]
    fn an_answer_for_health_and_history_asked_before_a_mode_change_is_dropped_and_asked_again() {
        let (mut m, _i, _b, _p) = module();
        with_battery(&mut m, Ok(Some(battery_info(BatteryState::Discharging, 62))), &THREE);
        let asked = m.generation;
        let _ = m.update(Message::ProfileSelected(PowerProfile::Performance));
        let _ = m.update(Message::ProfileSet(PowerProfile::Performance, Ok(())));
        let _ = m.update(Message::ExtrasLoaded(asked, Ok(Extras { health: None, history: sample_day(SystemTime::now()) })));
        assert!(m.history.is_empty(), "not believed");
        assert_eq!(m.extras_asked, None, "so the next poll asks again");
    }

    #[test]
    fn the_search_offers_power_mode_while_it_is_drawn_and_reveal_outlines_it() {
        let (mut m, _i, _b, _p) = module();
        assert!(m.battery_search_entries().is_empty());
        with_battery(&mut m, Ok(None), &THREE);
        let entries = m.battery_search_entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].label, "Power mode");
        assert_eq!(entries[0].shown.as_deref(), Some("Balanced"));
        for message in entries[0].reveal.clone() {
            let _ = m.update(message);
        }
        assert!(m.is_outlined(Row::PowerMode));
        assert!(!m.is_outlined(Row::KeepAwake));
        with_battery(&mut m, Ok(None), &[PowerProfile::Balanced]);
        assert!(m.battery_search_entries().is_empty(), "no choice, no row to find");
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
        assert!(m.mode_refused, "the page says so");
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
