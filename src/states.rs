//! What each place currently *is*, in a few plain words: the state phrase
//! at the right of a link row on Home and on a group's page.
//!
//! Pure. The shell reads what each module already holds in memory into
//! [`Facts`], and everything here — which rows exist, what each says — is
//! a function of that, so the wording is a table in a test. Nothing in this
//! file asks a service, waits on anything or starts a task: Home does no
//! I/O of its own.
//!
//! Three rules decide the shape:
//!
//! - **Not known yet is nothing, never a guess.** A state not yet read is
//!   `None`, and a row whose very *existence* depends on hardware (Wi-Fi,
//!   Bluetooth, a battery) is not drawn until its service has answered.
//! - **"Could not read" is not "off".** A service that is not running says
//!   so, in words; a settings file that will not parse says so, in the
//!   warning colour; neither is ever drawn as a default value.
//! - **Short.** A phrase, not a sentence, and none for a page with nothing
//!   meaningful to say.

use crate::places::{Page, Sign};
use hyprforge_network::WiredState;
use hyprforge_power::{BatteryInfo, BatteryState, PowerProfile};
use std::time::Duration;

/// Whether a service has answered, and with what.
#[derive(Debug, Clone, PartialEq)]
pub enum Reading<T> {
    /// Nothing has come back yet — or what did was not something to build
    /// a statement on.
    Pending,
    /// The service is not running.
    NotRunning,
    /// The service is there and did not answer this time (it timed out, or
    /// refused): the row stays, and says nothing. What it said before is
    /// not said again — a stale network name is a wrong value — and no
    /// words are made up for "isn't answering".
    Silent,
    Ready(T),
}

impl<T> Reading<T> {
    fn is_pending(&self) -> bool {
        matches!(self, Reading::Pending)
    }
}

/// How a state phrase is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    /// "Couldn't read your settings": the warning colour.
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageState {
    pub text: String,
    pub tone: Tone,
}

impl PageState {
    fn plain(text: impl Into<String>) -> Option<PageState> {
        Some(PageState { text: text.into(), tone: Tone::Plain })
    }
}

/// The words for a settings file that would not parse.
pub const COULDNT_READ: &str = "Couldn't read your settings";

// --- what the modules hold -----------------------------------------------

/// The Wi-Fi adapter, as NetworkManager last described it.
#[derive(Debug, Clone, PartialEq)]
pub struct WifiFacts {
    pub radio_on: bool,
    pub connected_to: Option<String>,
}

/// NetworkManager's answer: a Wi-Fi adapter (or none) and the wired ports.
#[derive(Debug, Clone, PartialEq)]
pub struct NetworkFacts {
    /// `None` when NetworkManager answered that there is no Wi-Fi adapter.
    pub wifi: Option<WifiFacts>,
    pub wired: Vec<WiredState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adapter {
    On,
    Off,
    /// Switching on or off right now: no statement to make.
    Changing,
}

/// BlueZ's answer, when it has an adapter.
#[derive(Debug, Clone, PartialEq)]
pub struct BluetoothFacts {
    pub adapter: Adapter,
    /// The names of connected devices.
    pub connected: Vec<String>,
}

/// One monitor, as the layout editor holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct Monitor {
    pub connector: String,
    pub model: String,
}

/// What the power-profiles service offers.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileFacts {
    pub offered: usize,
    pub active: PowerProfile,
}

/// Everything the phrases are made from, read from memory by the shell.
#[derive(Debug, Clone, PartialEq)]
pub struct Facts {
    /// How many Set up steps are left; `None` until its first check.
    pub steps_left: Option<usize>,
    pub network: Reading<NetworkFacts>,
    /// `Ready(None)`: BlueZ answered, and there is no adapter.
    pub bluetooth: Reading<Option<BluetoothFacts>>,
    pub screens: Reading<Vec<Monitor>>,
    /// `Ready(None)`: UPower answered, and there is no battery.
    pub battery: Reading<Option<BatteryInfo>>,
    pub profiles: Reading<ProfileFacts>,
    /// Whether Keep awake is held; `None` while unknown.
    pub keep_awake: Option<bool>,
    pub color_scheme: Option<String>,
    pub wallpaper: Option<WallpaperKind>,
    pub shortcuts: usize,
    pub default_browser: Option<String>,
    /// The names of the keyboard layouts in use, in order — "English (US)",
    /// not `us`; `None` until they are known, and when they cannot be
    /// said (the XKB data would not read).
    pub keyboard_layouts: Option<Vec<String>>,
    /// Pages whose settings file exists and would not parse.
    pub unreadable: Vec<Page>,
    /// Pages with changes not applied.
    pub waiting: Vec<Page>,
    /// Whether Home may draw: everything that decides which rows exist has
    /// answered, or the bound has passed.
    pub settled: bool,
}

impl Facts {
    /// Nothing known, nothing waiting.
    #[cfg(test)]
    pub fn unknown() -> Facts {
        Facts {
            steps_left: None,
            network: Reading::Pending,
            bluetooth: Reading::Pending,
            screens: Reading::Pending,
            battery: Reading::Pending,
            profiles: Reading::Pending,
            keep_awake: None,
            color_scheme: None,
            wallpaper: None,
            shortcuts: 0,
            default_browser: None,
            keyboard_layouts: None,
            unreadable: Vec::new(),
            waiting: Vec::new(),
            settled: false,
        }
    }

    /// Whether every source that decides which Home rows exist has
    /// answered — the condition for drawing the list at all before the
    /// bound passes, so a row never appears above ones already drawn.
    pub fn answered(&self) -> bool {
        self.steps_left.is_some()
            && !self.network.is_pending()
            && !self.bluetooth.is_pending()
            && !self.battery.is_pending()
            && !self.profiles.is_pending()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallpaperKind {
    /// One picture, on every screen.
    One,
    /// A picture of its own on at least one screen.
    PerScreen,
}

// --- phrases -------------------------------------------------------------

/// The Wi-Fi row's state: the network, or why there is none.
pub fn wifi_phrase(wifi: &WifiFacts) -> String {
    match (wifi.radio_on, &wifi.connected_to) {
        (false, _) => "Off".into(),
        (true, Some(name)) => name.clone(),
        (true, None) => "Not connected".into(),
    }
}

/// A machine with no Wi-Fi adapter: how its cables stand. `None` when
/// there is nothing true to say — no port at all, or one still connecting.
pub fn wired_phrase(ports: &[WiredState]) -> Option<String> {
    if ports.contains(&WiredState::Connected) {
        return Some("Wired, connected".into());
    }
    if ports.contains(&WiredState::Connecting) || ports.is_empty() {
        return None;
    }
    if ports.iter().all(|p| *p == WiredState::CableUnplugged) {
        return Some("Cable unplugged".into());
    }
    Some("Not connected".into())
}

/// "On, Keychron K3 connected" / "On" / "Off".
pub fn bluetooth_phrase(bt: &BluetoothFacts) -> Option<String> {
    match bt.adapter {
        Adapter::Changing => None,
        Adapter::Off => Some("Off".into()),
        Adapter::On => Some(match bt.connected.as_slice() {
            [] => "On".into(),
            [one] => format!("On, {one} connected"),
            many => format!("On, {} devices connected", many.len()),
        }),
    }
}

/// Connector names the kernel gives an internal panel.
fn is_built_in(connector: &str) -> bool {
    let lower = connector.to_ascii_lowercase();
    ["edp", "lvds", "dsi"].iter().any(|p| lower.starts_with(p))
}

/// "Built-in screen" / "2 screens" / the one external's model.
pub fn displays_phrase(screens: &[Monitor]) -> Option<String> {
    match screens {
        [] => None,
        [one] if is_built_in(&one.connector) => Some("Built-in screen".into()),
        [one] if one.model.trim().is_empty() => Some("1 screen".into()),
        [one] => Some(one.model.trim().to_string()),
        many => Some(format!("{} screens", many.len())),
    }
}

/// How worn the battery is, in the words the page uses: "86% of new, 207
/// charge cycles", or the first half when the battery does not count its
/// cycles — never "0 charge cycles", which would say it is brand new.
pub fn health_phrase(health: &hyprforge_power::BatteryHealth) -> String {
    let worn = format!("{}% of new", health.capacity_percent);
    match health.charge_cycles {
        Some(cycles) => format!("{worn}, {}", plural(u64::from(cycles), "charge cycle")),
        None => worn,
    }
}

/// The keyboard row's state: the first layout by its name, with the others
/// counted — "English (US)", "English (US) and German", "English (US) and
/// 2 more". `None` for no layouts: nothing is said rather than a guess.
pub fn keyboard_phrase(layouts: &[String]) -> Option<String> {
    match layouts {
        [] => None,
        [one] => Some(one.clone()),
        [first, second] => Some(format!("{first} and {second}")),
        [first, rest @ ..] => Some(format!("{first} and {} more", rest.len())),
    }
}

pub(crate) fn plural(n: u64, unit: &str) -> String {
    if n == 1 { format!("1 {unit}") } else { format!("{n} {unit}s") }
}

/// A time left, roughly: minutes under an hour, otherwise the nearest
/// hour — "about 3 hours".
fn about(remaining: Duration) -> String {
    let minutes = remaining.as_secs() / 60;
    if minutes < 60 {
        plural(minutes.max(1), "minute")
    } else {
        plural((minutes + 30) / 60, "hour")
    }
}

/// A time until full, as exactly as UPower gives it: "45 minutes",
/// "1 hour 20 minutes".
fn exactly(remaining: Duration) -> String {
    let minutes = remaining.as_secs() / 60;
    match (minutes / 60, minutes % 60) {
        (0, m) => plural(m.max(1), "minute"),
        (h, 0) => plural(h, "hour"),
        (h, m) => format!("{} {}", plural(h, "hour"), plural(m, "minute")),
    }
}

/// The longest battery estimate worth saying.
const MOST_BELIEVABLE_ESTIMATE: Duration = Duration::from_secs(24 * 3600);

/// The battery as one phrase: "62%, about 3 hours left", "Charging, full in
/// 45 minutes", "Plugged in, fully charged", or the percentage alone while
/// UPower is still estimating.
pub fn battery_phrase(battery: &BatteryInfo) -> String {
    let percent = format!("{}%", battery.percentage);
    // An estimate over a day is UPower's first guess after a change of
    // state, not a prediction: not said.
    let estimate = battery.time_remaining().filter(|t| !t.is_zero() && *t <= MOST_BELIEVABLE_ESTIMATE);
    match (battery.state, estimate) {
        (BatteryState::Discharging, Some(t)) => format!("{percent}, about {} left", about(t)),
        (BatteryState::Charging, Some(t)) => format!("Charging, full in {}", exactly(t)),
        (BatteryState::Charging, None) => "Charging".into(),
        (BatteryState::FullyCharged, _) => "Plugged in, fully charged".into(),
        // Held below full (a charge limit): the charge first, as everywhere
        // else, then why it is not going up.
        (BatteryState::PendingCharge, _) => format!("{percent}, plugged in, not charging"),
        _ => percent,
    }
}

pub fn profile_name(profile: PowerProfile) -> &'static str {
    match profile {
        PowerProfile::PowerSaver => "Power saver",
        PowerProfile::Balanced => "Balanced",
        PowerProfile::Performance => "Performance",
    }
}

/// The group page's phrase for Battery and power: the charge and the power
/// mode — "62%, Balanced", "Charging, Balanced", "Balanced".
pub fn battery_and_mode_phrase(battery: Option<&BatteryInfo>, mode: Option<PowerProfile>) -> Option<String> {
    let mode = mode.map(profile_name);
    let charge = battery.map(|b| match b.state {
        BatteryState::Charging => "Charging".to_string(),
        _ => format!("{}%", b.percentage),
    });
    match (charge, mode) {
        (Some(c), Some(m)) => Some(format!("{c}, {m}")),
        (Some(c), None) => Some(c),
        (None, Some(m)) => Some(m.to_string()),
        (None, None) => None,
    }
}

/// "Dark" / "Light", from the desktop's `color-scheme`.
pub fn look_phrase(color_scheme: &str) -> String {
    if color_scheme == "prefer-dark" { "Dark".into() } else { "Light".into() }
}

/// "2 steps left"; nothing when there is nothing left.
pub fn setup_phrase(steps_left: usize) -> Option<String> {
    (steps_left > 0).then(|| format!("{} left", plural(steps_left as u64, "step")))
}

pub fn wallpaper_phrase(kind: WallpaperKind) -> &'static str {
    match kind {
        WallpaperKind::One => "One picture on every screen",
        WallpaperKind::PerScreen => "A picture per screen",
    }
}

// --- the rows --------------------------------------------------------------

/// One row of Home, or of a group's page.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub label: &'static str,
    pub sign: Sign,
    /// The page it opens: the page itself, never its group.
    pub opens: Page,
    pub state: Option<PageState>,
    /// The page has changes not applied: the dot in the gutter.
    pub waiting: bool,
}

fn warning(text: &str) -> Option<PageState> {
    Some(PageState { text: text.into(), tone: Tone::Warning })
}

/// Whether the page's settings file would not parse.
fn unreadable(facts: &Facts, page: Page) -> bool {
    facts.unreadable.contains(&page)
}

/// What a page says about itself, for Home (`home`) or a group's page.
///
/// The two differ only in what is left out of a group's page: the pages
/// whose phrase is not for a glance (the wallpaper kind, the shortcut count,
/// the default browser, the steps left) say nothing on Home. A service that
/// is not running is said in the same words in both ("Network service isn't
/// running").
pub fn page_state(facts: &Facts, page: Page, home: bool) -> Option<PageState> {
    if unreadable(facts, page) {
        return warning(COULDNT_READ);
    }
    // A service that is not running is said the same way wherever it is
    // named: a group's page says what Home's row says.
    let not_running = |words: &str| PageState::plain(words);
    match page {
        Page::Network => match &facts.network {
            Reading::Pending | Reading::Silent => None,
            Reading::NotRunning => not_running("Network service isn't running"),
            Reading::Ready(n) => match &n.wifi {
                Some(wifi) => PageState::plain(wifi_phrase(wifi)),
                None => wired_phrase(&n.wired).and_then(PageState::plain),
            },
        },
        Page::Bluetooth => match &facts.bluetooth {
            Reading::Pending | Reading::Silent | Reading::Ready(None) => None,
            Reading::NotRunning => not_running("Bluetooth isn't running"),
            Reading::Ready(Some(bt)) => bluetooth_phrase(bt).and_then(PageState::plain),
        },
        Page::Displays => match &facts.screens {
            Reading::Pending | Reading::Silent => None,
            Reading::NotRunning => not_running("Display service isn't running"),
            Reading::Ready(screens) => displays_phrase(screens).and_then(PageState::plain),
        },
        Page::BatteryAndPower => match (&facts.battery, &facts.profiles) {
            (Reading::NotRunning, _) => not_running("Power service isn't running"),
            (Reading::Pending | Reading::Silent, _) => None,
            (Reading::Ready(battery), profiles) => {
                let mode = match profiles {
                    Reading::Ready(p) => Some(p.active),
                    _ => None,
                };
                if home {
                    // The row says the battery; a machine without one says
                    // its power mode.
                    match battery {
                        Some(b) => PageState::plain(battery_phrase(b)),
                        None => mode.and_then(|m| PageState::plain(profile_name(m))),
                    }
                } else {
                    battery_and_mode_phrase(battery.as_ref(), mode).and_then(PageState::plain)
                }
            }
        },
        // "Kept awake" while Keep awake is held, and nothing otherwise: what
        // the idle timers will do is not known here, so nothing is said.
        Page::SleepAndHibernate => facts.keep_awake.filter(|held| *held).and_then(|_| PageState::plain("Kept awake")),
        Page::Appearance => facts.color_scheme.as_deref().map(look_phrase).and_then(PageState::plain),
        Page::Wallpaper if !home => facts.wallpaper.map(wallpaper_phrase).and_then(PageState::plain),
        Page::KeyboardShortcuts if !home && facts.shortcuts > 0 => {
            PageState::plain(plural(facts.shortcuts as u64, "shortcut"))
        }
        Page::KeyboardAndMouse if !home => facts.keyboard_layouts.as_deref().and_then(keyboard_phrase).and_then(PageState::plain),
        Page::DefaultApps if !home => facts.default_browser.as_ref().and_then(|b| PageState::plain(format!("{b} for the web"))),
        Page::SetUp if !home => facts.steps_left.and_then(setup_phrase).and_then(PageState::plain),
        _ => None,
    }
}

/// Whether `page`, or a sub-page under it, has changes waiting: a row a
/// person can follow to them. The sub-page itself is reached from the foot
/// of its parent, so the parent's row says so too.
pub fn waiting_under(facts: &Facts, page: Page) -> bool {
    facts.waiting.contains(&page) || page.children().into_iter().any(|child| waiting_under(facts, child))
}

fn row(facts: &Facts, label: &'static str, sign: Sign, opens: Page, home: bool) -> Row {
    Row { label, sign, opens, state: page_state(facts, opens, home), waiting: waiting_under(facts, opens) }
}

/// The rows of Home, in order: Set up first while it has steps left, then
/// the sidebar's own order. Each is drawn only once it leads somewhere and
/// the hardware behind it is known to be there:
///
/// - no Wi-Fi adapter: "Network", with the wired state, in its place;
/// - no Bluetooth adapter: no row;
/// - no battery: "Power mode" instead, and only if the power mode service
///   offers more than one;
/// - Sound and Notifications are not here until those pages are.
///
/// At most ten, and none until the services that decide them have answered
/// (see [`Facts::settled`]), so a row never appears above ones already
/// drawn.
pub fn home_rows(facts: &Facts) -> Vec<Row> {
    use hyprforge_ui::glyph::Mark;
    if !facts.settled {
        return Vec::new();
    }
    let mut rows = Vec::new();
    if facts.steps_left.is_some_and(|n| n > 0) {
        rows.push(Row {
            label: "Finish setting up",
            sign: Page::SetUp.sign(),
            opens: Page::SetUp,
            state: facts.steps_left.and_then(setup_phrase).and_then(PageState::plain),
            waiting: waiting_under(facts, Page::SetUp),
        });
    }
    match &facts.network {
        // Not yet known: the row waits for its answer, which `settled`
        // normally already holds back the list for.
        Reading::Pending => {}
        Reading::Ready(NetworkFacts { wifi: None, .. }) => {
            rows.push(row(facts, "Network", Page::Network.sign(), Page::Network, true));
        }
        Reading::Ready(_) => rows.push(row(facts, "Wi-Fi", Sign::Mark(Mark::Wifi), Page::Network, true)),
        // Not running, or not answering: the row stays and it cannot say
        // Wi-Fi.
        Reading::NotRunning | Reading::Silent => {
            rows.push(row(facts, "Network", Page::Network.sign(), Page::Network, true));
        }
    }
    match &facts.bluetooth {
        Reading::Pending | Reading::Ready(None) => {}
        Reading::NotRunning | Reading::Silent | Reading::Ready(Some(_)) => {
            rows.push(row(facts, "Bluetooth", Page::Bluetooth.sign(), Page::Bluetooth, true));
        }
    }
    rows.push(row(facts, "Displays", Page::Displays.sign(), Page::Displays, true));
    match (&facts.battery, &facts.profiles) {
        (Reading::Ready(Some(_)) | Reading::NotRunning | Reading::Silent, _) => {
            rows.push(row(facts, "Battery and power", Page::BatteryAndPower.sign(), Page::BatteryAndPower, true));
        }
        (Reading::Ready(None), Reading::Ready(p)) if p.offered > 1 => {
            rows.push(row(facts, "Power mode", Page::BatteryAndPower.sign(), Page::BatteryAndPower, true));
        }
        _ => {}
    }
    rows.push(row(facts, "Sleep and hibernate", Page::SleepAndHibernate.sign(), Page::SleepAndHibernate, true));
    rows.push(row(facts, "Wallpaper and look", Page::Wallpaper.sign(), Page::Appearance, true));
    rows
}

/// General's second list, under the first after a gap: the computer
/// itself. Updates first, because they are what someone comes here to act
/// on; About last, where every system keeps it. Always all five — none
/// depends on hardware — but held back with the first list until the
/// services have answered, so neither arrives under the pointer.
pub fn general_system_rows(facts: &Facts) -> Vec<Row> {
    if !facts.settled {
        return Vec::new();
    }
    [Page::SystemUpdates, Page::FirmwareUpdates, Page::Storage, Page::DateAndTime, Page::About]
        .into_iter()
        .map(|page| row(facts, page.title(), page.sign(), page, true))
        .collect()
}

/// A group's page: one row per page the group lists, each with what it
/// says about itself. "Battery and power" is "Power mode" on a machine
/// with no battery.
pub fn group_rows(facts: &Facts, pages: &[Page]) -> Vec<Row> {
    pages
        .iter()
        // A machine BlueZ said has no adapter has no Bluetooth page to offer,
        // as Home already says. Not running, or not answering, keeps its row:
        // those are states, not an absence.
        .filter(|page| !(**page == Page::Bluetooth && matches!(facts.bluetooth, Reading::Ready(None))))
        .map(|page| {
            let label = match page {
                Page::BatteryAndPower if matches!(facts.battery, Reading::Ready(None)) => "Power mode",
                other => other.title(),
            };
            row(facts, label, page.sign(), *page, false)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn battery(percentage: u8, state: BatteryState, to_empty: Option<u64>, to_full: Option<u64>) -> BatteryInfo {
        BatteryInfo {
            percentage,
            state,
            time_to_empty: to_empty.map(|m| Duration::from_secs(m * 60)),
            time_to_full: to_full.map(|m| Duration::from_secs(m * 60)),
        }
    }

    fn screen(connector: &str, model: &str) -> Monitor {
        Monitor { connector: connector.into(), model: model.into() }
    }

    fn text(state: Option<PageState>) -> Option<String> {
        state.map(|s| s.text)
    }

    /// A laptop that has answered everything, for the tests that change one
    /// thing about it.
    fn laptop() -> Facts {
        Facts {
            steps_left: Some(2),
            network: Reading::Ready(NetworkFacts {
                wifi: Some(WifiFacts { radio_on: true, connected_to: Some("Home-5G".into()) }),
                wired: vec![],
            }),
            bluetooth: Reading::Ready(Some(BluetoothFacts {
                adapter: Adapter::On,
                connected: vec!["Keychron K3".into()],
            })),
            screens: Reading::Ready(vec![screen("eDP-1", "Panel")]),
            battery: Reading::Ready(Some(battery(62, BatteryState::Discharging, Some(180), None))),
            profiles: Reading::Ready(ProfileFacts { offered: 3, active: PowerProfile::Balanced }),
            keep_awake: Some(false),
            color_scheme: Some("prefer-dark".into()),
            wallpaper: Some(WallpaperKind::One),
            shortcuts: 48,
            default_browser: Some("Firefox".into()),
            keyboard_layouts: Some(vec!["English (US)".into()]),
            unreadable: vec![],
            waiting: vec![],
            settled: true,
        }
    }

    #[test]
    fn the_battery_phrase_reads_as_designed_in_every_state() {
        let cases = [
            (battery(62, BatteryState::Discharging, Some(180), None), "62%, about 3 hours left"),
            (battery(62, BatteryState::Discharging, Some(170), None), "62%, about 3 hours left"),
            (battery(9, BatteryState::Discharging, Some(45), None), "9%, about 45 minutes left"),
            (battery(9, BatteryState::Discharging, Some(60), None), "9%, about 1 hour left"),
            // Still estimating: UPower reports zero for a few seconds.
            (battery(62, BatteryState::Discharging, Some(0), None), "62%"),
            (battery(62, BatteryState::Discharging, None, None), "62%"),
            (battery(40, BatteryState::Charging, None, Some(45)), "Charging, full in 45 minutes"),
            (battery(40, BatteryState::Charging, None, Some(80)), "Charging, full in 1 hour 20 minutes"),
            (battery(40, BatteryState::Charging, None, Some(1)), "Charging, full in 1 minute"),
            (battery(40, BatteryState::Charging, None, None), "Charging"),
            (battery(100, BatteryState::FullyCharged, None, None), "Plugged in, fully charged"),
            (battery(80, BatteryState::PendingCharge, None, None), "80%, plugged in, not charging"),
            // An estimate over a day is a first guess after unplugging.
            (battery(90, BatteryState::Discharging, Some(25 * 60), None), "90%"),
            (battery(40, BatteryState::Charging, None, Some(30 * 60)), "Charging"),
            (battery(90, BatteryState::Discharging, Some(24 * 60), None), "90%, about 24 hours left"),
            (battery(0, BatteryState::Unknown, None, None), "0%"),
        ];
        for (info, said) in cases {
            assert_eq!(battery_phrase(&info), said, "{info:?}");
        }
    }

    #[test]
    fn the_group_pages_battery_line_names_the_charge_and_the_mode() {
        let b = |state| battery(62, state, None, None);
        let said = |battery: Option<&BatteryInfo>, mode| battery_and_mode_phrase(battery, mode);
        assert_eq!(said(Some(&b(BatteryState::Discharging)), Some(PowerProfile::Balanced)).as_deref(), Some("62%, Balanced"));
        assert_eq!(said(Some(&b(BatteryState::Charging)), Some(PowerProfile::Balanced)).as_deref(), Some("Charging, Balanced"));
        assert_eq!(said(None, Some(PowerProfile::Balanced)).as_deref(), Some("Balanced"));
        // A mode nobody has read is left out, not guessed.
        assert_eq!(said(Some(&b(BatteryState::Discharging)), None).as_deref(), Some("62%"));
        assert_eq!(said(None, None), None);
    }

    #[test]
    fn wifi_says_the_network_or_why_there_is_none() {
        let on = |name: Option<&str>| WifiFacts { radio_on: true, connected_to: name.map(Into::into) };
        assert_eq!(wifi_phrase(&on(Some("Home-5G"))), "Home-5G");
        assert_eq!(wifi_phrase(&on(None)), "Not connected");
        assert_eq!(wifi_phrase(&WifiFacts { radio_on: false, connected_to: None }), "Off");
        // An associated name with the radio off is a stale reading, not a network.
        assert_eq!(wifi_phrase(&WifiFacts { radio_on: false, connected_to: Some("x".into()) }), "Off");
    }

    #[test]
    fn without_a_wifi_device_home_shows_network_with_the_wired_state() {
        use WiredState::*;
        assert_eq!(wired_phrase(&[Connected]).as_deref(), Some("Wired, connected"));
        assert_eq!(wired_phrase(&[CableUnplugged, Connected]).as_deref(), Some("Wired, connected"));
        assert_eq!(wired_phrase(&[CableUnplugged]).as_deref(), Some("Cable unplugged"));
        assert_eq!(wired_phrase(&[Disconnected]).as_deref(), Some("Not connected"));
        assert_eq!(wired_phrase(&[CableUnplugged, Disconnected]).as_deref(), Some("Not connected"));
        // Nothing true to say yet, or at all.
        assert_eq!(wired_phrase(&[Connecting]), None);
        assert_eq!(wired_phrase(&[]), None);

        let mut desktop = laptop();
        desktop.network = Reading::Ready(NetworkFacts { wifi: None, wired: vec![Connected] });
        let rows = home_rows(&desktop);
        let network = rows.iter().find(|r| r.opens == Page::Network).expect("the Network row");
        assert_eq!(network.label, "Network");
        assert_eq!(text(network.state.clone()).as_deref(), Some("Wired, connected"));
        assert!(rows.iter().all(|r| r.label != "Wi-Fi"));
    }

    #[test]
    fn bluetooth_says_on_with_who_is_connected_or_off() {
        let bt = |adapter, connected: &[&str]| BluetoothFacts { adapter, connected: connected.iter().map(|s| s.to_string()).collect() };
        assert_eq!(bluetooth_phrase(&bt(Adapter::On, &["Keychron K3"])).as_deref(), Some("On, Keychron K3 connected"));
        assert_eq!(bluetooth_phrase(&bt(Adapter::On, &[])).as_deref(), Some("On"));
        assert_eq!(bluetooth_phrase(&bt(Adapter::On, &["A", "B"])).as_deref(), Some("On, 2 devices connected"));
        assert_eq!(bluetooth_phrase(&bt(Adapter::Off, &[])).as_deref(), Some("Off"));
        // Switching: not on and not off.
        assert_eq!(bluetooth_phrase(&bt(Adapter::Changing, &[])), None);
    }

    #[test]
    fn the_displays_phrase_calls_one_internal_panel_the_built_in_screen() {
        assert_eq!(displays_phrase(&[screen("eDP-1", "X")]).as_deref(), Some("Built-in screen"));
        assert_eq!(displays_phrase(&[screen("LVDS-1", "X")]).as_deref(), Some("Built-in screen"));
        assert_eq!(displays_phrase(&[screen("DP-3", "Dell U2723QE")]).as_deref(), Some("Dell U2723QE"));
        assert_eq!(displays_phrase(&[screen("eDP-1", "X"), screen("DP-3", "Y")]).as_deref(), Some("2 screens"));
        assert_eq!(displays_phrase(&[screen("DP-3", " ")]).as_deref(), Some("1 screen"));
        assert_eq!(displays_phrase(&[]), None);
    }

    #[test]
    fn the_look_and_setup_phrases() {
        assert_eq!(look_phrase("prefer-dark"), "Dark");
        assert_eq!(look_phrase("prefer-light"), "Light");
        assert_eq!(look_phrase("default"), "Light");
        assert_eq!(setup_phrase(2).as_deref(), Some("2 steps left"));
        assert_eq!(setup_phrase(1).as_deref(), Some("1 step left"));
        assert_eq!(setup_phrase(0), None);
    }

    #[test]
    fn home_draws_nothing_until_the_services_that_decide_its_rows_have_answered() {
        // Nothing has come back: no list, so nothing can appear above what
        // is already drawn.
        assert!(home_rows(&Facts::unknown()).is_empty());
        let mut waiting = laptop();
        waiting.settled = false;
        assert!(home_rows(&waiting).is_empty());
        assert!(!Facts::unknown().answered());
        assert!(laptop().answered());
        // One service still silent keeps the list back.
        let mut partly = laptop();
        partly.bluetooth = Reading::Pending;
        assert!(!partly.answered());
    }

    /// After the bound, with nothing answered: only the rows that always
    /// exist, with empty values and no error text.
    #[test]
    fn past_the_bound_with_nothing_answered_home_has_only_the_rows_that_always_exist() {
        let mut facts = Facts::unknown();
        facts.settled = true;
        let rows = home_rows(&facts);
        let labels: Vec<_> = rows.iter().map(|r| r.label).collect();
        assert_eq!(labels, ["Displays", "Sleep and hibernate", "Wallpaper and look"]);
        assert!(rows.iter().all(|r| r.state.is_none()), "no value is guessed");
    }

    #[test]
    fn a_row_for_hardware_not_yet_known_appears_only_once_its_service_answers() {
        let mut facts = laptop();
        facts.bluetooth = Reading::Pending;
        facts.battery = Reading::Pending;
        facts.network = Reading::Pending;
        let labels = |f: &Facts| home_rows(f).iter().map(|r| r.label).collect::<Vec<_>>();
        assert_eq!(labels(&facts), ["Finish setting up", "Displays", "Sleep and hibernate", "Wallpaper and look"]);
        assert_eq!(labels(&laptop()), [
            "Finish setting up", "Wi-Fi", "Bluetooth", "Displays", "Battery and power", "Sleep and hibernate", "Wallpaper and look",
        ]);
    }

    #[test]
    fn without_a_bluetooth_adapter_there_is_no_bluetooth_row() {
        let mut facts = laptop();
        facts.bluetooth = Reading::Ready(None);
        assert!(home_rows(&facts).iter().all(|r| r.opens != Page::Bluetooth));
    }

    #[test]
    fn without_a_battery_the_power_row_is_power_mode_with_the_mode_in_effect() {
        let mut facts = laptop();
        facts.battery = Reading::Ready(None);
        facts.profiles = Reading::Ready(ProfileFacts { offered: 3, active: PowerProfile::Performance });
        let rows = home_rows(&facts);
        let power = rows.iter().find(|r| r.opens == Page::BatteryAndPower).expect("a Power mode row");
        assert_eq!(power.label, "Power mode");
        assert_eq!(text(power.state.clone()).as_deref(), Some("Performance"));
        // And only when the service offers a choice.
        facts.profiles = Reading::Ready(ProfileFacts { offered: 1, active: PowerProfile::Balanced });
        assert!(home_rows(&facts).iter().all(|r| r.opens != Page::BatteryAndPower));
        // The group page says it too, at the page's own row.
        facts.profiles = Reading::Ready(ProfileFacts { offered: 3, active: PowerProfile::Balanced });
        let group = group_rows(&facts, &[Page::BatteryAndPower, Page::SleepAndHibernate]);
        assert_eq!(group[0].label, "Power mode");
        assert_eq!(text(group[0].state.clone()).as_deref(), Some("Balanced"));
    }

    /// A service that is there and did not answer keeps its row and says
    /// nothing — not what it said before, and not words made up for it.
    #[test]
    fn a_service_that_did_not_answer_keeps_its_row_and_says_nothing() {
        let mut facts = laptop();
        facts.network = Reading::Silent;
        facts.bluetooth = Reading::Silent;
        facts.battery = Reading::Silent;
        facts.screens = Reading::Silent;
        let rows = home_rows(&facts);
        for (page, label) in [
            (Page::Network, "Network"),
            (Page::Bluetooth, "Bluetooth"),
            (Page::BatteryAndPower, "Battery and power"),
            (Page::Displays, "Displays"),
        ] {
            let row = rows.iter().find(|r| r.opens == page).unwrap_or_else(|| panic!("{page:?} lost its row"));
            assert_eq!(row.label, label);
            assert_eq!(row.state, None, "{page:?}");
        }
        // And one that never answered does not hold Home back for ever.
        let mut never = Facts::unknown();
        never.steps_left = Some(0);
        never.network = Reading::Silent;
        never.bluetooth = Reading::Silent;
        never.battery = Reading::Silent;
        never.profiles = Reading::Silent;
        assert!(never.answered());
    }

    #[test]
    fn a_service_that_is_not_running_is_said_in_plain_words_and_the_row_still_opens_its_page() {
        let mut facts = laptop();
        facts.network = Reading::NotRunning;
        facts.bluetooth = Reading::NotRunning;
        facts.battery = Reading::NotRunning;
        facts.screens = Reading::NotRunning;
        let rows = home_rows(&facts);
        let says = |page| rows.iter().find(|r| r.opens == page).and_then(|r| text(r.state.clone()));
        assert_eq!(says(Page::Network).as_deref(), Some("Network service isn't running"));
        assert_eq!(says(Page::Bluetooth).as_deref(), Some("Bluetooth isn't running"));
        assert_eq!(says(Page::BatteryAndPower).as_deref(), Some("Power service isn't running"));
        assert_eq!(says(Page::Displays).as_deref(), Some("Display service isn't running"));
        for row in &rows {
            assert_eq!(row.state.as_ref().map(|s| s.tone).unwrap_or(Tone::Plain), Tone::Plain, "not running is not a warning");
        }
        // The group's page says it in the same words.
        let group = group_rows(&facts, &[Page::Network, Page::Bluetooth, Page::Displays, Page::BatteryAndPower]);
        let said: Vec<_> = group.iter().map(|r| text(r.state.clone()).unwrap()).collect();
        assert_eq!(said, [
            "Network service isn't running", "Bluetooth isn't running", "Display service isn't running",
            "Power service isn't running",
        ]);
    }

    #[test]
    fn an_unreadable_settings_file_reads_couldnt_read_your_settings_in_the_warning_colour() {
        let mut facts = laptop();
        facts.unreadable = vec![Page::Appearance, Page::Startup];
        let rows = home_rows(&facts);
        let look = rows.iter().find(|r| r.opens == Page::Appearance).unwrap();
        assert_eq!(look.state, Some(PageState { text: COULDNT_READ.into(), tone: Tone::Warning }));
        // On a group's page too, for any page whose file it is — and never
        // as "Light" or "off".
        let group = group_rows(&facts, &[Page::Startup, Page::DefaultApps]);
        assert_eq!(group[0].state, Some(PageState { text: COULDNT_READ.into(), tone: Tone::Warning }));
        assert_ne!(group[1].state.as_ref().map(|s| s.text.as_str()), Some(COULDNT_READ));
    }

    #[test]
    fn set_up_is_the_first_row_while_steps_are_left_and_absent_after() {
        let facts = laptop();
        let rows = home_rows(&facts);
        assert_eq!(rows[0].label, "Finish setting up");
        assert_eq!(rows[0].opens, Page::SetUp);
        assert_eq!(text(rows[0].state.clone()).as_deref(), Some("2 steps left"));
        let mut done = laptop();
        done.steps_left = Some(0);
        assert!(home_rows(&done).iter().all(|r| r.opens != Page::SetUp));
        let mut unknown = laptop();
        unknown.steps_left = None;
        assert!(home_rows(&unknown).iter().all(|r| r.opens != Page::SetUp));
    }

    #[test]
    fn home_never_holds_more_than_ten_rows() {
        assert!(home_rows(&laptop()).len() <= 10);
        let mut all = laptop();
        all.battery = Reading::NotRunning;
        assert!(home_rows(&all).len() <= 10);
    }

    #[test]
    fn general_lists_the_computer_itself_under_the_everyday_rows_updates_first_and_about_last() {
        let rows = general_system_rows(&laptop());
        let order: Vec<Page> = rows.iter().map(|r| r.opens).collect();
        assert_eq!(order, [Page::SystemUpdates, Page::FirmwareUpdates, Page::Storage, Page::DateAndTime, Page::About]);
        // Each opens its own page, and none is also in the first list.
        let first: Vec<Page> = home_rows(&laptop()).iter().map(|r| r.opens).collect();
        assert!(order.iter().all(|p| !first.contains(p)));
        let mut unsettled = laptop();
        unsettled.settled = false;
        assert!(general_system_rows(&unsettled).is_empty(), "held back with the first list");
    }

    #[test]
    fn a_home_row_opens_the_page_itself_not_its_group() {
        let rows = home_rows(&laptop());
        let opens = |label: &str| rows.iter().find(|r| r.label == label).unwrap().opens;
        assert_eq!(opens("Sleep and hibernate"), Page::SleepAndHibernate);
        assert_eq!(opens("Wallpaper and look"), Page::Appearance);
        assert_eq!(opens("Wi-Fi"), Page::Network);
    }

    #[test]
    fn the_sleep_row_says_kept_awake_while_keep_awake_is_held_and_nothing_otherwise() {
        let mut facts = laptop();
        let says = |f: &Facts| text(page_state(f, Page::SleepAndHibernate, true));
        facts.keep_awake = Some(true);
        assert_eq!(says(&facts).as_deref(), Some("Kept awake"));
        facts.keep_awake = Some(false);
        assert_eq!(says(&facts), None);
        facts.keep_awake = None;
        assert_eq!(says(&facts), None);
    }

    #[test]
    fn without_a_bluetooth_adapter_the_connections_page_has_no_bluetooth_row() {
        let pages = [Page::Network, Page::Bluetooth, Page::Sharing];
        let opens = |facts: &Facts| group_rows(facts, &pages).into_iter().map(|r| r.opens).collect::<Vec<_>>();
        let mut facts = laptop();
        assert_eq!(opens(&facts), pages, "with an adapter the row is there");
        facts.bluetooth = Reading::Ready(None);
        assert_eq!(opens(&facts), [Page::Network, Page::Sharing], "BlueZ answered: there is none, as on Home");
        assert!(home_rows(&facts).iter().all(|r| r.opens != Page::Bluetooth));
        // Not running, not answering and not yet known are not an absence.
        for reading in [Reading::NotRunning, Reading::Silent, Reading::Pending] {
            facts.bluetooth = reading;
            assert!(opens(&facts).contains(&Page::Bluetooth));
        }
    }

    #[test]
    fn the_group_pages_say_what_the_design_says_and_nothing_else() {
        let facts = laptop();
        let pages = [
            Page::Network, Page::Bluetooth, Page::Sharing, Page::Displays, Page::KeyboardAndMouse,
            Page::BatteryAndPower, Page::SleepAndHibernate, Page::Appearance, Page::Wallpaper,
            Page::WindowsAndTiling, Page::KeyboardShortcuts, Page::Tray, Page::DefaultApps, Page::Startup,
            Page::Privacy, Page::SetUp, Page::Advanced,
        ];
        let said: Vec<(Page, Option<String>)> =
            group_rows(&facts, &pages).into_iter().map(|r| (r.opens, text(r.state))).collect();
        let says = |page| said.iter().find(|(p, _)| *p == page).unwrap().1.clone();
        assert_eq!(says(Page::Network).as_deref(), Some("Home-5G"));
        assert_eq!(says(Page::Bluetooth).as_deref(), Some("On, Keychron K3 connected"));
        assert_eq!(says(Page::Displays).as_deref(), Some("Built-in screen"));
        assert_eq!(says(Page::BatteryAndPower).as_deref(), Some("62%, Balanced"));
        assert_eq!(says(Page::Appearance).as_deref(), Some("Dark"));
        assert_eq!(says(Page::Wallpaper).as_deref(), Some("One picture on every screen"));
        assert_eq!(says(Page::KeyboardShortcuts).as_deref(), Some("48 shortcuts"));
        assert_eq!(says(Page::DefaultApps).as_deref(), Some("Firefox for the web"));
        assert_eq!(says(Page::SetUp).as_deref(), Some("2 steps left"));
        // "No state when nothing meaningful can be said."
        assert_eq!(says(Page::KeyboardAndMouse).as_deref(), Some("English (US)"));
        for page in [Page::Sharing, Page::WindowsAndTiling, Page::Tray, Page::Startup, Page::Privacy, Page::Advanced] {
            assert_eq!(says(page), None, "{page:?}");
        }
        // Sleep says nothing while Keep awake is off.
        assert_eq!(says(Page::SleepAndHibernate), None);
    }

    #[test]
    fn the_devices_page_says_the_keyboard_layout_in_plain_words() {
        let layouts = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let table: &[(&[&str], Option<&str>)] = &[
            (&[], None),
            (&["English (US)"], Some("English (US)")),
            (&["English (US)", "German"], Some("English (US) and German")),
            (&["English (US)", "German", "French"], Some("English (US) and 2 more")),
            (&["English (US)", "German", "French", "Czech"], Some("English (US) and 3 more")),
        ];
        for (names, phrase) in table {
            assert_eq!(keyboard_phrase(&layouts(names)).as_deref(), *phrase, "{names:?}");
        }
        // Nothing is said until the layouts are known, and a settings file
        // that will not read is said in the warning colour, never as a layout.
        let mut facts = laptop();
        facts.keyboard_layouts = None;
        assert_eq!(page_state(&facts, Page::KeyboardAndMouse, false), None);
        facts.keyboard_layouts = Some(layouts(&["English (US)"]));
        facts.unreadable = vec![Page::KeyboardAndMouse];
        assert_eq!(
            page_state(&facts, Page::KeyboardAndMouse, false),
            Some(PageState { text: COULDNT_READ.into(), tone: Tone::Warning })
        );
    }

    #[test]
    fn a_group_with_changes_waiting_shows_the_dot_and_no_other_badge() {
        let mut facts = laptop();
        facts.waiting = vec![Page::Startup];
        let rows = group_rows(&facts, &[Page::Startup, Page::DefaultApps]);
        assert!(rows[0].waiting);
        assert!(!rows[1].waiting);
        // A sub-page with changes waiting lights the row that leads to it.
        let mut env = laptop();
        env.waiting = vec![Page::EnvironmentVariables];
        let rows = group_rows(&env, &[Page::Startup, Page::DefaultApps]);
        assert!(rows[0].waiting, "Startup holds the way to Environment variables");
        assert!(!rows[1].waiting);
        // Home's row for a waiting page carries it too.
        let mut home = laptop();
        home.waiting = vec![Page::Displays];
        assert!(home_rows(&home).iter().find(|r| r.opens == Page::Displays).unwrap().waiting);
    }
}
