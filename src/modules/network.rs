//! The Network pages: wired ports and Wi-Fi — the radio, the networks in
//! range, the network in use and its own page, and the saved networks.
//!
//! Everything that talks to NetworkManager lives in `hyprforge-network`
//! already — this module is the pages on top of it, and nothing more.
//! It is generic over [`NetworkBackend`] for the same reason
//! `hyprforge-network` itself is split into a trait and a real
//! implementation: the tests below drive a `MockBackend` (behind the `mock` feature), and
//! `main.rs` drives [`NetworkManagerBackend`](hyprforge_network::NetworkManagerBackend), and the pages' logic —
//! which row is pressable, what a wrong password does to the state — is
//! identical either way.
//!
//! The shell draws the pages from this module's rows (`network_page`,
//! `details_page`, `saved_page`) and goes where [`opens`] says after a
//! message. What a verb does, it does at once: a busy guard keeps a second
//! press from racing the first, a generation counter keeps a poll asked
//! before the verb finished from putting the old state back, and a
//! refusal is said on the row that was refused — never in a banner.
//!
//! # The one rule this module exists to keep
//!
//! A typed Wi-Fi passphrase never becomes a plain `String` field or a
//! `Message` variant that could be logged. It is held as [`Psk`], whose
//! `Debug` renders a count, from the moment a keystroke lands to the
//! moment it crosses into `hyprforge_network::NetworkBackend::connect`.

use crate::dialog::OpenDialog;
use crate::module::{SearchEntry, SettingsModule};
use crate::modules::lists::{dim_row, shown_of};
use crate::modules::reveal;
use crate::places::Page;
use std::collections::HashMap;

use hyprforge_network::backend::{for_display, ConnectionDetails, NetworkBackend, SavedNetwork, ScanStamp, Status};
use hyprforge_network::{
    AccessPoint, Connectivity, NetworkError, Psk, RadioState, Security, Ssid, WiredState, WiredStatus,
};
use hyprforge_ui::density::ControlWidth;
use hyprforge_ui::glyph::Mark;
use hyprforge_ui::theme::{self, FontScale};
use hyprforge_ui::widgets::{
    chevron_space, config_line, hint_text, scaled_text, secondary_button, setting_list, show_more_row, text_field,
    toggle, FormDialog, LinkRow, SettingRow,
};
use iced::widget::{button, column, container, hover, row, Space};
use iced::{Alignment, Element, Length, Subscription, Task};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often the pages re-poll status and access points while they are
/// open, so a network that appeared or a signal that changed shows up
/// without anyone asking.
const POLL_INTERVAL: Duration = Duration::from_secs(10);

/// How many networks in range are drawn before "Show N more".
const FIRST_SHOWN: usize = 6;
/// "Looking for networks…" is the list's last row only while fewer than this
/// many are listed: with a screenful there is nothing to wait for.
const LOOKING_UNTIL: usize = 3;
/// How often an accepted scan is checked for having finished. NetworkManager's
/// `RequestScan` answers at once; the scan ends some seconds later, and the
/// adapter says so by moving `LastScan` on. A check is one bounded read, so
/// this is a poll with an end and not a wait.
const SCAN_CHECK_EVERY: Duration = Duration::from_secs(1);
/// After this long "Looking for networks…" simply goes, and nothing is
/// claimed — not that something was found, and not that nothing was. It is a
/// bound on how long a row may say "looking", never a time a scan is believed
/// to take.
const SCAN_BOUND: Duration = Duration::from_secs(20);

/// The one row when NetworkManager is not running. Settings' own words:
/// no program, no command — the library's text names both.
const NOT_RUNNING: &str = "Networks aren't available because the network service isn't running";
/// Saved networks on a machine with no Wi-Fi adapter: true whether or not it
/// has a cable port.
const NO_WIFI: &str = "This computer has no Wi-Fi";
/// The one row when there is nothing to connect with.
const NO_ADAPTER: &str = "This computer has no network adapter";

/// Why a call failed, reduced to what the pages decide on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// NetworkManager is not running: never an empty list.
    Unavailable,
    /// A machine with no Wi-Fi adapter, which is a kind of machine and
    /// not a failure — a desktop on a cable.
    NoWifiDevice,
    TimedOut,
    Refused,
    BadPassword,
}

/// A failure, reduced to what the pages need: which kind, and the
/// library's own words — which only ever reach the dim config line, and
/// the join form that already showed them.
///
/// `NetworkError` itself isn't `Clone` (nor should `Message` need it to
/// be, since it carries nothing sensitive) — this is the boundary where a
/// borrowed error becomes an owned value a `Message` can carry.
#[derive(Debug, Clone)]
pub struct LoadError {
    message: String,
    kind: Failure,
}

impl LoadError {
    fn unavailable(&self) -> bool {
        self.kind == Failure::Unavailable
    }

    fn no_wifi_device(&self) -> bool {
        self.kind == Failure::NoWifiDevice
    }
}

impl From<NetworkError> for LoadError {
    fn from(e: NetworkError) -> Self {
        let kind = match &e {
            NetworkError::Unavailable => Failure::Unavailable,
            NetworkError::NoWifiDevice => Failure::NoWifiDevice,
            NetworkError::TimedOut(_) => Failure::TimedOut,
            NetworkError::BadPassphrase => Failure::BadPassword,
            NetworkError::Refused(_) => Failure::Refused,
        };
        LoadError { kind, message: e.to_string() }
    }
}

/// What Connections' overview shows of the network. See
/// [`NetworkModule::overview`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct NetworkOverview {
    /// Whether the internet is reachable; `None` when not known.
    pub internet: Option<Connectivity>,
    pub wifi: Option<WifiOverview>,
    /// Each wired port with a connection.
    pub wired: Vec<WiredOverview>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WiredOverview {
    /// The connection's name, or the port's.
    pub name: String,
    /// Negotiated speed, Mb/s.
    pub mbps: Option<u32>,
    /// `(down, up)` bytes since the port came up.
    pub traffic: Option<(u64, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WifiOverview {
    pub name: String,
    /// Signal quality in percent, from the strongest access point of that name.
    pub strength: Option<u8>,
    /// "2.4 GHz", "5 GHz" or "6 GHz".
    pub band: Option<&'static str>,
    /// The link's negotiated rate, Mb/s.
    pub mbps: Option<u32>,
    /// `(down, up)` bytes since the adapter came up.
    pub traffic: Option<(u64, u64)>,
}

/// The result of one refresh: independent calls, independent outcomes.
/// A failure in `access_points` must not discard a successful `status`,
/// and vice versa — the pages show as much true information as they have,
/// not the least common denominator of the calls.
#[derive(Debug, Clone)]
pub struct Loaded {
    status: Result<Status, LoadError>,
    access_points: Result<Vec<AccessPoint>, LoadError>,
    saved: Result<Vec<SavedNetwork>, LoadError>,
    wired: Result<Vec<WiredStatus>, LoadError>,
    details: Result<Option<ConnectionDetails>, LoadError>,
    /// The Wi-Fi link's rate, Kb/s; `None` while not associated.
    bitrate: Result<Option<u32>, LoadError>,
    /// Whether the internet is reachable, by NetworkManager's last check.
    connectivity: Result<Connectivity, LoadError>,
    /// Bytes each interface has moved since it came up, from the kernel.
    traffic: Traffic,
}

/// The kernel's byte counters for each network interface, and which one is
/// the Wi-Fi: `/sys/class/net/<name>/statistics/{rx,tx}_bytes`. Read from
/// files, not a service, so there is nothing to not answer; an interface
/// whose counters will not read is left out rather than shown as zero.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Traffic {
    /// `(down, up)` in bytes, by interface name. Never `lo`.
    pub by_interface: HashMap<String, (u64, u64)>,
    /// The interface with a `wireless` directory: the Wi-Fi adapter.
    pub wifi: Option<String>,
}

impl Traffic {
    /// Read under `root` (`/sys/class/net` outside tests).
    pub(crate) fn read(root: &std::path::Path) -> Self {
        let mut traffic = Traffic::default();
        let Ok(entries) = std::fs::read_dir(root) else { return traffic };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "lo" {
                continue;
            }
            let dir = entry.path();
            let count = |file: &str| {
                std::fs::read_to_string(dir.join("statistics").join(file)).ok()?.trim().parse::<u64>().ok()
            };
            if let (Some(down), Some(up)) = (count("rx_bytes"), count("tx_bytes")) {
                traffic.by_interface.insert(name.clone(), (down, up));
            }
            if dir.join("wireless").is_dir() {
                traffic.wifi = Some(name);
            }
        }
        traffic
    }
}

async fn load<B: NetworkBackend + ?Sized>(backend: Arc<B>) -> Loaded {
    Loaded {
        status: backend.status().await.map_err(LoadError::from),
        access_points: backend.access_points().await.map_err(LoadError::from),
        saved: backend.saved_networks().await.map_err(LoadError::from),
        wired: backend.wired().await.map_err(LoadError::from),
        details: backend.wifi_details().await.map_err(LoadError::from),
        bitrate: backend.wifi_bitrate_kbps().await.map_err(LoadError::from),
        connectivity: backend.connectivity().await.map_err(LoadError::from),
        traffic: Traffic::read(std::path::Path::new("/sys/class/net")),
    }
}

/// The connection's facts, as the network's page lists them: plain labels,
/// one value per line, and no row at all for a family or a router that
/// is not there.
fn detail_facts(details: &ConnectionDetails) -> Vec<(&'static str, String)> {
    let lines = |ips: Vec<String>| ips.join("\n");
    let addresses = |config: &hyprforge_network::IpConfig| {
        lines(config.shown_addresses().map(|a| a.ip.to_string()).collect())
    };
    let routers = lines(
        details
            .ipv4
            .gateway
            .iter()
            .chain(details.ipv6.gateway.iter())
            .map(|ip| ip.to_string())
            .collect(),
    );
    let dns = lines(
        details.ipv4.dns.iter().chain(details.ipv6.dns.iter()).map(|ip| ip.to_string()).collect(),
    );
    [
        ("IP address", addresses(&details.ipv4)),
        ("IPv6 address", addresses(&details.ipv6)),
        ("Router", routers),
        ("DNS", dns),
    ]
    .into_iter()
    .filter(|(_, value)| !value.is_empty())
    .collect()
}

/// What a wired row's button does, if it has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WiredAction {
    Connect,
    Disconnect,
}

/// The one control a wired port gets.
///
/// An unplugged port gets none — nothing on screen plugs a cable in, and
/// a Connect that can only fail is a button that lies. A port already
/// connecting gets none either, rather than a second request racing the
/// first.
fn wired_action(state: WiredState) -> Option<WiredAction> {
    match state {
        WiredState::Connected => Some(WiredAction::Disconnect),
        WiredState::Disconnected => Some(WiredAction::Connect),
        WiredState::Connecting | WiredState::CableUnplugged => None,
    }
}

/// A link speed in the units a person says it in: "1 Gb/s", "2.5 Gb/s",
/// "100 Mb/s".
fn speed_label(mbps: u32) -> String {
    if mbps >= 1000 {
        format!("{} Gb/s", f64::from(mbps) / 1000.0)
    } else {
        format!("{mbps} Mb/s")
    }
}

/// A wired port's state, in plain words — the hint under its name.
fn wired_hint(port: &WiredStatus) -> String {
    match port.state {
        WiredState::Connected => match port.speed_mbps {
            Some(speed) => format!("Connected, {}", speed_label(speed)),
            None => "Connected".to_string(),
        },
        WiredState::Connecting => "Connecting…".to_string(),
        WiredState::CableUnplugged => "Cable unplugged".to_string(),
        WiredState::Disconnected => "Plugged in, not connected".to_string(),
    }
}

/// What a port is called: "Ethernet", then "Ethernet 2" and so on in
/// NetworkManager's order.
fn wired_name(index: usize) -> String {
    if index == 0 { "Ethernet".to_string() } else { format!("Ethernet {}", index + 1) }
}

/// Whether the radio row gets a control that can actually do something.
///
/// `RadioState::HardwareOff` means a rocker switch or an Fn key is what
/// has to move — no D-Bus call changes that — so this is `false` there and
/// nowhere else.
fn radio_offers_toggle(radio: Option<RadioState>) -> bool {
    matches!(radio, Some(RadioState::On) | Some(RadioState::Off))
}

/// Whether a network is secured at all: a lock is drawn for it. Open and
/// enhanced-open (OWE) networks ask for no password and have none.
fn is_locked(security: Security) -> bool {
    !matches!(security, Security::Open | Security::Owe)
}

/// Why a network cannot be joined from here, in Settings' own words — the
/// library's say how to do it with a program.
fn cannot_join(security: Security) -> Option<&'static str> {
    match security {
        Security::Enterprise => Some("Work or school sign-in isn't supported yet"),
        Security::Wep => Some("Its old kind of security isn't supported"),
        _ => None,
    }
}

/// A network being joined: the one pressed, and what has been typed toward
/// its password. The dialog is drawn from this, and this is the only place
/// the password lives.
///
/// `password` is a [`Psk`] — it wraps `hyprforge_secret::Secret`, which
/// zeroizes on drop and whose `Debug` renders a length and nothing else —
/// from the first keystroke to the moment it crosses into
/// `NetworkBackend::connect`. There is no `String` field and nothing that
/// copies it: `JoinConfirm` clones the `Psk` into the call and nowhere else.
/// (iced's text input keeps a copy of what it shows for its own editing
/// state; that copy is outside our reach.)
///
/// It is dropped — the form set back to `None` — by Cancel, Escape, a press
/// on the dim, success, any change of page, Wi-Fi going off and NetworkManager
/// going away. It is kept by a refused password (the dots stay, so the next
/// try is a correction) and by any other failure (the dialog stays open).
struct JoinForm {
    ap: AccessPoint,
    password: Psk,
    /// A connect attempt is in flight, so the verb reads "Connecting…" and
    /// cannot be pressed again.
    connecting: bool,
    /// NetworkManager answered that the password was not accepted.
    refused: bool,
}

/// Written by hand so that what is typed is never in it: a `{:?}` of the form
/// — or of a module that holds one — shows how many characters were typed
/// and nothing else.
impl std::fmt::Debug for JoinForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JoinForm")
            .field("network", &self.ap.ssid)
            .field("password", &self.password)
            .field("connecting", &self.connecting)
            .field("refused", &self.refused)
            .finish()
    }
}

/// Whether Connect can be pressed: a password that could be a Wi-Fi password
/// and no attempt already running. Anything shorter or longer than WPA allows
/// is never sent — NetworkManager reports it as a wrong password seconds
/// later, and the two must not look the same when one was avoidable on sight.
fn can_connect(password: &Psk, connecting: bool) -> bool {
    !connecting && password.is_plausible_wpa()
}

/// The password field, so that opening the dialog can ask it to take focus.
static PASSWORD_ID: std::sync::LazyLock<iced::widget::Id> =
    std::sync::LazyLock::new(|| iced::widget::Id::new("network-join-password"));

/// A row of the Network page that something can bring into view: a search
/// result, in time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Row {
    Wifi,
    /// The row a dialog came from, or the network it connected: outlined when
    /// the dialog closes, because iced cannot give focus back to a row.
    Joined,
}

#[derive(Debug, Clone)]
pub enum Message {
    Refresh,
    // Boxed: `Loaded` carries five results, and every other variant is a
    // button press — the enum would be as large as the biggest refresh.
    /// An answer, with the generation it was asked under: one asked before
    /// a verb finished is not believed after it.
    Polled(u64, Box<Loaded>),
    /// The Network page is (not) the one on screen.
    Viewing(bool),
    RadioToggled(bool),
    RadioSet(Result<(), LoadError>),
    /// A network in range, by name — never a row number, which a refresh
    /// can move under the pointer.
    RowClicked(Ssid),
    /// The connected network's row: its own page.
    OpenDetails,
    /// The "Saved networks" row.
    OpenSaved,
    /// The scan asked for when the page opened was taken, or not, with when
    /// the adapter had last finished one *before* it was asked (`None`: that
    /// could not be read, so nothing can be said of what the scan found).
    /// Carries the visit it was asked in: an answer for a page that has been
    /// left and come back to is not about this visit.
    Scanned(u64, Option<Option<ScanStamp>>, Result<(), LoadError>),
    /// One check of whether the scan has finished: the visit, the moment the
    /// read came back, and what it read.
    ScanChecked(u64, Instant, Result<Option<ScanStamp>, LoadError>),
    /// The list read after the adapter said a scan had finished, asked under
    /// the generation and the visit it was asked in.
    ScanPolled(u64, u64, Box<Loaded>),
    /// "Show N more" under the networks in range.
    ShowMore,
    /// Carries a [`Psk`] rather than the `String` the text field hands
    /// over, because `Message` derives `Debug` and this variant is
    /// produced on every keystroke. As a `String` it rendered as
    /// `PassphraseChanged("correct-horse-battery")` — the password, in a
    /// debug dump, which is the rule in CLAUDE.md and the one the lock
    /// screen's hand-written `Debug for State` already exists to keep.
    ///
    /// Nothing in the app logs a message today. This is typed rather than
    /// remembered so that it stays true when something does.
    PassphraseChanged(Psk),
    JoinConfirm,
    JoinCancel,
    Connected(Result<(), LoadError>),
    ForgetPressed(String),
    Forgotten(String, Result<(), LoadError>),
    /// A wired port's button, by interface name — the handle
    /// `hyprforge-network` addresses ports by.
    WiredConnect(String),
    WiredDisconnect(String),
    WiredChanged(Result<(), LoadError>),
    /// The network's page: Disconnect.
    WifiDisconnect,
    WifiDisconnected(Result<(), LoadError>),
    /// Outline a row for a moment: what `Reveal(Page::Network,
    /// [Highlight(row)])` sends, from a search result for it.
    Highlight(Row),
    /// The outline's time is up; carries when it was drawn.
    OutlineEnded(Instant),
}

/// Where the shell goes after the module has taken `message`: the pages
/// that are about a network are opened from its row.
pub(crate) fn opens(message: &Message) -> Option<Page> {
    match message {
        Message::OpenDetails => Some(Page::NetworkDetails),
        Message::OpenSaved => Some(Page::SavedNetworks),
        _ => None,
    }
}

pub struct NetworkModule<B: NetworkBackend + 'static> {
    backend: Arc<B>,
    /// `true` until the first answer lands, so the page draws nothing but
    /// its title rather than "no networks" while the first round trip is
    /// still in flight.
    loading: bool,
    /// Set only from [`NetworkError::Unavailable`], and drawn as its own
    /// state rather than folded into `access_points` being empty — the
    /// whole distinction `hyprforge-network` was written to keep.
    unavailable: bool,
    status: Option<Status>,
    /// The last load's status call failed for a reason other than
    /// NetworkManager being absent or there being no Wi-Fi adapter. `status`
    /// then still holds the load before, which nothing may repeat.
    status_silent: bool,
    /// Already deduplicated and sorted by [`for_display`] — this module
    /// does not re-implement that.
    access_points: Vec<AccessPoint>,
    saved: Vec<SavedNetwork>,
    /// Every Ethernet port NetworkManager manages; empty on most laptops.
    wired: Vec<WiredStatus>,
    /// The wired read has answered at least once since NetworkManager was
    /// last there. An empty `wired` means "no ports" only when it has: before
    /// that it means "not asked yet", or "asked and not answered".
    wired_answered: bool,
    /// The same for the saved networks: a list that never answered is not
    /// a list with nothing in it, and does not send Saved networks away.
    saved_answered: bool,
    /// The port a Connect or Disconnect is in flight for, and which.
    wired_busy: Option<String>,
    wired_asked: Option<WiredAction>,
    /// The last wired verb that was refused: the port, the verb and the
    /// library's words (for the config line).
    wired_failed: Option<(String, WiredAction, String)>,
    /// A Disconnect is in flight, so its button can say so and not be
    /// pressed twice; and the last one that was refused.
    wifi_busy: bool,
    disconnect_failed: Option<String>,
    /// A Forget is in flight for this saved connection; and the last one
    /// that was refused.
    forgetting: Option<String>,
    forget_failed: Option<(String, String)>,
    /// The Wi-Fi switch has a change in flight, which way, and whether the
    /// last one was refused (and which way it was asked).
    radio_busy: bool,
    radio_asked: Option<bool>,
    radio_refused: Option<bool>,
    /// The connected network's addresses, router and DNS. `None` while
    /// not connected *and* when the last read failed.
    details: Option<ConnectionDetails>,
    /// The Wi-Fi link's rate in Kb/s. `None` while not associated and when
    /// the last read failed: a speed is never kept from an earlier read.
    bitrate_kbps: Option<u32>,
    /// Whether the internet is reachable. `None` while not known, and when
    /// the last read failed.
    connectivity: Option<Connectivity>,
    traffic: Traffic,
    /// The last read of the addresses failed: the network's page says so
    /// in place of its facts.
    details_failed: bool,
    /// `false` on a machine with no Wi-Fi adapter. Starts `true`: a Wi-Fi
    /// section that disappears once the first load says so is better than
    /// one that appears late on nearly every machine.
    wifi_present: bool,
    joining: Option<JoinForm>,
    /// The network the last dialog was about: the row outlined when it closes.
    joined: Option<Ssid>,
    /// A connect is in flight to this network: a second press while it runs
    /// does nothing.
    connecting: Option<Ssid>,
    /// The last connect that failed, to which network, and the library's
    /// words (for the config line). Cleared by the next attempt.
    couldnt: Option<(Ssid, String)>,
    /// Bumped by every verb that worked. A poll carries the number it was
    /// asked under, so one asked earlier cannot put the old state back.
    generation: u64,
    /// Whether the Network page is the one on screen.
    viewing: bool,
    /// Counts the times the page was opened, so an answer to a scan asked in an
    /// earlier visit cannot end this visit's "Looking…".
    visit: u64,
    /// One scan is asked for each time the page opens, and not again until it
    /// is left: staying on the page asks for no more.
    scan_asked: bool,
    /// The scan was asked for and has not been seen to finish. Drives
    /// "Looking for networks…"; a scan that was refused ends it at once, and
    /// [`SCAN_BOUND`] ends it without a claim.
    looking: bool,
    /// When the adapter had last finished a scan, read just before this
    /// visit's was asked for. A scan that had already finished before the
    /// visit is not this visit's. `None`: it could not be read.
    scan_before: Option<Option<ScanStamp>>,
    /// When this visit's scan was asked for: what [`SCAN_BOUND`] counts from.
    scan_started: Option<Instant>,
    /// The adapter's `LastScan` moved past `scan_before`: a list read from here
    /// on is the scan's.
    scan_advanced: bool,
    /// A list read after the scan was seen to finish has answered. "No networks
    /// found" is said only after it, and only while the last read of the list
    /// answered. A timer never sets this.
    scan_answered: bool,
    /// The last read of the networks in range answered. A list that failed to
    /// read is not a list with nothing in it.
    access_points_ok: bool,
    /// "Show N more" was pressed: the whole list is drawn until the page is left.
    expanded: bool,
    highlight: Option<reveal::Highlighted<Row>>,
}

impl<B: NetworkBackend + 'static> NetworkModule<B> {
    /// Builds the module around an already-usable backend and kicks off
    /// the first load.
    ///
    /// A `NetworkManagerBackend` connects asynchronously and can fail
    /// (no bus, no NetworkManager) — `main.rs` hands over a backend that
    /// resolves that lazily on first call, so this constructor never has
    /// to be fallible itself.
    pub fn new(backend: Arc<B>) -> (Self, Task<Message>) {
        let module = NetworkModule {
            backend,
            loading: true,
            unavailable: false,
            status: None,
            status_silent: false,
            access_points: Vec::new(),
            saved: Vec::new(),
            wired: Vec::new(),
            wired_answered: false,
            saved_answered: false,
            wired_busy: None,
            wired_asked: None,
            wired_failed: None,
            wifi_busy: false,
            disconnect_failed: None,
            forgetting: None,
            forget_failed: None,
            radio_busy: false,
            radio_asked: None,
            radio_refused: None,
            details: None,
            bitrate_kbps: None,
            connectivity: None,
            traffic: Traffic::default(),
            details_failed: false,
            wifi_present: true,
            joining: None,
            joined: None,
            connecting: None,
            couldnt: None,
            generation: 0,
            viewing: false,
            visit: 0,
            scan_asked: false,
            looking: false,
            scan_before: None,
            scan_started: None,
            scan_advanced: false,
            scan_answered: false,
            access_points_ok: false,
            expanded: false,
            highlight: None,
        };
        let task = module.refresh_task();
        (module, task)
    }

    fn refresh_task(&self) -> Task<Message> {
        let generation = self.generation;
        Task::perform(load(Arc::clone(&self.backend)), move |loaded| Message::Polled(generation, Box::new(loaded)))
    }

    /// What Home and the group pages say about the network, from what this
    /// module already holds — no call of its own. `Pending` until the first
    /// load has said something to build on (a load that failed for any
    /// reason but NetworkManager being absent is not something to build
    /// on); `NotRunning` for the one failure that means exactly that.
    pub(crate) fn reading(&self) -> crate::states::Reading<crate::states::NetworkFacts> {
        use crate::states::{NetworkFacts, Reading, WifiFacts};
        if self.unavailable {
            return Reading::NotRunning;
        }
        let wired = self.wired.iter().map(|w| w.state).collect();
        if !self.wifi_present {
            // NetworkManager answered that there is no Wi-Fi adapter. Whether
            // it has a cable is not known until the wired read has answered:
            // "no adapter at all" is not what a read that timed out means.
            if !self.wired_answered {
                return Reading::Silent;
            }
            return Reading::Ready(NetworkFacts { wifi: None, wired });
        }
        // The last answer failed: what is held is the one before, and a
        // stale network name is a wrong value. The row stays; it says nothing.
        if self.status_silent {
            return Reading::Silent;
        }
        match &self.status {
            None => Reading::Pending,
            Some(status) => Reading::Ready(NetworkFacts {
                wifi: Some(WifiFacts {
                    radio_on: status.radio == RadioState::On,
                    connected_to: status.connected_to.as_ref().map(|name| name.to_string()),
                }),
                wired,
            }),
        }
    }

    /// What Connections' overview says about the network: the Wi-Fi
    /// network in use (its name, signal, band and link speed, each only when
    /// known) and every wired port with a connection (and its speed). Empty
    /// while NetworkManager is not running or did not answer: the overview
    /// says nothing rather than something stale.
    pub(crate) fn overview(&self) -> NetworkOverview {
        if self.unavailable || self.status_silent {
            return NetworkOverview::default();
        }
        let wifi = self.status.as_ref().and_then(|status| status.connected_to.as_ref()).map(|ssid| {
            let point = self.access_points.iter().filter(|p| &p.ssid == ssid).max_by_key(|p| p.strength);
            WifiOverview {
                name: ssid.to_display_string(),
                strength: point.map(|p| p.strength),
                band: point.map(|p| p.band()),
                mbps: self.bitrate_kbps.map(|kbps| kbps / 1000),
                traffic: self.traffic.wifi.as_ref().and_then(|i| self.traffic.by_interface.get(i)).copied(),
            }
        });
        let wired = self
            .wired
            .iter()
            .filter(|w| w.state == WiredState::Connected)
            .map(|w| WiredOverview {
                name: w.connection.clone().unwrap_or_else(|| w.interface.clone()),
                mbps: w.speed_mbps,
                traffic: self.traffic.by_interface.get(&w.interface).copied(),
            })
            .collect();
        NetworkOverview { internet: self.connectivity, wifi, wired }
    }

    /// The name of the network in use, for the title of its page. `None`
    /// while it is not known — or not connected.
    pub(crate) fn connected_name(&self) -> Option<String> {
        if self.status_silent {
            return None;
        }
        self.status.as_ref()?.connected_to.as_ref().map(|ssid| ssid.to_display_string())
    }

    /// Whether the network's page has lost its subject: an answer came
    /// back and said there is no connection. A failed read is not that —
    /// it leaves the page where it is.
    pub(crate) fn subject_gone(&self) -> bool {
        !self.loading
            && !self.unavailable
            && !self.status_silent
            && self.status.as_ref().is_some_and(|s| s.connected_to.is_none())
    }

    /// Whether Saved networks has nothing left to list, by an answer — not
    /// by a failed read.
    pub(crate) fn saved_gone(&self) -> bool {
        !self.loading && !self.unavailable && self.wifi_present && self.saved_answered && self.saved.is_empty()
    }

    fn outlined(&self, row: Row, now: Instant) -> bool {
        reveal::is_outlined(&self.highlight, row, now)
    }

    /// Whether `ssid`'s row is the one a dialog just closed on.
    fn joined_outlined(&self, ssid: &Ssid, now: Instant) -> bool {
        self.joined.as_ref() == Some(ssid) && self.outlined(Row::Joined, now)
    }

    /// The saved profile of the network in use, if there is one: what
    /// "Forget this network" forgets. Two profiles of one name cannot be
    /// told apart from what the library reports (`backend.rs:28-32`), so
    /// with more than one there is no answer: `None`, and no row — Saved
    /// networks still offers a Forget for each.
    fn connected_profile(&self) -> Option<&SavedNetwork> {
        let ssid = self.status.as_ref()?.connected_to.as_ref()?;
        let mut named = self.saved.iter().filter(|s| &s.ssid == ssid);
        let first = named.next()?;
        named.next().is_none().then_some(first)
    }

    /// Whether exactly one saved profile has this name: only then can it be
    /// said that this is the one in use.
    fn is_the_one_in_use(&self, saved: &SavedNetwork) -> bool {
        self.saved.iter().filter(|s| s.ssid == saved.ssid).count() == 1
    }

    /// Takes one answer from NetworkManager as the page's state.
    fn apply_poll(&mut self, result: Loaded) -> Task<Message> {
        self.loading = false;
        // Any of the five reads can be the one that notices
        // NetworkManager is gone — the mock fails them all at
        // once, but the real backend fails whichever call it was
        // mid-way through. Whichever it is, it wins: an empty
        // network list must never stand in for this.
        let unavailable = [
            result.status.as_ref().err(),
            result.access_points.as_ref().err(),
            result.saved.as_ref().err(),
            result.wired.as_ref().err(),
            result.details.as_ref().err(),
        ]
        .into_iter()
        .flatten()
        .any(|e| e.unavailable());

        if unavailable {
            self.unavailable = true;
            self.status = None;
            self.access_points.clear();
            self.saved.clear();
            self.wired.clear();
            self.wired_answered = false;
            self.saved_answered = false;
            self.details = None;
            self.joining = None;
            self.access_points_ok = false;
            return Task::none();
        }
        self.unavailable = false;
        match result.status {
            Ok(status) => {
                self.status_silent = false;
                // Turned off by a poll: what was typed toward a
                // password goes with it.
                if status.radio != RadioState::On {
                    self.joining = None;
                }
                self.status = Some(status);
            }
            Err(e) => {
                self.status_silent = !e.no_wifi_device();
                tracing::debug!(kind = ?e.kind, "the network status could not be read");
            }
        }
        match result.access_points {
            Ok(points) => {
                self.wifi_present = true;
                self.access_points_ok = true;
                self.access_points = for_display(points);
            }
            // A state, not a failure: the page just has no Wi-Fi.
            Err(e) if e.no_wifi_device() => {
                self.wifi_present = false;
                self.access_points_ok = false;
                self.access_points.clear();
            }
            // The rows from the last answer stay — and say nothing is
            // known about whether there are none.
            Err(e) => {
                self.access_points_ok = false;
                tracing::debug!(kind = ?e.kind, "the networks in range could not be read");
            }
        }
        match result.wired {
            Ok(wired) => {
                self.wired_answered = true;
                self.wired = wired;
            }
            Err(e) => tracing::debug!(kind = ?e.kind, "the wired ports could not be read"),
        }
        match result.saved {
            Ok(saved) => {
                self.saved_answered = true;
                self.saved = saved;
            }
            Err(e) => tracing::debug!(kind = ?e.kind, "the saved networks could not be read"),
        }
        // A failed read of the addresses is said on the network's
        // page, in place of its facts — never kept stale.
        match result.details {
            Ok(details) => {
                self.details_failed = false;
                self.details = details;
            }
            Err(e) => {
                tracing::debug!(kind = ?e.kind, "the connection's addresses could not be read");
                self.details_failed = true;
                self.details = None;
            }
        }
        self.connectivity = result.connectivity.ok().filter(|c| *c != Connectivity::Unknown);
        self.traffic = result.traffic;
        match result.bitrate {
            Ok(rate) => self.bitrate_kbps = rate,
            Err(e) => {
                tracing::debug!(kind = ?e.kind, "the Wi-Fi link speed could not be read");
                self.bitrate_kbps = None;
            }
        }
        // The radio came on behind this page's back (a key, the tray): the
        // scan this visit asks for is asked now.
        self.scan_task()
    }

    /// The one scan a visit asks for, when there is a Wi-Fi radio that is not
    /// known to be off. Asked at most once per visit: staying on the page, and
    /// every poll while it is open, ask for no more — a scan briefly slows an
    /// adapter, which the library's own note on `access_points` is why it is
    /// separate from reading the list.
    fn scan_task(&mut self) -> Task<Message> {
        if !self.viewing || self.scan_asked || self.unavailable || !self.wifi_present {
            return Task::none();
        }
        if self.status.as_ref().is_some_and(|s| s.radio != RadioState::On) {
            return Task::none();
        }
        self.scan_asked = true;
        self.looking = true;
        self.scan_started = Some(Instant::now());
        let (backend, visit) = (Arc::clone(&self.backend), self.visit);
        Task::perform(
            async move {
                // Read before asking, and in this order: after the request the
                // adapter may already have moved on.
                let before = backend.last_scan().await.ok();
                (before, backend.request_scan().await.map_err(LoadError::from))
            },
            move |(before, result)| Message::Scanned(visit, before, result),
        )
    }

    /// One check of whether the scan has finished, after a short wait.
    fn scan_check_task(&self) -> Task<Message> {
        let (backend, visit) = (Arc::clone(&self.backend), self.visit);
        Task::perform(
            async move {
                tokio::time::sleep(SCAN_CHECK_EVERY).await;
                let read = backend.last_scan().await.map_err(LoadError::from);
                (Instant::now(), read)
            },
            move |(at, read)| Message::ScanChecked(visit, at, read),
        )
    }

    /// Whether the list is empty *by an answer*: the first read after an
    /// accepted scan came back, the last read of the list answered, and
    /// nothing is in use. Never from a read that failed or one that has not
    /// happened.
    fn no_networks_found(&self) -> bool {
        self.scan_answered
            && self.access_points_ok
            && !self.status_silent
            && self.access_points.is_empty()
            && self.status.as_ref().is_some_and(|s| s.connected_to.is_none())
    }
}

/// Written by hand, and short: the form is shown the way `JoinForm` shows it
/// — a count of what was typed and nothing else — and nothing else here is
/// worth printing.
impl<B: NetworkBackend + 'static> std::fmt::Debug for NetworkModule<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkModule")
            .field("loading", &self.loading)
            .field("unavailable", &self.unavailable)
            .field("status_silent", &self.status_silent)
            .field("joining", &self.joining)
            .field("connecting", &self.connecting)
            .field("generation", &self.generation)
            .field("looking", &self.looking)
            .finish_non_exhaustive()
    }
}

impl<B: NetworkBackend + 'static> SettingsModule for NetworkModule<B> {
    type Message = Message;

    fn subtitle(&self) -> Option<String> {
        Some("NetworkManager".into())
    }

    /// The Wi-Fi switch, while it is drawn. No config key: it matches by
    /// its label alone.
    fn search_entries(&self) -> Vec<SearchEntry<Message>> {
        if self.loading || self.unavailable || !self.wifi_present || self.status_silent {
            return Vec::new();
        }
        let Some(status) = &self.status else { return Vec::new() };
        vec![SearchEntry {
            label: "Wi-Fi",
            key: "",
            value: None,
            shown: Some((if status.radio == RadioState::On { "On" } else { "Off" }).to_string()),
            reveal: vec![Message::Highlight(Row::Wifi)],
        }]
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Refresh => self.refresh_task(),
            Message::Viewing(on) => {
                let was = self.viewing;
                self.viewing = on;
                if !on {
                    // Leaving the page (its sub-pages included) drops what
                    // was typed toward a password.
                    self.joining = None;
                }
                if on != was {
                    // A visit starts and ends clean: the next one asks for its
                    // own scan, shows the first few again, and says "Looking…"
                    // until it has an answer of its own.
                    self.visit += 1;
                    self.scan_asked = false;
                    self.looking = false;
                    self.scan_before = None;
                    self.scan_started = None;
                    self.scan_advanced = false;
                    self.scan_answered = false;
                    self.expanded = false;
                }
                if on && !was { Task::batch([self.refresh_task(), self.scan_task()]) } else { Task::none() }
            }
            Message::Scanned(visit, _, _) | Message::ScanChecked(visit, _, _) if visit != self.visit => Task::none(),
            // Refused ("no scan this time": NetworkManager answers a scan asked
            // soon after another with an error, and any error is that): the page
            // reads as if none had been asked for — nothing to wait for, nothing
            // claimed. Said at `debug`, which is what it deserves.
            Message::Scanned(_, _, Err(e)) => {
                tracing::debug!(kind = ?e.kind, "a scan was not taken");
                self.looking = false;
                Task::none()
            }
            // Taken: look, every so often and for no longer than the bound,
            // for the adapter to say it has finished.
            Message::Scanned(_, before, Ok(())) => {
                self.scan_before = before;
                // Without the baseline no stamp can show the scan finished, so
                // there is nothing to wait for: "Looking…" goes at once, and
                // nothing is claimed either way.
                if before.is_none() {
                    self.looking = false;
                    return Task::none();
                }
                self.scan_check_task()
            }
            Message::ScanChecked(_, at, read) => {
                if !self.looking {
                    return Task::none();
                }
                // Only a baseline read before the request and a stamp past it
                // say the scan finished. A failed read, a refusing backend and
                // a stamp that has not moved say nothing.
                let finished = match (&self.scan_before, &read) {
                    (Some(before), Ok(Some(now))) => now.is_after(*before),
                    _ => false,
                };
                if finished {
                    self.looking = false;
                    self.scan_advanced = true;
                    let (backend, visit, generation) = (Arc::clone(&self.backend), self.visit, self.generation);
                    return Task::perform(load(backend), move |loaded| {
                        Message::ScanPolled(visit, generation, Box::new(loaded))
                    });
                }
                let waited = self.scan_started.map_or(SCAN_BOUND, |started| at.saturating_duration_since(started));
                if waited >= SCAN_BOUND {
                    // Said at `debug`: it is a scan we could not watch, not a failure.
                    tracing::debug!("a scan was not seen to finish, so nothing is claimed about what it found");
                    self.looking = false;
                    return Task::none();
                }
                self.scan_check_task()
            }
            Message::ScanPolled(visit, _, _) if visit != self.visit => Task::none(),
            Message::ScanPolled(_, asked, result) => {
                // One asked before a verb finished is not believed; the page
                // then claims nothing about whether anything was found.
                if asked != self.generation {
                    tracing::debug!("the read after a scan was asked before a change finished and was dropped");
                    return Task::none();
                }
                let task = self.apply_poll(*result);
                // Only a list read after the scan was seen to finish is the
                // scan's answer.
                self.scan_answered = self.scan_advanced && self.access_points_ok;
                task
            }
            Message::ShowMore => {
                self.expanded = true;
                Task::none()
            }
            Message::Polled(asked, _) if asked != self.generation => {
                tracing::debug!("a network poll asked before a change finished was dropped");
                Task::none()
            }
            Message::Polled(_, result) => self.apply_poll(*result),
            Message::RadioToggled(on) => {
                // A hardware-off radio never reaches this arm because the
                // view renders no toggle for that state — see `radio_row`
                // — but the check stays here too, so a stray message can
                // never turn a dead control into a dispatched D-Bus call.
                if matches!(self.status.as_ref().map(|s| s.radio), Some(RadioState::HardwareOff) | None)
                    || self.radio_busy
                {
                    return Task::none();
                }
                self.radio_busy = true;
                self.radio_asked = Some(on);
                self.radio_refused = None;
                let backend = Arc::clone(&self.backend);
                Task::perform(
                    async move { backend.set_radio(on).await.map_err(LoadError::from) },
                    Message::RadioSet,
                )
            }
            Message::RadioSet(Ok(())) => {
                self.radio_busy = false;
                self.generation += 1;
                if let (Some(on), Some(status)) = (self.radio_asked.take(), &mut self.status) {
                    status.radio = if on { RadioState::On } else { RadioState::Off };
                    if !on {
                        self.joining = None;
                    }
                }
                Task::batch([self.refresh_task(), self.scan_task()])
            }
            Message::RadioSet(Err(e)) => {
                tracing::warn!(kind = ?e.kind, "turning Wi-Fi on or off was refused");
                self.radio_busy = false;
                self.radio_refused = self.radio_asked.take();
                Task::none()
            }
            Message::RowClicked(ssid) => {
                // One at a time, and not the network already in use.
                if self.connecting.is_some()
                    || self.status.as_ref().and_then(|s| s.connected_to.as_ref()) == Some(&ssid)
                {
                    return Task::none();
                }
                let Some(ap) = self.access_points.iter().find(|ap| ap.ssid == ssid).cloned() else {
                    return Task::none();
                };
                // Enterprise and WEP networks are listed, not joinable — the
                // row has no press wired to it in `view`, but a stray
                // message still must not start a connection attempt that
                // can only fail.
                if ap.security.unsupported_reason().is_some() {
                    return Task::none();
                }
                self.couldnt = None;

                // A network NetworkManager has already saved rejoins with
                // the secret it already holds. Asking for the password
                // again to reconnect to your own home network is the
                // commonest thing this screen does, and typing it every
                // time is not a small annoyance — it is the difference
                // between the screen being usable and being a form.
                if let Some(saved) = self.saved.iter().find(|s| s.ssid == ap.ssid).map(|s| s.id.clone()) {
                    self.connecting = Some(ap.ssid.clone());
                    let backend = self.backend.clone();
                    return Task::perform(
                        async move { backend.connect_saved(&saved).await.map_err(LoadError::from) },
                        Message::Connected,
                    );
                }

                if ap.security.needs_passphrase() {
                    // The dialog opens over the page and asks for the
                    // password field: nothing grows under the row.
                    self.joined = Some(ap.ssid.clone());
                    self.joining = Some(JoinForm {
                        ap,
                        password: Psk::new(String::new()),
                        connecting: false,
                        refused: false,
                    });
                    iced::widget::operation::focus(PASSWORD_ID.clone())
                } else {
                    // Open and OWE networks need nothing typed — the whole
                    // point of not needing a passphrase — so this connects
                    // immediately rather than opening a dialog with
                    // nothing in it.
                    self.connecting = Some(ap.ssid.clone());
                    let backend = Arc::clone(&self.backend);
                    Task::perform(
                        async move { backend.connect(&ap, None).await.map_err(LoadError::from) },
                        Message::Connected,
                    )
                }
            }
            // The shell goes there once the module has taken the message.
            Message::OpenDetails | Message::OpenSaved => Task::none(),
            Message::PassphraseChanged(password) => {
                if let Some(join) = &mut self.joining {
                    // Typing again is correcting it: what was said about the
                    // last one is not said about this.
                    join.password = password;
                    join.refused = false;
                    self.couldnt = None;
                }
                Task::none()
            }
            Message::JoinConfirm => {
                let Some(join) = &mut self.joining else {
                    return Task::none();
                };
                // The verb is not pressable until `can_connect`, and a stray
                // message is held to the same rule: nothing that could not be
                // a Wi-Fi password is ever sent.
                if self.connecting.is_some() || !can_connect(&join.password, join.connecting) {
                    return Task::none();
                }
                join.connecting = true;
                join.refused = false;
                self.connecting = Some(join.ap.ssid.clone());
                self.couldnt = None;
                let backend = Arc::clone(&self.backend);
                let ap = join.ap.clone();
                let psk = join.password.clone();
                Task::perform(
                    async move { backend.connect(&ap, Some(&psk)).await.map_err(LoadError::from) },
                    Message::Connected,
                )
            }
            // Cancel, Escape and a press on the dim: the password goes. A
            // connect already running is not stopped — NetworkManager may
            // still finish — so the row says "Connecting…" until it answers.
            Message::JoinCancel => {
                self.joining = None;
                if self.connecting.is_none() {
                    self.couldnt = None;
                }
                Task::none()
            }
            Message::Connected(Ok(())) => {
                self.joining = None;
                self.connecting = None;
                self.couldnt = None;
                self.generation += 1;
                self.refresh_task()
            }
            Message::Connected(Err(e)) => {
                // Said by kind, never by text: a failed join is not
                // something to put the library's sentence in a log for.
                tracing::warn!(kind = ?e.kind, "connecting to a network failed");
                let to = self.connecting.take();
                match (&mut self.joining, to) {
                    // A refused password is about the password: the dialog
                    // stays, the dots stay, and the Password row says so.
                    (Some(join), _) if e.kind == Failure::BadPassword => {
                        join.connecting = false;
                        join.refused = true;
                    }
                    // Any other failure keeps the dialog and what was typed,
                    // and says so inside it.
                    (Some(join), Some(ssid)) => {
                        join.connecting = false;
                        self.couldnt = Some((ssid, e.message));
                    }
                    (Some(join), None) => join.connecting = false,
                    // No dialog (a saved or open network, or one cancelled
                    // while it ran): the row says it, and never blames the
                    // password.
                    (None, Some(ssid)) => self.couldnt = Some((ssid, e.message)),
                    (None, None) => {}
                }
                Task::none()
            }
            Message::ForgetPressed(_) if self.forgetting.is_some() => Task::none(),
            Message::ForgetPressed(id) => {
                self.forgetting = Some(id.clone());
                self.forget_failed = None;
                let backend = Arc::clone(&self.backend);
                let for_result = id.clone();
                Task::perform(
                    async move { backend.forget(&id).await.map_err(LoadError::from) },
                    move |result| Message::Forgotten(for_result.clone(), result),
                )
            }
            Message::Forgotten(id, Ok(())) => {
                self.forgetting = None;
                self.generation += 1;
                // Forgetting a profile takes the connection it made down
                // with it, so the page that was about it has nothing left.
                if let Some(gone) = self.saved.iter().find(|s| s.id == id).map(|s| s.ssid.clone()) {
                    self.saved.retain(|s| s.id != id);
                    let still_saved = self.saved.iter().any(|s| s.ssid == gone);
                    if let Some(status) = &mut self.status {
                        if status.connected_to.as_ref() == Some(&gone) && !still_saved {
                            status.connected_to = None;
                            self.details = None;
                        }
                    }
                }
                self.refresh_task()
            }
            Message::Forgotten(id, Err(e)) => {
                tracing::warn!(kind = ?e.kind, "forgetting a network was refused");
                self.forgetting = None;
                self.forget_failed = Some((id, e.message));
                Task::none()
            }
            // One at a time: a second click while the first is in flight
            // would race it, and the button already says busy.
            Message::WiredConnect(_) | Message::WiredDisconnect(_) if self.wired_busy.is_some() => {
                Task::none()
            }
            Message::WiredConnect(interface) => {
                self.wired_failed = None;
                self.wired_busy = Some(interface.clone());
                self.wired_asked = Some(WiredAction::Connect);
                let backend = Arc::clone(&self.backend);
                Task::perform(
                    async move { backend.wired_connect(&interface).await.map_err(LoadError::from) },
                    Message::WiredChanged,
                )
            }
            Message::WiredDisconnect(interface) => {
                self.wired_failed = None;
                self.wired_busy = Some(interface.clone());
                self.wired_asked = Some(WiredAction::Disconnect);
                let backend = Arc::clone(&self.backend);
                Task::perform(
                    async move { backend.wired_disconnect(&interface).await.map_err(LoadError::from) },
                    Message::WiredChanged,
                )
            }
            Message::WiredChanged(result) => {
                let port = self.wired_busy.take();
                let asked = self.wired_asked.take();
                match result {
                    Ok(()) => self.generation += 1,
                    Err(e) => {
                        tracing::warn!(kind = ?e.kind, "a wired change was refused");
                        if let (Some(port), Some(asked)) = (port, asked) {
                            self.wired_failed = Some((port, asked, e.message));
                        }
                    }
                }
                self.refresh_task()
            }
            // One at a time, as for a wired port.
            Message::WifiDisconnect if self.wifi_busy => Task::none(),
            Message::WifiDisconnect => {
                self.disconnect_failed = None;
                self.wifi_busy = true;
                let backend = Arc::clone(&self.backend);
                Task::perform(
                    async move { backend.disconnect().await.map_err(LoadError::from) },
                    Message::WifiDisconnected,
                )
            }
            Message::WifiDisconnected(result) => {
                self.wifi_busy = false;
                match result {
                    Ok(()) => {
                        self.generation += 1;
                        // Said by the answer, not waited for: the network's
                        // page has nothing left to be about.
                        if let Some(status) = &mut self.status {
                            status.connected_to = None;
                        }
                        self.details = None;
                    }
                    Err(e) => {
                        tracing::warn!(kind = ?e.kind, "disconnecting from Wi-Fi was refused");
                        self.disconnect_failed = Some(e.message);
                    }
                }
                self.refresh_task()
            }
            Message::Highlight(row) => reveal::start(&mut self.highlight, row, Message::OutlineEnded),
            Message::OutlineEnded(at) => {
                reveal::end(&mut self.highlight, at);
                Task::none()
            }
        }
    }

    fn view(&self, scale: FontScale) -> Element<'_, Message> {
        self.network_page(scale, false, Instant::now())
    }

    fn subscription(&self) -> Subscription<Message> {
        // Always: with NetworkManager gone there is no button to try again
        // (Refresh went by design), so the poll is what brings the page back
        // when it returns — one bounded connect attempt per tick.
        iced::time::every(POLL_INTERVAL).map(|_| Message::Refresh)
    }
}

// --- the pages ---------------------------------------------------------------

/// A dim line under a row's label, in the warning colour.
fn warning_hint<'a>(text: &str, scale: FontScale) -> Element<'a, Message> {
    hint_text(text.to_string(), scale).color(theme::warning()).into()
}

/// A row's hint: whatever lines it has, one above the other.
fn stacked<'a>(lines: Vec<Element<'a, Message>>) -> Option<Element<'a, Message>> {
    match lines.len() {
        0 => None,
        1 => lines.into_iter().next(),
        _ => Some(column(lines).spacing(2.0).into()),
    }
}

/// A row that only says something: a label, nothing else.
fn plain_row<'a>(label: &str, scale: FontScale) -> Element<'a, Message> {
    SettingRow::new(label.to_string(), scale).into()
}

/// A whole row that presses, with the row's own hover surface — a network
/// in range, which is a verb and not a page.
fn pressable<'a>(row: Element<'a, Message>, on_press: Message) -> Element<'a, Message> {
    button(row)
        .width(Length::Fill)
        .padding(0)
        .on_press(on_press)
        .style(|_t: &iced::Theme, status| button::Style {
            background: matches!(status, button::Status::Hovered | button::Status::Pressed)
                .then(|| iced::Background::Color(theme::row_tint())),
            text_color: theme::text(),
            ..button::Style::default()
        })
        .into()
}

fn lock_glyph<'a>(scale: FontScale) -> Element<'a, Message> {
    hyprforge_ui::glyph::mark(Mark::Lock, scale.apply(16.0), theme::text_dim())
}

fn bars_glyph<'a>(strength: u8, scale: FontScale) -> Element<'a, Message> {
    hyprforge_ui::glyph::signal(strength, scale.apply(16.0), theme::text(), theme::surface::card_border())
}

/// An empty box as wide as the lock, so an open network's bars stand where
/// a secured one's do.
fn lock_slot<'a>(scale: FontScale) -> Element<'a, Message> {
    iced::widget::Space::new().width(Length::Fixed(scale.apply(16.0))).height(Length::Fixed(scale.apply(16.0))).into()
}

/// A network's Connect, drawn over its row while the pointer is on it: where
/// the mock puts it, left of the lock and the bars — 16 before the lock's box,
/// and the lock, the bars and the chevron's room (each 16 apart) after it.
/// The layer is laid out in the row's own box, so it needs the row's own right
/// padding (4) and nothing else; it draws nothing but the button, and a press
/// anywhere else on the row falls through to the row's own press.
fn connect_layer<'a>(ssid: &Ssid, scale: FontScale) -> Element<'a, Message> {
    let after = scale.apply(16.0 + 16.0 + 16.0 + 16.0 + 32.0);
    container(
        row![
            secondary_button("Connect").on_press(Message::RowClicked(ssid.clone())),
            Space::new().width(Length::Fixed(after)),
        ]
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(Alignment::End)
    .align_y(Alignment::Center)
    .padding(iced::Padding { right: scale.apply(4.0), ..iced::Padding::ZERO })
    .into()
}

impl<B: NetworkBackend + 'static> NetworkModule<B> {
    /// The Network page: "Saved networks" first under the title (a link to a
    /// sub-page sits at the top of its parent — the owner, 2026-12-02), a gap,
    /// then the rows. Nothing is ever drawn under a network's row: joining is a
    /// dialog over the page.
    pub(crate) fn network_page(&self, scale: FontScale, names: bool, now: Instant) -> Element<'_, Message> {
        let mut page = column![].width(Length::Fill);
        let link = self.saved_link(scale);
        let rows = self.network_rows(scale, names, now);
        let linked = link.is_some();
        if let Some(link) = link {
            page = page.push(setting_list(vec![link]));
        }
        if !rows.is_empty() {
            // The gap is between two lists: with no link above, there is
            // nothing to be a gap from.
            let gap = if linked { scale.apply(24.0) } else { 0.0 };
            page = page.push(container(setting_list(rows)).padding(iced::Padding { top: gap, ..iced::Padding::ZERO }));
        }
        page.into()
    }

    /// The rows of the Network page, top to bottom: the ports, the Wi-Fi
    /// switch, the network in use, then what is in range.
    ///
    /// Nothing at all until NetworkManager has answered — a row that
    /// arrived late would push every row below it down under the pointer.
    pub(crate) fn network_rows(&self, scale: FontScale, names: bool, now: Instant) -> Vec<Element<'_, Message>> {
        if self.loading {
            return Vec::new();
        }
        if self.unavailable {
            return vec![plain_row(NOT_RUNNING, scale)];
        }
        if !self.wifi_present && !self.wired_answered {
            // No Wi-Fi, and the ports not heard from: nothing is claimed.
            return Vec::new();
        }
        if !self.wifi_present && self.wired.is_empty() {
            return vec![plain_row(NO_ADAPTER, scale)];
        }
        let mut rows: Vec<Element<'_, Message>> = Vec::new();
        for (i, port) in self.wired.iter().enumerate() {
            rows.push(self.wired_row(i, port, scale, names));
        }
        if !self.wifi_present {
            return rows;
        }
        rows.push(self.radio_row(scale, now));
        if self.status.as_ref().map(|s| s.radio) == Some(RadioState::On) {
            let connected = self.status.as_ref().and_then(|s| s.connected_to.as_ref());
            if let Some(ssid) = connected {
                rows.push(self.connected_row(ssid, scale, names, now));
            }
            let others: Vec<&AccessPoint> = self.access_points.iter().filter(|ap| connected != Some(&ap.ssid)).collect();
            let (shown, hidden) = shown_of(others.len(), FIRST_SHOWN, self.expanded);
            for ap in &others[..shown] {
                rows.push(self.network_row(ap, scale, names, now));
            }
            if hidden > 0 {
                rows.push(show_more_row(hidden, Message::ShowMore, scale));
            }
            // The run's last row, when it has something true to say: still
            // looking and not much found, or an answer after the scan that
            // found nothing. Neither is a suggestion.
            if self.looking && self.access_points.len() < LOOKING_UNTIL {
                rows.push(dim_row("Looking for networks\u{2026}", scale));
            } else if self.no_networks_found() {
                rows.push(dim_row("No networks found", scale));
            }
        }
        rows
    }

    /// "Saved networks": a row that opens the list, while any network is
    /// saved — with Wi-Fi off too, which is when Forget is most wanted.
    fn saved_link(&self, scale: FontScale) -> Option<Element<'_, Message>> {
        if self.loading || self.unavailable || !self.wifi_present || self.saved.is_empty() {
            return None;
        }
        Some(LinkRow::new("Saved networks", Message::OpenSaved, scale).into())
    }

    /// The Wi-Fi switch.
    ///
    /// `RadioState::HardwareOff` gets no switch at all: a rocker switch or
    /// an Fn key is what has to move, and a control that dispatches a
    /// D-Bus call which can't possibly change anything is worse than no
    /// control. It says so instead, and reads "Off".
    fn radio_row(&self, scale: FontScale, now: Instant) -> Element<'_, Message> {
        let radio = self.status.as_ref().map(|s| s.radio);
        let mut row = SettingRow::new("Wi-Fi", scale);
        match radio {
            // A read that failed claims no state: no switch, and not "Off"
            // either — that is a state too, and the last answer is not this one.
            Some(_) if self.status_silent => {}
            Some(RadioState::HardwareOff) => {
                row = row
                    .hint(hint_text("Turned off by a switch or key on this computer", scale))
                    .control(scaled_text("Off", hyprforge_ui::density::VALUE_TEXT_BASE, scale).color(theme::text_dim()));
            }
            Some(state) => {
                debug_assert!(radio_offers_toggle(radio));
                if let Some(asked) = self.radio_refused {
                    row = row.hint(warning_hint(
                        if asked { "Couldn't turn Wi-Fi on" } else { "Couldn't turn Wi-Fi off" },
                        scale,
                    ));
                }
                // While a change runs the switch is drawn where it is going,
                // and cannot be pressed.
                let shown = if self.radio_busy {
                    self.radio_asked.unwrap_or(state == RadioState::On)
                } else {
                    state == RadioState::On
                };
                row = row.control(
                    toggle(shown, scale).on_toggle_maybe((!self.radio_busy).then_some(Message::RadioToggled)),
                );
            }
            None => {}
        }
        reveal::outline(row.into(), self.outlined(Row::Wifi, now))
    }

    /// One Ethernet port: its name, its state in plain words, and the one
    /// verb [`wired_action`] allows it.
    fn wired_row(&self, index: usize, port: &WiredStatus, scale: FontScale, names: bool) -> Element<'_, Message> {
        let busy = self.wired_busy.as_deref() == Some(port.interface.as_str());
        let action: Element<'_, Message> = match wired_action(port.state) {
            Some(WiredAction::Connect) => secondary_button(if busy { "Connecting…" } else { "Connect" })
                .on_press_maybe(
                    self.wired_busy.is_none().then(|| Message::WiredConnect(port.interface.clone())),
                )
                .into(),
            Some(WiredAction::Disconnect) => secondary_button(if busy { "Disconnecting…" } else { "Disconnect" })
                .on_press_maybe(
                    self.wired_busy.is_none().then(|| Message::WiredDisconnect(port.interface.clone())),
                )
                .into(),
            None => row![].into(),
        };
        let failed = self.wired_failed.as_ref().filter(|(interface, _, _)| *interface == port.interface);
        let mut lines: Vec<Element<'_, Message>> = vec![match failed {
            Some((_, WiredAction::Connect, _)) => warning_hint("Couldn't connect", scale),
            Some((_, WiredAction::Disconnect, _)) => warning_hint("Couldn't disconnect", scale),
            None => hint_text(wired_hint(port), scale).into(),
        }];
        if names {
            let mut config = vec![port.interface.clone()];
            config.extend(port.connection.clone());
            config.extend(failed.map(|(_, _, why)| why.clone()));
            lines.push(config_line(config.join(" \u{b7} "), scale).into());
        }
        let mut row = SettingRow::new(wired_name(index), scale).control(action);
        if let Some(hint) = stacked(lines) {
            row = row.hint(hint);
        }
        row.into()
    }

    /// The network in use: a link to its own page, with its lock and
    /// signal. Says "Connected" only while the last read answered.
    fn connected_row(&self, ssid: &Ssid, scale: FontScale, names: bool, now: Instant) -> Element<'_, Message> {
        let ap = self.access_points.iter().find(|ap| &ap.ssid == ssid);
        let mut link = LinkRow::new(ssid.to_display_string(), Message::OpenDetails, scale);
        let mut lines: Vec<Element<'_, Message>> = Vec::new();
        if !self.status_silent {
            lines.push(hint_text("Connected", scale).into());
        }
        if names {
            if let Some(ap) = ap {
                lines.push(config_line(format!("{}, {}, {}%", security_label(ap.security), ap.band(), ap.strength), scale).into());
            }
        }
        if let Some(hint) = stacked(lines) {
            link = link.hint(hint);
        }
        if let Some(ap) = ap {
            link = link.trailing(if is_locked(ap.security) { lock_glyph(scale) } else { lock_slot(scale) });
            link = link.trailing(bars_glyph(ap.strength, scale));
        }
        reveal::outline(link.into(), self.joined_outlined(ssid, now))
    }

    /// A network in range: its name, a lock when it asks for a password,
    /// its signal. The whole row presses — the verb is the press.
    fn network_row<'a>(&'a self, ap: &'a AccessPoint, scale: FontScale, names: bool, now: Instant) -> Element<'a, Message> {
        let joinable = cannot_join(ap.security).is_none();
        let failed = self.couldnt.as_ref().filter(|(ssid, _)| *ssid == ap.ssid);
        let mut lines: Vec<Element<'a, Message>> = Vec::new();
        if let Some(why) = cannot_join(ap.security) {
            lines.push(hint_text(why, scale).into());
        } else if self.connecting.as_ref() == Some(&ap.ssid) {
            lines.push(hint_text("Connecting…", scale).into());
        } else if failed.is_some() {
            lines.push(warning_hint("Couldn't connect", scale));
        }
        if names {
            let mut config = config_of(ap);
            if let Some((_, why)) = failed {
                config = format!("{config} \u{b7} {why}");
            }
            lines.push(config_line(config, scale).into());
        }
        // Lock, then bars 16 apart, then a box as wide as the chevron a
        // linked row ends in: the columns stand where the connected
        // network's do.
        let marks = row![
            row![if is_locked(ap.security) { lock_glyph(scale) } else { lock_slot(scale) }, bars_glyph(ap.strength, scale)]
                .spacing(scale.apply(16.0))
                .align_y(Alignment::Center),
            chevron_space(scale),
        ]
        .align_y(Alignment::Center);
        let mut line = SettingRow::new(ap.ssid.to_display_string(), scale).control(marks);
        if let Some(hint) = stacked(lines) {
            line = line.hint(hint);
        }
        let line: Element<'a, Message> = line.into();
        let row = if joinable {
            let pressed = pressable(line, Message::RowClicked(ap.ssid.clone()));
            // Its verb shows under the pointer — iced buttons take no keyboard
            // focus, so a row reached by keyboard does not show it — and only
            // while a press would be taken: with one network connecting, none
            // can start.
            if self.connecting.is_none() {
                hover(pressed, connect_layer(&ap.ssid, scale))
            } else {
                pressed
            }
        } else {
            line
        };
        reveal::outline(row, self.joined_outlined(&ap.ssid, now))
    }

    /// The network in use, on its own page: Disconnect, its addresses,
    /// Forget. Two lists a gap apart.
    pub(crate) fn details_page(&self, scale: FontScale, names: bool) -> Element<'_, Message> {
        let [first, second] = self.details_rows(scale, names);
        let first_drawn = !first.is_empty();
        let mut page = column![].width(Length::Fill);
        if first_drawn {
            page = page.push(setting_list(first));
        }
        if !second.is_empty() {
            // The gap is between two lists: with nothing above it there is
            // nothing to be a gap from.
            let gap = if first_drawn { scale.apply(24.0) } else { 0.0 };
            page = page.push(container(setting_list(second)).padding(iced::Padding { top: gap, ..iced::Padding::ZERO }));
        }
        page.into()
    }

    /// The network's page as two lists of rows. NetworkManager not running
    /// is one row, as on the Network page. A status read that failed says no
    /// "Connected" and no Disconnect — they would claim a state — and keeps
    /// the addresses and Forget, which are about the network held from the
    /// answer before.
    pub(crate) fn details_rows(&self, scale: FontScale, names: bool) -> [Vec<Element<'_, Message>>; 2] {
        let mut first: Vec<Element<'_, Message>> = Vec::new();
        let mut second: Vec<Element<'_, Message>> = Vec::new();
        if self.loading {
            return [first, second];
        }
        if self.unavailable {
            first.push(plain_row(NOT_RUNNING, scale));
            return [first, second];
        }
        if self.status.as_ref().and_then(|s| s.connected_to.as_ref()).is_none() {
            return [first, second];
        }
        if !self.status_silent {
            let mut connected = SettingRow::new("Connected", scale).control(
                secondary_button(if self.wifi_busy { "Disconnecting…" } else { "Disconnect" })
                    .on_press_maybe((!self.wifi_busy).then_some(Message::WifiDisconnect)),
            );
            if let Some(why) = &self.disconnect_failed {
                let mut lines = vec![warning_hint("Couldn't disconnect", scale)];
                if names {
                    lines.push(config_line(why.clone(), scale).into());
                }
                if let Some(hint) = stacked(lines) {
                    connected = connected.hint(hint);
                }
            }
            first.push(connected.into());
        }

        if self.details_failed {
            second.push(plain_row("Couldn't read this network's addresses", scale));
        } else if let Some(details) = &self.details {
            for (label, value) in detail_facts(details) {
                second.push(
                    SettingRow::new(label, scale)
                        .control(scaled_text(value, hyprforge_ui::density::VALUE_TEXT_BASE, scale).color(theme::text_dim()))
                        .into(),
                );
            }
        }
        if let Some(profile) = self.connected_profile() {
            second.push(self.forget_row("Forget this network", profile, scale, names));
        }
        [first, second]
    }

    /// Forget, on a row: at once, and a refusal said on that row.
    fn forget_row<'a>(&'a self, label: &str, saved: &'a SavedNetwork, scale: FontScale, names: bool) -> Element<'a, Message> {
        let failed = self.forget_failed.as_ref().filter(|(id, _)| *id == saved.id);
        let mut row = SettingRow::new(label.to_string(), scale).control(
            secondary_button("Forget")
                .on_press_maybe(self.forgetting.is_none().then(|| Message::ForgetPressed(saved.id.clone()))),
        );
        if let Some((_, why)) = failed {
            let mut lines = vec![warning_hint("Couldn't forget", scale)];
            if names {
                lines.push(config_line(why.clone(), scale).into());
            }
            if let Some(hint) = stacked(lines) {
                row = row.hint(hint);
            }
        }
        row.into()
    }

    /// Saved networks, on their own page: the one in use first, then by
    /// name. A row opens nothing; its Forget acts at once.
    pub(crate) fn saved_page(&self, scale: FontScale, names: bool) -> Element<'_, Message> {
        let rows = self.saved_rows(scale, names);
        if rows.is_empty() { column![].into() } else { setting_list(rows).into() }
    }

    /// The saved networks as Saved networks lists them: the one in use
    /// first, then by name without regard to case.
    fn saved_in_order(&self) -> Vec<&SavedNetwork> {
        let connected = if self.status_silent { None } else { self.status.as_ref().and_then(|s| s.connected_to.as_ref()) };
        let mut saved: Vec<&SavedNetwork> = self.saved.iter().collect();
        saved.sort_by_key(|s| (Some(&s.ssid) != connected, s.ssid.to_display_string().to_lowercase()));
        saved
    }

    pub(crate) fn saved_rows(&self, scale: FontScale, names: bool) -> Vec<Element<'_, Message>> {
        if self.loading {
            return Vec::new();
        }
        // An empty list under the title would read as "nothing saved".
        if self.unavailable {
            return vec![plain_row(NOT_RUNNING, scale)];
        }
        if !self.wifi_present {
            return vec![plain_row(NO_WIFI, scale)];
        }
        let connected = if self.status_silent { None } else { self.status.as_ref().and_then(|s| s.connected_to.as_ref()) };
        self.saved_in_order()
            .into_iter()
            .map(|network| {
                let failed = self.forget_failed.as_ref().filter(|(id, _)| *id == network.id);
                let mut lines: Vec<Element<'_, Message>> = Vec::new();
                if failed.is_some() {
                    lines.push(warning_hint("Couldn't forget", scale));
                // Only when exactly one profile has the name: with two, which
                // of them is in use cannot be told, and neither says so.
                } else if Some(&network.ssid) == connected && self.is_the_one_in_use(network) {
                    lines.push(hint_text("Connected", scale).into());
                } else if !network.autoconnect {
                    lines.push(hint_text("Doesn't connect on its own", scale).into());
                }
                if names {
                    let why = failed.map(|(_, why)| format!(" \u{b7} {why}")).unwrap_or_default();
                    lines.push(config_line(format!("{}{why}", network.id), scale).into());
                }
                let mut row = SettingRow::new(network.ssid.to_display_string(), scale).control(
                    secondary_button("Forget")
                        .on_press_maybe(self.forgetting.is_none().then(|| Message::ForgetPressed(network.id.clone()))),
                );
                if let Some(hint) = stacked(lines) {
                    row = row.hint(hint);
                }
                row.into()
            })
            .collect()
    }

    /// Whether the join dialog is open. The shell reads this on every key.
    pub(crate) fn dialog_open(&self) -> bool {
        self.joining.is_some()
    }

    /// The dialog for the network being joined, while there is one: "Connect
    /// to NAME", one Password row, Cancel and Connect.
    ///
    /// Connect acts when pressed — it never raises the Apply bar — and can be
    /// pressed once the password could be a Wi-Fi password. A refused password
    /// is said under the field, in NetworkManager's own sentence; any other
    /// failure in one line where the danger sentence would be. The dialog does
    /// not close on a failure, and what was typed stays. The field takes no
    /// `on_submit`: Enter is the shell's, and does the verb only when it can.
    pub(crate) fn dialog(&self, scale: FontScale, names: bool) -> Option<OpenDialog<'_, Message>> {
        let join = self.joining.as_ref()?;
        let name = join.ap.ssid.to_display_string();
        let mut password = SettingRow::new("Password", scale).control(
            text_field("Password", join.password.expose(), ControlWidth::M, scale)
                .id(PASSWORD_ID.clone())
                .secure(true)
                .on_input(|typed| Message::PassphraseChanged(Psk::new(typed))),
        );
        if join.refused {
            password = password.hint(warning_hint(&NetworkError::BadPassphrase.to_string(), scale));
        }
        let mut card = FormDialog::new(format!("Connect to {name}"), Message::JoinCancel).row(password);
        card = if join.connecting {
            card.busy("Connecting…")
        } else {
            card.verb("Connect", can_connect(&join.password, join.connecting).then_some(Message::JoinConfirm))
        };
        // The library's words are the dim config line. `FormDialog` draws its
        // `body` above the error sentence and has no place under it, so with
        // config names shown the line sits above the sentence — see the report
        // to the owner: a place under it needs a library change.
        if let Some((_, why)) = self.couldnt.as_ref().filter(|(ssid, _)| *ssid == join.ap.ssid) {
            card = card.error(format!("Couldn't connect to {name}"));
            if names {
                card = card.body(config_line(why.clone(), scale));
            }
        }
        Some(OpenDialog::new(card))
    }
}

/// A network's band and security, as the dim config line says them:
/// "5 GHz, WPA2".
fn config_of(ap: &AccessPoint) -> String {
    format!("{}, {}", ap.band(), security_label(ap.security))
}

/// A network's security, as its config line says it.
fn security_label(security: Security) -> &'static str {
    match security {
        Security::Open => "open",
        Security::Owe => "enhanced open",
        Security::Wep => "WEP",
        Security::Wpa2Personal => "WPA2",
        Security::Wpa3Personal => "WPA3",
        Security::Enterprise => "802.1X",
    }
}

/// The real backend, connected lazily.
///
/// `NetworkManagerBackend::connect()` is async and fallible (no system
/// bus, no NetworkManager), but `App::new` — like every module's — builds
/// its screens synchronously and hands back a `Task` for anything that
/// has to wait. Wrapping the connection behind [`NetworkBackend`] itself
/// means `NetworkModule` never needs an `Option` for "not connected yet":
/// connecting is just what the first call does, the same way every other
/// bounded D-Bus round trip in this app already works. A machine with no
/// NetworkManager gets exactly one failed connect attempt, cached, and
/// every call after that returns the same [`NetworkError::Unavailable`]
/// without dialing the bus again.
pub struct LazyNetworkManagerBackend {
    /// Only a *successful* connection is cached.
    ///
    /// This held a `OnceCell<Result<..>>` first, which cached the failure
    /// too — and the failure is the one the user is told how to fix.
    /// `NetworkError::Unavailable` says "start it with `systemctl start
    /// NetworkManager`", so opening Settings before the service is up
    /// meant following the app's own instruction and watching the screen
    /// go on saying the same thing until Settings was restarted. The
    /// ten-second refresh was running the whole time and could not help.
    ///
    /// A dead end whose exit is printed on it is worse than one without,
    /// which is what pillar 3 is about.
    inner: tokio::sync::Mutex<Option<Arc<dyn NetworkBackend>>>,
}

impl LazyNetworkManagerBackend {
    pub fn new() -> Self {
        LazyNetworkManagerBackend {
            inner: tokio::sync::Mutex::new(None),
        }
    }

    /// Already connected to `backend`: for the test that asks what this
    /// forwards, which cannot connect to the real NetworkManager.
    #[cfg(test)]
    fn connected_to(backend: Arc<dyn NetworkBackend>) -> Self {
        LazyNetworkManagerBackend { inner: tokio::sync::Mutex::new(Some(backend)) }
    }

    /// The lock is held across the connect so that a burst of calls —
    /// the refresh tick fires status, access points and saved networks
    /// together — opens one bus connection rather than three.
    async fn get(&self) -> Result<Arc<dyn NetworkBackend>, NetworkError> {
        let mut slot = self.inner.lock().await;
        if let Some(backend) = slot.as_ref() {
            return Ok(backend.clone());
        }
        let backend: Arc<dyn NetworkBackend> = Arc::new(hyprforge_network::NetworkManagerBackend::connect().await?);
        *slot = Some(backend.clone());
        Ok(backend)
    }
}

impl Default for LazyNetworkManagerBackend {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl NetworkBackend for LazyNetworkManagerBackend {
    async fn status(&self) -> Result<Status, NetworkError> {
        self.get().await?.status().await
    }

    async fn access_points(&self) -> Result<Vec<AccessPoint>, NetworkError> {
        self.get().await?.access_points().await
    }

    async fn wired(&self) -> Result<Vec<hyprforge_network::WiredStatus>, NetworkError> {
        self.get().await?.wired().await
    }

    async fn wired_connect(&self, interface: &str) -> Result<(), NetworkError> {
        self.get().await?.wired_connect(interface).await
    }

    async fn wired_disconnect(&self, interface: &str) -> Result<(), NetworkError> {
        self.get().await?.wired_disconnect(interface).await
    }

    async fn request_scan(&self) -> Result<(), NetworkError> {
        self.get().await?.request_scan().await
    }

    async fn saved_networks(&self) -> Result<Vec<SavedNetwork>, NetworkError> {
        self.get().await?.saved_networks().await
    }

    async fn connect(&self, ap: &AccessPoint, psk: Option<&Psk>) -> Result<(), NetworkError> {
        self.get().await?.connect(ap, psk).await
    }

    async fn connect_saved(&self, id: &str) -> Result<(), NetworkError> {
        self.get().await?.connect_saved(id).await
    }

    async fn disconnect(&self) -> Result<(), NetworkError> {
        self.get().await?.disconnect().await
    }

    async fn wifi_details(&self) -> Result<Option<ConnectionDetails>, NetworkError> {
        self.get().await?.wifi_details().await
    }

    async fn forget(&self, id: &str) -> Result<(), NetworkError> {
        self.get().await?.forget(id).await
    }

    async fn set_radio(&self, on: bool) -> Result<(), NetworkError> {
        self.get().await?.set_radio(on).await
    }

    async fn last_scan(&self) -> Result<Option<ScanStamp>, NetworkError> {
        self.get().await?.last_scan().await
    }

    async fn wifi_bitrate_kbps(&self) -> Result<Option<u32>, NetworkError> {
        self.get().await?.wifi_bitrate_kbps().await
    }

    async fn connectivity(&self) -> Result<Connectivity, NetworkError> {
        self.get().await?.connectivity().await
    }
}

/// The states the render draws the pages in.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NetworkFixture {
    /// Connected to Home-5G, two others in range, two saved.
    Connected,
    /// The radio is off; a network is saved.
    Off,
    /// A switch or key on the computer turned the radio off.
    HardOff,
    /// NetworkManager is not running.
    NotRunning,
    /// A desktop on a cable: one wired port and no Wi-Fi adapter.
    WiredOnly,
    /// As `Connected`, with the addresses read (for the network's page).
    Details,
    /// As `Connected`, with all three networks saved.
    Saved,
    /// As `Connected`, but Cafe Slytherin is not saved: pressing it asks for
    /// its password.
    Joining,
    /// As `Details`, but the profile is saved twice under one name.
    TwoProfiles,
    /// As `Details`, but the status read did not answer: what was held stays.
    StatusFailed,
    /// NetworkManager answered, and nothing is connected (any more).
    Disconnected,
    /// Every read failed to answer: the last rows would stay, saying nothing.
    NotAnswering,
}

/// The states of the list the render draws while the page is open.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListFixture {
    /// One network in range, nothing in use, and the scan not yet answered.
    Looking,
    /// The first read after the scan came back with nothing in range.
    NothingFound,
    /// Twelve networks in range and none in use: six, then "Show 6 more".
    Many,
}

#[cfg(test)]
impl<B: NetworkBackend + 'static> NetworkModule<B> {
    /// What the offscreen render shows. Invented; nothing here comes from
    /// this machine or reaches a service — the messages are fed straight to
    /// `update`, and the task it returns is dropped.
    pub(crate) fn render_fixture_state(&mut self, fixture: NetworkFixture) {
        let ap = |ssid: &str, bssid: u8, security: Security, strength: u8, frequency_mhz: u32| AccessPoint {
            ssid: Ssid::new(ssid),
            bssid: format!("02:00:00:00:00:{bssid:02x}"),
            strength,
            frequency_mhz,
            security,
        };
        let saved = |ssid: &str, n: u8, autoconnect: bool| SavedNetwork {
            ssid: Ssid::new(ssid),
            id: format!("/org/freedesktop/NetworkManager/Settings/{n}"),
            autoconnect,
        };
        let points = vec![
            ap("Home-5G", 1, Security::Wpa2Personal, 82, 5180),
            ap("voldemort-guest", 2, Security::Open, 55, 2412),
            ap("Cafe Slytherin", 3, Security::Wpa3Personal, 40, 5180),
        ];
        let on = |connected: Option<&str>| Status { radio: RadioState::On, connected_to: connected.map(Ssid::new) };
        let address = |ip: &str, prefix: u8| hyprforge_network::backend::Address { ip: ip.parse().unwrap(), prefix };
        let facts = ConnectionDetails {
            ipv4: hyprforge_network::IpConfig {
                addresses: vec![address("192.0.2.42", 24)],
                gateway: Some("192.0.2.1".parse().unwrap()),
                dns: vec!["192.0.2.1".parse().unwrap()],
            },
            ipv6: hyprforge_network::IpConfig::default(),
        };
        let unavailable = || LoadError::from(NetworkError::Unavailable);
        let loaded = match fixture {
            NetworkFixture::Joining => Loaded {
                status: Ok(on(Some("Home-5G"))),
                access_points: Ok(points),
                saved: Ok(vec![saved("Home-5G", 1, true)]),
                wired: Ok(vec![]),
                details: Ok(None),
                bitrate: Ok(Some(573_500)),
                connectivity: Ok(Connectivity::Full),
                traffic: Traffic::default(),
            },
            NetworkFixture::StatusFailed => Loaded {
                status: Err(LoadError::from(NetworkError::TimedOut(Duration::from_secs(5)))),
                access_points: Ok(points),
                saved: Ok(vec![saved("Home-5G", 1, true), saved("Cafe Slytherin", 2, false)]),
                wired: Ok(vec![]),
                details: Ok(Some(facts)),
                bitrate: Err(LoadError::from(NetworkError::TimedOut(Duration::from_secs(5)))),
                connectivity: Err(LoadError::from(NetworkError::TimedOut(Duration::from_secs(5)))),
                traffic: Traffic::default(),
            },
            NetworkFixture::TwoProfiles => Loaded {
                status: Ok(on(Some("Home-5G"))),
                access_points: Ok(points),
                saved: Ok(vec![saved("Home-5G", 1, true), saved("Home-5G", 4, false), saved("Cafe Slytherin", 2, false)]),
                wired: Ok(vec![]),
                details: Ok(Some(facts)),
                bitrate: Ok(Some(573_500)),
                connectivity: Ok(Connectivity::Full),
                traffic: Traffic::default(),
            },
            NetworkFixture::Connected | NetworkFixture::Details | NetworkFixture::Saved => Loaded {
                status: Ok(on(Some("Home-5G"))),
                access_points: Ok(points),
                saved: Ok(if fixture == NetworkFixture::Saved {
                    vec![saved("Home-5G", 1, true), saved("Cafe Slytherin", 2, false), saved("voldemort-guest", 3, true)]
                } else {
                    vec![saved("Home-5G", 1, true), saved("Cafe Slytherin", 2, false)]
                }),
                wired: Ok(vec![]),
                details: Ok((fixture == NetworkFixture::Details).then_some(facts)),
                bitrate: Ok(Some(573_500)),
                connectivity: Ok(Connectivity::Full),
                traffic: Traffic::default(),
            },
            NetworkFixture::Disconnected => Loaded {
                status: Ok(on(None)),
                access_points: Ok(points),
                saved: Ok(vec![saved("Home-5G", 1, true)]),
                wired: Ok(vec![]),
                details: Ok(None),
                bitrate: Ok(None),
                connectivity: Ok(Connectivity::None),
                traffic: Traffic::default(),
            },
            NetworkFixture::NotAnswering => Loaded {
                status: Err(LoadError::from(NetworkError::TimedOut(Duration::from_secs(5)))),
                access_points: Err(LoadError::from(NetworkError::TimedOut(Duration::from_secs(5)))),
                saved: Err(LoadError::from(NetworkError::TimedOut(Duration::from_secs(5)))),
                wired: Err(LoadError::from(NetworkError::TimedOut(Duration::from_secs(5)))),
                details: Err(LoadError::from(NetworkError::TimedOut(Duration::from_secs(5)))),
                bitrate: Err(LoadError::from(NetworkError::TimedOut(Duration::from_secs(5)))),
                connectivity: Err(LoadError::from(NetworkError::TimedOut(Duration::from_secs(5)))),
                traffic: Traffic::default(),
            },
            NetworkFixture::Off => Loaded {
                status: Ok(Status { radio: RadioState::Off, connected_to: None }),
                access_points: Ok(vec![]),
                saved: Ok(vec![saved("Home-5G", 1, true), saved("Cafe Slytherin", 2, false)]),
                wired: Ok(vec![]),
                details: Ok(None),
                bitrate: Ok(None),
                connectivity: Ok(Connectivity::None),
                traffic: Traffic::default(),
            },
            NetworkFixture::HardOff => Loaded {
                status: Ok(Status { radio: RadioState::HardwareOff, connected_to: None }),
                access_points: Ok(vec![]),
                saved: Ok(vec![saved("Home-5G", 1, true), saved("Cafe Slytherin", 2, false)]),
                wired: Ok(vec![]),
                details: Ok(None),
                bitrate: Ok(None),
                connectivity: Ok(Connectivity::None),
                traffic: Traffic::default(),
            },
            NetworkFixture::NotRunning => Loaded {
                status: Err(unavailable()),
                access_points: Err(unavailable()),
                saved: Err(unavailable()),
                wired: Err(unavailable()),
                details: Err(unavailable()),
                bitrate: Err(unavailable()),
                connectivity: Err(unavailable()),
                traffic: Traffic::default(),
            },
            NetworkFixture::WiredOnly => Loaded {
                status: Err(LoadError::from(NetworkError::NoWifiDevice)),
                access_points: Err(LoadError::from(NetworkError::NoWifiDevice)),
                saved: Ok(vec![]),
                wired: Ok(vec![WiredStatus {
                    interface: "enp3s0".to_string(),
                    state: WiredState::Connected,
                    connection: Some("Wired connection 1".to_string()),
                    speed_mbps: Some(1000),
                }]),
                details: Ok(None),
                bitrate: Err(LoadError::from(NetworkError::NoWifiDevice)),
                connectivity: Ok(Connectivity::Full),
                traffic: Traffic::default(),
            },
        };
        let _ = self.update(Message::Polled(self.generation, Box::new(loaded)));
    }

    /// The join dialog open on Cafe Slytherin with `typed` in its field. The
    /// render and the tests give it a fixed invented string — never a real
    /// password. Fed through `update`; the tasks it returns are dropped, so
    /// nothing reaches NetworkManager.
    pub(crate) fn render_fixture_joining(&mut self, typed: &str) {
        self.render_fixture_state(NetworkFixture::Joining);
        let _ = self.update(Message::RowClicked(Ssid::new("Cafe Slytherin")));
        let _ = self.update(Message::PassphraseChanged(Psk::new(typed)));
    }

    /// Connect pressed on the open dialog, and `answer` came back: nothing
    /// (still running) or a failure.
    pub(crate) fn render_fixture_join_pressed(&mut self, answer: Option<NetworkError>) {
        let _ = self.update(Message::JoinConfirm);
        if let Some(error) = answer {
            let _ = self.update(Message::Connected(Err(LoadError::from(error))));
        }
    }

    /// Whether `ssid`'s row is outlined now: what closing a dialog leaves.
    pub(crate) fn is_joined_outlined(&self, ssid: &Ssid) -> bool {
        self.joined_outlined(ssid, Instant::now())
    }

    /// Whether a join dialog is open and a connect is running in it.
    pub(crate) fn is_joining_and_connecting(&self) -> bool {
        self.joining.as_ref().is_some_and(|j| j.connecting)
    }

    /// Whether this visit has asked for its one scan: for the shell's tests.
    pub(crate) fn scan_was_asked(&self) -> bool {
        self.scan_asked
    }

    /// Whether the Wi-Fi row is outlined now: for the shell's tests.
    pub(crate) fn is_wifi_outlined(&self) -> bool {
        self.outlined(Row::Wifi, Instant::now())
    }

    /// The Network page open (so the scan was asked for) in one of the states
    /// of its list. Fed through `update`; the tasks are dropped, so nothing is
    /// scanned. [`Self::render_fixture_leave`] ends the visit.
    pub(crate) fn render_fixture_list(&mut self, which: ListFixture) {
        let ap = |ssid: &str, n: u8, security: Security, strength: u8| AccessPoint {
            ssid: Ssid::new(ssid),
            bssid: format!("02:00:00:00:01:{n:02x}"),
            strength,
            frequency_mhz: if n.is_multiple_of(2) { 2412 } else { 5180 },
            security,
        };
        let names = [
            "Home-5G",
            "voldemort-guest",
            "Cafe Slytherin",
            "Hogsmeade-Free",
            "Knockturn Guest",
            "Diagon-Alley",
            "Platform 9 3/4",
            "Azkaban-IoT",
            "Gringotts-Vault",
            "Room of Requirement",
            "Hufflepuff-2G",
            "Ravenclaw-Study",
        ];
        let points: Vec<AccessPoint> = match which {
            ListFixture::Looking => vec![ap("Home-5G", 1, Security::Wpa2Personal, 82)],
            ListFixture::NothingFound => vec![],
            ListFixture::Many => names
                .iter()
                .enumerate()
                .map(|(n, name)| {
                    let security = if n % 3 == 1 { Security::Open } else { Security::Wpa2Personal };
                    ap(name, n as u8 + 1, security, 90 - n as u8 * 6)
                })
                .collect(),
        };
        let loaded = Loaded {
            status: Ok(Status { radio: RadioState::On, connected_to: None }),
            access_points: Ok(points),
            saved: Ok(vec![SavedNetwork {
                ssid: Ssid::new("Home-5G"),
                id: "/org/freedesktop/NetworkManager/Settings/1".to_string(),
                autoconnect: true,
            }]),
            wired: Ok(vec![]),
            details: Ok(None),
            bitrate: Ok(None),
            connectivity: Ok(Connectivity::None),
            traffic: Traffic::default(),
        };
        let _ = self.update(Message::Polled(self.generation, Box::new(loaded.clone())));
        let _ = self.update(Message::Viewing(true));
        if which == ListFixture::NothingFound {
            // The adapter said the scan finished, and the list read after it was empty.
            let finished = hyprforge_network::backend::ScanStamp::from_boottime_ms(2_000);
            let _ = self.update(Message::Scanned(self.visit, Some(None), Ok(())));
            let _ = self.update(Message::ScanChecked(self.visit, Instant::now(), Ok(finished)));
            let _ = self.update(Message::ScanPolled(self.visit, self.generation, Box::new(loaded)));
        }
    }

    /// The page left: the next picture is of a fresh visit.
    pub(crate) fn render_fixture_leave(&mut self) {
        let _ = self.update(Message::Viewing(false));
    }

    /// The Network page as the render draws it by default.
    pub(crate) fn render_fixture(&mut self) {
        self.render_fixture_state(NetworkFixture::Connected);
        // Invented counters, never this machine's: 1.2 GB down, 140 MB up.
        self.traffic = Traffic {
            by_interface: HashMap::from([("wlan0".to_string(), (1_288_490_189, 146_800_640))]),
            wifi: Some("wlan0".to_string()),
        };
    }
}

#[cfg(test)]
mod tests {

    /// The counters come from `/sys/class/net`: loopback is never counted,
    /// an interface whose counters will not read is left out rather than
    /// shown as zero, and the Wi-Fi is the one with a `wireless` directory.
    #[test]
    fn the_counters_skip_loopback_and_unreadable_interfaces_and_find_the_wifi() {
        let root = std::env::temp_dir().join(format!("hyprforge-traffic-test-{}", std::process::id()));
        let port = |name: &str, counts: Option<(&str, &str)>, wireless: bool| {
            let dir = root.join(name).join("statistics");
            std::fs::create_dir_all(&dir).unwrap();
            if let Some((down, up)) = counts {
                std::fs::write(dir.join("rx_bytes"), format!("{down}\n")).unwrap();
                std::fs::write(dir.join("tx_bytes"), format!("{up}\n")).unwrap();
            }
            if wireless {
                std::fs::create_dir_all(root.join(name).join("wireless")).unwrap();
            }
        };
        port("lo", Some(("5", "5")), false);
        port("wlan0", Some(("1000", "20")), true);
        port("enp3s0", Some(("not a number", "7")), false);
        port("eth9", None, false);
        let traffic = Traffic::read(&root);
        assert_eq!(traffic.by_interface, HashMap::from([("wlan0".to_string(), (1000, 20))]));
        assert_eq!(traffic.wifi.as_deref(), Some("wlan0"));
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(Traffic::read(&root), Traffic::default(), "no directory is no counters, not a failure");
    }

    /// Internet reachability that NetworkManager could not decide is not
    /// shown, and a failed read is not kept from an earlier one.
    #[test]
    fn an_unknown_or_unreadable_internet_state_is_not_shown() {
        let (mut m, backend) = module();
        *backend.connectivity.lock().unwrap() = Some(Connectivity::Full);
        for message in outputs(m.update(Message::Refresh)) {
            let _ = m.update(message);
        }
        assert_eq!(m.overview().internet, Some(Connectivity::Full));
        *backend.connectivity.lock().unwrap() = Some(Connectivity::Unknown);
        for message in outputs(m.update(Message::Refresh)) {
            let _ = m.update(message);
        }
        assert_eq!(m.overview().internet, None);
    }
    use super::*;
    use crate::modules::testing::outputs;
    use hyprforge_network::backend::mock::MockBackend;

    fn ap(ssid: &str, security: Security, strength: u8) -> AccessPoint {
        AccessPoint {
            ssid: Ssid::new(ssid),
            bssid: "02:00:00:00:00:01".to_string(),
            strength,
            frequency_mhz: 2412,
            security,
        }
    }

    fn loaded(status: Status, points: Vec<AccessPoint>, saved: Vec<SavedNetwork>) -> Loaded {
        Loaded { status: Ok(status), access_points: Ok(points), saved: Ok(saved), wired: Ok(vec![]), details: Ok(None), bitrate: Ok(None), connectivity: Ok(Connectivity::None), traffic: Traffic::default() }
    }

    /// An answer asked under the first generation: the module has not
    /// moved on yet in the tests that use this.
    fn loaded_message(loaded: Loaded) -> Message {
        Message::Polled(0, Box::new(loaded))
    }

    fn status(radio: RadioState, connected_to: Option<&str>) -> Status {
        Status { radio, connected_to: connected_to.map(Ssid::new) }
    }

    fn saved(ssid: &str, id: &str, autoconnect: bool) -> SavedNetwork {
        SavedNetwork { ssid: Ssid::new(ssid), id: id.to_string(), autoconnect }
    }

    fn timed_out() -> LoadError {
        LoadError::from(NetworkError::TimedOut(Duration::from_secs(5)))
    }

    /// Builds a module with a fresh `MockBackend`, returning both — the
    /// backend is kept so a test can inspect what the module actually
    /// called it with (`connect_calls`, `forgotten`, ...), which is the
    /// one thing a synchronous `update()` call can't show by itself.
    fn module() -> (NetworkModule<MockBackend>, Arc<MockBackend>) {
        let backend = Arc::new(MockBackend::new());
        let (module, _task) = NetworkModule::new(Arc::clone(&backend));
        (module, backend)
    }

    fn fixture(which: NetworkFixture) -> NetworkModule<MockBackend> {
        let (mut m, _backend) = module();
        m.render_fixture_state(which);
        m
    }

    fn simulator(element: Element<'_, Message>) -> iced_test::Simulator<'_, Message> {
        iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(900.0, 1400.0), element)
    }

    fn network_page(m: &NetworkModule<MockBackend>, names: bool) -> Element<'_, Message> {
        m.network_page(FontScale::default(), names, Instant::now())
    }

    /// Whether the page says `text` on some row.
    fn says(element: Element<'_, Message>, text: &str) -> bool {
        simulator(element).find(text).is_ok()
    }

    /// What pressing `text` sends.
    fn pressing(element: Element<'_, Message>, text: &str) -> Vec<Message> {
        let mut sim = simulator(element);
        sim.click(text).unwrap_or_else(|_| panic!("a row or button saying {text:?}"));
        sim.into_messages().collect()
    }

    fn port(interface: &str, state: WiredState) -> WiredStatus {
        WiredStatus {
            interface: interface.to_string(),
            state,
            connection: (state == WiredState::Connected).then(|| "Wired connection 1".to_string()),
            speed_mbps: (state == WiredState::Connected).then_some(1000),
        }
    }

    fn loaded_with_wired(wired: Vec<WiredStatus>) -> Loaded {
        Loaded { wired: Ok(wired), ..loaded(status(RadioState::On, None), vec![], vec![]) }
    }

    // --- what the page draws before and instead of the networks ------------

    #[test]
    fn the_network_page_draws_nothing_but_its_title_until_networkmanager_answers() {
        let (m, _backend) = module();
        assert!(m.network_rows(FontScale::default(), true, Instant::now()).is_empty());
        assert!(m.saved_link(FontScale::default()).is_none());
        assert!(!says(network_page(&m, true), "Loading…"), "no placeholder either");
    }

    #[test]
    fn networkmanager_not_running_is_one_plain_row_that_names_no_program_or_command() {
        let m = fixture(NetworkFixture::NotRunning);
        for names in [false, true] {
            assert_eq!(m.network_rows(FontScale::default(), names, Instant::now()).len(), 1);
            assert!(says(network_page(&m, names), NOT_RUNNING));
        }
        for forbidden in ["NetworkManager", "systemctl", "`"] {
            assert!(!NOT_RUNNING.contains(forbidden), "{forbidden:?} in the sentence");
        }
        assert!(m.saved_link(FontScale::default()).is_none(), "nothing else is drawn");
    }

    #[test]
    fn a_machine_without_wifi_shows_its_ethernet_rows_and_no_line_about_wifi() {
        let m = fixture(NetworkFixture::WiredOnly);
        assert!(!m.wifi_present);
        let page = || network_page(&m, false);
        assert!(says(page(), "Ethernet"));
        assert!(says(page(), "Connected, 1 Gb/s"));
        assert!(!says(page(), "Wi-Fi"));
        assert!(!says(page(), NO_ADAPTER));
        assert!(m.saved_link(FontScale::default()).is_none());
        assert!(m.search_entries().is_empty(), "and nothing for the search to offer");
    }

    #[test]
    fn a_machine_with_no_network_adapter_says_so_in_one_row() {
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(Loaded {
            access_points: Err(LoadError::from(NetworkError::NoWifiDevice)),
            ..loaded_with_wired(vec![])
        }));
        assert_eq!(m.network_rows(FontScale::default(), false, Instant::now()).len(), 1);
        assert!(says(network_page(&m, false), NO_ADAPTER));
    }

    #[test]
    fn a_hard_blocked_radio_has_no_switch_and_says_a_switch_or_key_turned_it_off() {
        let mut m = fixture(NetworkFixture::HardOff);
        assert!(says(network_page(&m, false), "Turned off by a switch or key on this computer"));
        assert!(says(network_page(&m, false), "Off"));
        // A stray message cannot send what the page did not offer.
        assert_eq!(m.update(Message::RadioToggled(true)).units(), 0);
        assert!(!m.radio_busy);
    }

    /// The property `radio_row` is built around: a rocker switch or an Fn
    /// key is what has to move, and no control here can do that.
    #[test]
    fn a_hardware_off_radio_does_not_offer_a_working_toggle() {
        assert!(!radio_offers_toggle(Some(RadioState::HardwareOff)));
        assert!(radio_offers_toggle(Some(RadioState::On)));
        assert!(radio_offers_toggle(Some(RadioState::Off)));
    }

    #[test]
    fn wifi_off_shows_the_switch_and_saved_networks_and_nothing_else() {
        let m = fixture(NetworkFixture::Off);
        assert_eq!(m.network_rows(FontScale::default(), false, Instant::now()).len(), 1, "the switch");
        assert!(m.saved_link(FontScale::default()).is_some(), "Saved networks is reachable with Wi-Fi off");
        assert!(!says(network_page(&m, false), "voldemort-guest"));
        assert!(says(network_page(&m, false), "Saved networks"));
    }

    #[test]
    fn a_refused_switch_goes_back_and_says_couldnt_turn_wifi_on() {
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(loaded(status(RadioState::Off, None), vec![], vec![])));
        assert!(m.update(Message::RadioToggled(true)).units() > 0);
        assert!(m.radio_busy);
        let _ = m.update(Message::RadioSet(Err(LoadError::from(NetworkError::Refused("no".to_string())))));
        assert!(!m.radio_busy, "the switch can be pressed again");
        assert_eq!(m.status.as_ref().unwrap().radio, RadioState::Off, "and it is where it was");
        assert!(says(network_page(&m, false), "Couldn't turn Wi-Fi on"));
        // Off the other way, in the other words.
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(loaded(status(RadioState::On, None), vec![], vec![])));
        let _ = m.update(Message::RadioToggled(false));
        let _ = m.update(Message::RadioSet(Err(LoadError::from(NetworkError::Refused("no".to_string())))));
        assert!(says(network_page(&m, false), "Couldn't turn Wi-Fi off"));
        // The next attempt clears it.
        let _ = m.update(Message::RadioToggled(false));
        assert!(!says(network_page(&m, false), "Couldn't turn Wi-Fi off"));
    }

    #[test]
    fn a_second_switch_press_while_one_is_in_flight_does_nothing() {
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(loaded(status(RadioState::On, None), vec![], vec![])));
        assert!(m.update(Message::RadioToggled(false)).units() > 0);
        assert_eq!(m.update(Message::RadioToggled(true)).units(), 0, "the second press was not taken");
        assert_eq!(m.radio_asked, Some(false), "and the first is still what is asked");
    }

    #[test]
    fn a_poll_asked_before_the_switch_moved_cannot_move_it_back() {
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(loaded(status(RadioState::On, None), vec![], vec![])));
        let _ = m.update(Message::RadioToggled(false));
        let _ = m.update(Message::RadioSet(Ok(())));
        assert_eq!(m.status.as_ref().unwrap().radio, RadioState::Off);
        // A poll asked under the old generation answers late, still On.
        let _ = m.update(Message::Polled(0, Box::new(loaded(status(RadioState::On, None), vec![], vec![]))));
        assert_eq!(m.status.as_ref().unwrap().radio, RadioState::Off, "the late answer was dropped");
        // One asked after it is believed.
        let _ = m.update(Message::Polled(m.generation, Box::new(loaded(status(RadioState::On, None), vec![], vec![]))));
        assert_eq!(m.status.as_ref().unwrap().radio, RadioState::On);
    }

    // --- the networks ----------------------------------------------------------

    #[test]
    fn the_connected_network_leads_the_list_as_a_link_to_its_own_page() {
        let m = fixture(NetworkFixture::Connected);
        assert!(says(network_page(&m, false), "Connected"));
        let sent = pressing(network_page(&m, false), "Home-5G");
        assert!(matches!(sent[..], [Message::OpenDetails]));
        assert_eq!(opens(&sent[0]), Some(Page::NetworkDetails));
        assert_eq!(opens(&Message::OpenSaved), Some(Page::SavedNetworks));
        assert_eq!(opens(&Message::Refresh), None);
    }

    #[test]
    fn a_failed_read_keeps_the_rows_and_no_longer_says_connected() {
        let mut m = fixture(NetworkFixture::Connected);
        let _ = m.update(Message::Polled(
            0,
            Box::new(Loaded {
                status: Err(timed_out()),
                access_points: Err(timed_out()),
                ..loaded(status(RadioState::On, None), vec![], vec![])
            }),
        ));
        assert!(m.status_silent);
        // The rows from the last answer stay…
        assert!(says(network_page(&m, false), "Home-5G"));
        assert!(says(network_page(&m, false), "voldemort-guest"));
        // …and nothing claims a state.
        assert!(!says(network_page(&m, false), "Connected"));
        assert!(m.search_entries().is_empty(), "the switch is not drawn, so it is not offered");
        assert_eq!(m.reading(), crate::states::Reading::Silent);
    }

    #[test]
    fn networks_in_range_are_one_row_per_name_with_a_lock_only_when_they_ask_for_a_password() {
        assert!(!is_locked(Security::Open));
        assert!(!is_locked(Security::Owe));
        for secured in [Security::Wep, Security::Wpa2Personal, Security::Wpa3Personal, Security::Enterprise] {
            assert!(is_locked(secured), "{secured:?}");
        }
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(loaded(
            status(RadioState::On, Some("home")),
            vec![
                ap("home", Security::Wpa2Personal, 80),
                ap("cafe", Security::Open, 60),
                ap("cafe", Security::Open, 20),
                ap("neighbour", Security::Wpa2Personal, 30),
            ],
            vec![],
        )));
        // The switch, the network in use, and one row for each other name.
        assert_eq!(m.network_rows(FontScale::default(), false, Instant::now()).len(), 4);
    }

    #[test]
    fn a_press_is_for_the_network_it_names_not_the_row_a_refresh_moved_there() {
        let (mut m, backend) = module();
        let first = vec![ap("alpha", Security::Open, 80), ap("beta", Security::Open, 40)];
        *backend.points.lock().unwrap() = first.clone();
        let _ = m.update(loaded_message(loaded(status(RadioState::On, None), first, vec![])));
        // A refresh puts a stronger network above both: beta is now third.
        let _ = m.update(loaded_message(loaded(
            status(RadioState::On, None),
            vec![ap("gamma", Security::Open, 95), ap("alpha", Security::Open, 80), ap("beta", Security::Open, 40)],
            vec![],
        )));
        let sent = outputs(m.update(Message::RowClicked(Ssid::new("beta"))));
        assert_eq!(sent.len(), 1);
        let calls = backend.connect_calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, Ssid::new("beta"), "the network that was pressed, not the one now at its old place");
    }

    #[test]
    fn work_or_school_and_wep_networks_are_listed_with_no_verb_and_name_no_program() {
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(loaded(
            status(RadioState::On, None),
            vec![ap("corp-wifi", Security::Enterprise, 80), ap("old-router", Security::Wep, 60)],
            vec![],
        )));
        for names in [false, true] {
            assert!(says(network_page(&m, names), "Work or school sign-in isn't supported yet"));
            assert!(says(network_page(&m, names), "Its old kind of security isn't supported"));
        }
        for reason in ["Work or school sign-in isn't supported yet", "Its old kind of security isn't supported"] {
            assert!(!reason.contains("nmcli") && !reason.contains("nmtui"));
        }
        // No press, from the page or from a stray message.
        assert!(simulator(network_page(&m, false)).click("corp-wifi").is_ok(), "the row is there");
        let mut sim = simulator(network_page(&m, false));
        let _ = sim.click("corp-wifi");
        assert_eq!(sim.into_messages().count(), 0, "pressing it sends nothing");
        assert_eq!(m.update(Message::RowClicked(Ssid::new("corp-wifi"))).units(), 0);
        assert_eq!(m.update(Message::RowClicked(Ssid::new("old-router"))).units(), 0);
        assert!(m.joining.is_none());
    }

    /// Reconnecting to your own network is the commonest thing this
    /// screen does, and NetworkManager already holds the secret. Asking
    /// for it again turns a click into a form.
    #[test]
    fn clicking_a_saved_network_rejoins_it_without_asking_for_the_password() {
        let (mut m, backend) = module();
        let _ = m.update(loaded_message(loaded(
            status(RadioState::On, None),
            vec![ap("home", Security::Wpa2Personal, 70)],
            vec![saved("home", "conn-1", true)],
        )));
        *backend.saved.lock().unwrap() = vec![saved("home", "conn-1", true)];
        let sent = outputs(m.update(Message::RowClicked(Ssid::new("home"))));
        assert!(m.joining.is_none(), "a saved network must not open the passphrase dialog");
        assert!(matches!(sent[..], [Message::Connected(Ok(()))]));
        assert_eq!(backend.connect_calls.lock().unwrap().len(), 1, "it asked the backend to rejoin");
    }

    #[test]
    fn an_open_network_connects_without_asking_for_a_passphrase() {
        let (mut m, backend) = module();
        let _ = m.update(loaded_message(loaded(status(RadioState::On, None), vec![ap("cafe", Security::Open, 60)], vec![])));
        let sent = outputs(m.update(Message::RowClicked(Ssid::new("cafe"))));
        assert!(m.joining.is_none(), "an open network is never routed through the join dialog");
        assert!(matches!(sent[..], [Message::Connected(Ok(()))]));
        assert_eq!(backend.connect_calls.lock().unwrap()[0].1, None);
    }

    #[test]
    fn a_failed_connect_says_couldnt_connect_on_its_own_row_until_the_next_attempt() {
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(loaded(status(RadioState::On, None), vec![ap("cafe", Security::Open, 60)], vec![])));
        let _ = m.update(Message::RowClicked(Ssid::new("cafe")));
        assert_eq!(m.update(Message::RowClicked(Ssid::new("cafe"))).units(), 0, "one at a time");
        let _ = m.update(Message::Connected(Err(LoadError::from(NetworkError::Refused("no".to_string())))));
        assert!(says(network_page(&m, false), "Couldn't connect"));
        let _ = m.update(Message::RowClicked(Ssid::new("cafe")));
        assert!(!says(network_page(&m, false), "Couldn't connect"));
    }

    #[test]
    fn the_ethernet_hint_is_its_state_and_speed_in_plain_words() {
        for (mbps, said) in [(1000, "1 Gb/s"), (2500, "2.5 Gb/s"), (100, "100 Mb/s")] {
            assert_eq!(speed_label(mbps), said);
            let connected = WiredStatus { speed_mbps: Some(mbps), ..port("enp3s0", WiredState::Connected) };
            assert_eq!(wired_hint(&connected), format!("Connected, {said}"));
        }
        let no_speed = WiredStatus { speed_mbps: None, ..port("enp3s0", WiredState::Connected) };
        assert_eq!(wired_hint(&no_speed), "Connected");
        assert_eq!(wired_hint(&port("enp3s0", WiredState::Connecting)), "Connecting…");
        assert_eq!(wired_hint(&port("enp3s0", WiredState::CableUnplugged)), "Cable unplugged");
        assert_eq!(wired_hint(&port("enp3s0", WiredState::Disconnected)), "Plugged in, not connected");
    }

    #[test]
    fn a_second_ethernet_port_is_called_ethernet_2_in_networkmanagers_order() {
        assert_eq!(wired_name(0), "Ethernet");
        assert_eq!(wired_name(1), "Ethernet 2");
        assert_eq!(wired_name(2), "Ethernet 3");
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(loaded_with_wired(vec![
            port("enp3s0", WiredState::Connected),
            port("enp4s0", WiredState::Disconnected),
        ])));
        assert!(says(network_page(&m, false), "Ethernet 2"));
        assert!(says(network_page(&m, false), "Plugged in, not connected"));
    }

    /// No button for an unplugged port — no click plugs a cable in — and
    /// none for one already connecting, so a second request can't race
    /// the first.
    #[test]
    fn only_a_port_something_can_be_done_about_gets_a_button() {
        assert_eq!(wired_action(WiredState::Connected), Some(WiredAction::Disconnect));
        assert_eq!(wired_action(WiredState::Disconnected), Some(WiredAction::Connect));
        assert_eq!(wired_action(WiredState::CableUnplugged), None);
        assert_eq!(wired_action(WiredState::Connecting), None);
    }

    #[test]
    fn program_and_interface_names_appear_only_while_config_names_are_shown() {
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(Loaded {
            ..loaded_with_wired(vec![port("enp3s0", WiredState::Connected)])
        }));
        let config = "enp3s0 \u{b7} Wired connection 1";
        assert!(!says(network_page(&m, false), config));
        assert!(says(network_page(&m, true), config));
        // The same for a network's band and security.
        let m = fixture(NetworkFixture::Connected);
        assert!(!says(network_page(&m, false), "2.4 GHz, open"));
        assert!(says(network_page(&m, true), "2.4 GHz, open"));
        // The network in use says its security, band and signal; the others band and security.
        assert!(says(network_page(&m, true), "WPA2, 5 GHz, 82%"));
        assert!(says(network_page(&m, true), "5 GHz, WPA3"));
        // And never the program, on the page itself.
        assert!(!says(network_page(&m, true), "NetworkManager"));
    }

    #[test]
    fn a_failed_wired_change_says_why_on_its_own_port_and_frees_the_buttons() {
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(loaded_with_wired(vec![port("enp3s0", WiredState::Disconnected)])));
        let _ = m.update(Message::WiredConnect("enp3s0".to_string()));
        let _ = m.update(Message::WiredChanged(Err(LoadError::from(NetworkError::Refused("The cable is unplugged.".to_string())))));
        assert!(m.wired_busy.is_none());
        assert!(says(network_page(&m, false), "Couldn't connect"));
        assert!(!says(network_page(&m, false), "The cable is unplugged."), "the library's words are for the config line");
        assert!(
            says(network_page(&m, true), "enp3s0 \u{b7} The cable is unplugged."),
            "the library's words are on the config line while names are shown"
        );
    }

    #[test]
    fn a_second_wired_click_while_one_is_in_flight_does_nothing() {
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(loaded_with_wired(vec![
            port("enp3s0", WiredState::Disconnected),
            port("enp4s0", WiredState::Connected),
        ])));
        let _ = m.update(Message::WiredConnect("enp3s0".to_string()));
        assert_eq!(m.wired_busy.as_deref(), Some("enp3s0"));
        assert_eq!(m.update(Message::WiredDisconnect("enp4s0".to_string())).units(), 0);
        assert_eq!(m.wired_busy.as_deref(), Some("enp3s0"), "the second click was not taken");
    }

    #[test]
    fn the_network_page_has_no_scan_refresh_or_show_in_tray() {
        let (m, _backend) = module();
        assert!(m.header_actions(FontScale::default()).is_none(), "no buttons beside the title");
        let m = fixture(NetworkFixture::Connected);
        for gone in ["Scan", "Scanning…", "Refresh", "Show in tray", "Tray"] {
            assert!(!says(network_page(&m, true), gone), "{gone:?} is still on the page");
        }
    }

    #[test]
    fn network_never_raises_the_apply_bar() {
        let mut m = fixture(NetworkFixture::Connected);
        assert!(m.pending().is_none());
        let _ = m.update(Message::RowClicked(Ssid::new("Cafe Slytherin")));
        let _ = m.update(Message::RadioToggled(false));
        assert!(m.pending().is_none(), "no verb here is a draft");
    }

    // --- the network in use ------------------------------------------------------

    fn full_details() -> ConnectionDetails {
        let mut m = module().0;
        m.render_fixture_state(NetworkFixture::Details);
        m.details.take().unwrap()
    }

    #[test]
    fn the_wifi_card_lists_address_router_and_dns_in_plain_words() {
        let labels: Vec<&str> = detail_facts(&full_details()).into_iter().map(|(l, _)| l).collect();
        assert_eq!(labels, ["IP address", "Router", "DNS"], "and no row for a family that is not there");
    }

    #[test]
    fn a_link_local_only_ipv6_is_not_an_ipv6_address_row() {
        let mut details = full_details();
        details.ipv6.addresses = vec![hyprforge_network::backend::Address { ip: "fe80::1".parse().unwrap(), prefix: 64 }];
        assert!(detail_facts(&details).iter().all(|(label, _)| *label != "IPv6 address"));
    }

    #[test]
    fn the_four_facts_become_one_row_when_the_addresses_cannot_be_read() {
        let mut m = fixture(NetworkFixture::Details);
        fn page(m: &NetworkModule<MockBackend>) -> Element<'_, Message> {
            m.details_page(FontScale::default(), false)
        }
        assert!(says(page(&m), "IP address"));
        let failed = Loaded {
            details: Err(LoadError::from(NetworkError::Refused("No addresses.".to_string()))),
            ..loaded(status(RadioState::On, Some("Home-5G")), vec![], vec![saved("Home-5G", "conn-1", true)])
        };
        let _ = m.update(Message::Polled(0, Box::new(failed)));
        assert!(says(page(&m), "Couldn't read this network's addresses"));
        assert!(!says(page(&m), "IP address"));
        assert!(!says(page(&m), "No addresses."), "the library's words stay off the page");
        assert!(says(page(&m), "Disconnect"), "and the rest of the page is still there");
    }

    #[test]
    fn disconnecting_on_the_networks_page_acts_at_once_and_goes_back_once_it_is_done() {
        let (mut m, backend) = module();
        *backend.status.lock().unwrap() = Some(status(RadioState::On, Some("home")));
        let _ = m.update(loaded_message(loaded(status(RadioState::On, Some("home")), vec![ap("home", Security::Wpa2Personal, 70)], vec![])));
        assert!(!m.subject_gone());
        let sent = pressing(m.details_page(FontScale::default(), false), "Disconnect");
        assert!(matches!(sent[..], [Message::WifiDisconnect]), "one press, one request");
        let sent = outputs(m.update(Message::WifiDisconnect));
        assert!(matches!(sent[..], [Message::WifiDisconnected(Ok(()))]));
        assert!(m.wifi_busy);
        assert!(says(m.details_page(FontScale::default(), false), "Disconnecting…"));
        assert_eq!(m.update(Message::WifiDisconnect).units(), 0, "a second press waits for it");
        let [answer] = <[Message; 1]>::try_from(sent).unwrap();
        let _ = outputs(m.update(answer));
        assert!(m.subject_gone(), "the answer is what sends the shell back");
        assert_eq!(backend.status.lock().unwrap().as_ref().unwrap().connected_to, None);
    }

    #[test]
    fn a_failed_disconnect_says_so_on_its_own_row_and_frees_the_button() {
        let mut m = fixture(NetworkFixture::Details);
        let _ = m.update(Message::WifiDisconnect);
        let _ = m.update(Message::WifiDisconnected(Err(LoadError::from(NetworkError::Refused("The adapter is busy.".to_string())))));
        assert!(!m.wifi_busy);
        assert!(says(m.details_page(FontScale::default(), false), "Couldn't disconnect"));
        assert!(!m.subject_gone(), "it is still connected");
    }

    #[test]
    fn a_network_that_disconnects_elsewhere_takes_its_page_back_to_network() {
        let mut m = fixture(NetworkFixture::Details);
        assert!(!m.subject_gone());
        let _ = m.update(Message::Polled(0, Box::new(loaded(status(RadioState::On, None), vec![], vec![]))));
        assert!(m.subject_gone(), "an answer said it is not connected");
    }

    #[test]
    fn a_failed_read_never_sends_the_networks_page_back() {
        let mut m = fixture(NetworkFixture::Details);
        let _ = m.update(Message::Polled(0, Box::new(Loaded { status: Err(timed_out()), ..loaded(status(RadioState::On, None), vec![], vec![]) })));
        assert!(!m.subject_gone());
        let _ = m.update(Message::Polled(0, Box::new(Loaded {
            status: Err(LoadError::from(NetworkError::Unavailable)),
            ..loaded(status(RadioState::On, None), vec![], vec![])
        })));
        assert!(!m.subject_gone(), "nor is NetworkManager going away");
    }

    #[test]
    fn forgetting_on_the_networks_page_acts_at_once_and_goes_back() {
        let (mut m, backend) = module();
        *backend.saved.lock().unwrap() = vec![saved("home", "conn-1", true)];
        let _ = m.update(loaded_message(loaded(
            status(RadioState::On, Some("home")),
            vec![ap("home", Security::Wpa2Personal, 70)],
            vec![saved("home", "conn-1", true)],
        )));
        let sent = pressing(m.details_page(FontScale::default(), false), "Forget");
        assert!(matches!(&sent[..], [Message::ForgetPressed(id)] if id == "conn-1"));
        let sent = outputs(m.update(sent.into_iter().next().unwrap()));
        assert_eq!(*backend.forgotten.lock().unwrap(), ["conn-1"]);
        assert_eq!(m.update(Message::ForgetPressed("conn-1".to_string())).units(), 0, "one at a time");
        let [answer] = <[Message; 1]>::try_from(sent).unwrap();
        let _ = outputs(m.update(answer));
        assert!(m.subject_gone(), "forgotten, there is nothing it is connected to");
        assert!(m.saved.is_empty());
        assert!(m.saved_gone());
    }

    /// A failed forget must not silently vanish the network either — the
    /// user needs to know it's still there and why.
    #[test]
    fn a_failed_forget_leaves_the_saved_network_in_place_and_says_so_on_its_row() {
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(loaded(status(RadioState::On, None), vec![], vec![saved("home", "conn-1", true)])));
        let _ = m.update(Message::ForgetPressed("conn-1".to_string()));
        let _ = m.update(Message::Forgotten("conn-1".to_string(), Err(LoadError::from(NetworkError::Refused("busy".to_string())))));
        assert_eq!(m.saved.len(), 1, "still there");
        assert!(m.forgetting.is_none());
        assert!(says(m.saved_page(FontScale::default(), false), "Couldn't forget"));
        assert!(!says(m.saved_page(FontScale::default(), false), "busy"));
    }

    // --- saved networks ----------------------------------------------------------

    #[test]
    fn saved_networks_lists_the_one_in_use_first_then_by_name_and_is_reachable_with_wifi_off() {
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(loaded(
            status(RadioState::On, Some("Zed")),
            vec![],
            vec![saved("beta", "b", true), saved("Zed", "z", true), saved("Alpha", "a", true)],
        )));
        let order: Vec<String> = m.saved_in_order().iter().map(|s| s.ssid.to_display_string()).collect();
        assert_eq!(order, ["Zed", "Alpha", "beta"], "in use first, then by name without regard to case");
        let m = fixture(NetworkFixture::Off);
        assert!(m.saved_link(FontScale::default()).is_some());
        assert_eq!(pressing(network_page(&m, false), "Saved networks").len(), 1);
    }

    #[test]
    fn a_saved_network_that_does_not_connect_on_its_own_says_so() {
        let m = fixture(NetworkFixture::Saved);
        let page = || m.saved_page(FontScale::default(), false);
        assert!(says(page(), "Doesn't connect on its own"));
        assert!(says(page(), "Connected"), "the one in use says so");
        assert_eq!(m.saved_rows(FontScale::default(), false).len(), 3);
        // No row opens a page: Forget is the only press.
        assert!(matches!(&pressing(page(), "Cafe Slytherin")[..], []));
    }

    #[test]
    fn with_nothing_saved_there_is_no_saved_networks_row() {
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(loaded(status(RadioState::On, None), vec![], vec![])));
        assert!(m.saved_link(FontScale::default()).is_none());
        assert!(!says(network_page(&m, false), "Saved networks"));
    }

    #[test]
    fn forgetting_a_saved_network_removes_it_from_the_list_at_once() {
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(loaded(status(RadioState::On, None), vec![], vec![saved("home", "conn-1", true)])));
        assert_eq!(m.saved.len(), 1);
        let _ = m.update(Message::Forgotten("conn-1".to_string(), Ok(())));
        assert!(m.saved.is_empty());
    }

    // --- search ------------------------------------------------------------------

    #[test]
    fn the_wifi_switch_is_found_by_search_and_outlined_when_opened() {
        let mut m = fixture(NetworkFixture::Connected);
        let entries = m.search_entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].label, "Wi-Fi");
        assert_eq!(entries[0].shown.as_deref(), Some("On"));
        assert!(!m.outlined(Row::Wifi, Instant::now()));
        for message in entries[0].reveal.clone() {
            let _ = m.update(message);
        }
        assert!(m.outlined(Row::Wifi, Instant::now()), "the row wears the outline");
        // No row, no entry: with the adapter gone there is nothing to find.
        let m = fixture(NetworkFixture::WiredOnly);
        assert!(m.search_entries().is_empty());
        let m = fixture(NetworkFixture::Off);
        assert_eq!(m.search_entries()[0].shown.as_deref(), Some("Off"));
    }

    // --- everything it reads and says ----------------------------------------------

    /// Home says what the network is now. A later load that failed (it
    /// timed out) leaves the module holding the load before — a stale name
    /// — and Home says nothing rather than that.
    #[test]
    fn a_failed_load_does_not_leave_the_last_network_name_on_home() {
        use crate::states::Reading;
        let (mut m, _backend) = module();
        assert_eq!(m.reading(), Reading::Pending);
        let _ = m.update(loaded_message(loaded(status(RadioState::On, Some("Home-5G")), vec![], vec![])));
        let named = |m: &NetworkModule<MockBackend>| match m.reading() {
            Reading::Ready(n) => n.wifi.and_then(|w| w.connected_to),
            _ => None,
        };
        assert_eq!(named(&m).as_deref(), Some("Home-5G"));
        let failed = Loaded { status: Err(timed_out()), ..loaded(status(RadioState::On, None), vec![], vec![]) };
        let _ = m.update(loaded_message(failed));
        assert_eq!(m.reading(), Reading::Silent, "the row stays and says nothing");
        // A load that works again says it again.
        let _ = m.update(loaded_message(loaded(status(RadioState::On, Some("Home-5G")), vec![], vec![])));
        assert_eq!(named(&m).as_deref(), Some("Home-5G"));
    }

    /// A desktop on a cable is a kind of machine, not a failure.
    #[test]
    fn a_machine_with_no_wifi_adapter_is_a_state_not_a_warning() {
        let m = fixture(NetworkFixture::WiredOnly);
        assert!(!m.wifi_present);
        assert!(!m.unavailable);
        assert!(!m.status_silent);
    }

    /// Whichever call notices NetworkManager is gone wins — the wired one
    /// included — so an outage never renders as "no wired ports".
    #[test]
    fn networkmanager_going_away_mid_refresh_is_noticed_by_every_read() {
        for broken in 0..5 {
            let (mut m, _backend) = module();
            let gone = || LoadError::from(NetworkError::Unavailable);
            let mut l = loaded(status(RadioState::On, None), vec![], vec![]);
            match broken {
                0 => l.status = Err(gone()),
                1 => l.access_points = Err(gone()),
                2 => l.saved = Err(gone()),
                3 => l.wired = Err(gone()),
                _ => l.details = Err(gone()),
            }
            let _ = m.update(loaded_message(l));
            assert!(m.unavailable, "read {broken} noticed");
            assert!(m.access_points.is_empty(), "no networks to show while the daemon is gone");
        }
    }

    /// A typed passphrase falls under the same rule as the lock screen's:
    /// never a log, never a panic message, never a debug dump.
    #[test]
    fn a_typed_passphrase_never_reaches_a_debug_rendering_of_its_message() {
        let secret = "correct-horse-battery";
        let message = Message::PassphraseChanged(Psk::new(secret));
        let rendered = format!("{message:?}");
        assert!(!rendered.contains(secret), "the passphrase reached a Debug rendering of Message: {rendered}");
        assert!(rendered.contains("chars"), "expected a redacted count, got {rendered}");
    }

    // --- joining, in a dialog -------------------------------------------------------

    /// A fixed, invented password for every test that types one. Twenty-one
    /// characters, unlike any word the page says.
    const SECRET: &str = "zq7-ximulet-kwyd-9v3j";

    /// The module with the dialog open on Cafe Slytherin and SECRET typed.
    fn joining() -> (NetworkModule<MockBackend>, Arc<MockBackend>) {
        let (mut m, backend) = module();
        m.render_fixture_joining(SECRET);
        assert!(m.dialog_open());
        (m, backend)
    }

    /// Whether any four characters in a row of `secret` appear in `text`.
    fn leaks(text: &str, secret: &str) -> bool {
        secret.as_bytes().windows(4).any(|w| text.contains(std::str::from_utf8(w).unwrap()))
    }

    fn dialog_card(m: &NetworkModule<MockBackend>, names: bool) -> Element<'_, Message> {
        m.dialog(FontScale::default(), names).expect("a dialog is open").card.view(1100.0, FontScale::default())
    }

    fn dialog_says(m: &NetworkModule<MockBackend>, text: &str) -> bool {
        says(dialog_card(m, false), text)
    }

    #[test]
    fn pressing_a_secured_network_opens_a_dialog_titled_connect_to_its_name() {
        let (mut m, _backend) = module();
        m.render_fixture_state(NetworkFixture::Joining);
        assert!(!m.dialog_open() && m.dialog(FontScale::default(), false).is_none());
        let _ = m.update(Message::RowClicked(Ssid::new("Cafe Slytherin")));
        assert!(m.dialog_open());
        for text in ["Connect to Cafe Slytherin", "Password", "Cancel", "Connect"] {
            assert!(dialog_says(&m, text), "{text:?}");
        }
        assert!(!dialog_says(&m, "Connecting…"));
    }

    #[test]
    fn the_network_list_never_grows_rows_under_a_network() {
        let (mut m, _backend) = module();
        m.render_fixture_state(NetworkFixture::Joining);
        let rows = |m: &NetworkModule<MockBackend>| m.network_rows(FontScale::default(), false, Instant::now()).len();
        let before = rows(&m);
        let _ = m.update(Message::RowClicked(Ssid::new("Cafe Slytherin")));
        assert_eq!(rows(&m), before, "the list is the list, with or without the dialog");
        assert!(!says(network_page(&m, false), "Password"), "and nothing of the form is on the page");
    }

    #[test]
    fn opening_the_dialog_asks_for_the_password_field_to_take_focus() {
        let (mut m, _backend) = module();
        m.render_fixture_state(NetworkFixture::Joining);
        let task = m.update(Message::RowClicked(Ssid::new("Cafe Slytherin")));
        assert!(task.units() > 0, "a widget operation is asked for");
        assert!(outputs(task).is_empty(), "and it is only that: nothing is sent to the backend or back");
        // A saved network opens nothing and asks for no focus: it connects.
        let (mut m, backend) = module();
        m.render_fixture_state(NetworkFixture::Connected);
        *backend.saved.lock().unwrap() = vec![saved("Cafe Slytherin", "/org/freedesktop/NetworkManager/Settings/2", false)];
        let sent = outputs(m.update(Message::RowClicked(Ssid::new("Cafe Slytherin"))));
        assert!(!m.dialog_open());
        assert!(matches!(sent[..], [Message::Connected(Ok(()))]));
    }

    #[test]
    fn connect_cannot_be_pressed_until_the_password_could_be_a_wifi_password() {
        for (typed, ok) in [
            ("", false),
            ("short", false),
            ("1234567", false),
            ("12345678", true),
            (&"p".repeat(63), true),
            (&"p".repeat(64), false),
            (&"a1".repeat(32), true),
        ] {
            assert_eq!(can_connect(&Psk::new(typed.to_string()), false), ok, "{} characters", typed.len());
        }
        assert!(!can_connect(&Psk::new(SECRET.to_string()), true), "and not while one is running");
        let (mut m, _backend) = joining();
        assert!(m.dialog(FontScale::default(), false).unwrap().card.confirm_message().is_some());
        let _ = m.update(Message::PassphraseChanged(Psk::new("short".to_string())));
        assert!(m.dialog(FontScale::default(), false).unwrap().card.confirm_message().is_none(), "drawn, not pressable");
    }

    #[test]
    fn a_password_too_short_for_wifi_is_never_sent() {
        let (mut m, backend) = joining();
        let _ = m.update(Message::PassphraseChanged(Psk::new("short".to_string())));
        let sent = outputs(m.update(Message::JoinConfirm));
        assert!(sent.is_empty(), "nothing was asked");
        assert!(backend.connect_calls.lock().unwrap().is_empty(), "the backend must never see a password the page knows is wrong");
        assert!(m.dialog_open() && !m.is_joining_and_connecting());
    }

    #[test]
    fn enter_connects_and_escape_or_the_dim_layer_closes_the_dialog_without_asking() {
        let (m, _backend) = joining();
        let open = m.dialog(FontScale::default(), false).unwrap();
        assert!(matches!(open.card.confirm_message(), Some(Message::JoinConfirm)), "Enter is Connect");
        assert!(matches!(open.card.cancel_message(), Message::JoinCancel), "the dim layer is Cancel");
        assert!(matches!(open.escape, Message::JoinCancel), "and so is Escape");
        let (mut m, _backend) = joining();
        let _ = m.update(Message::JoinCancel);
        assert!(!m.dialog_open(), "with a password typed, one press and it is gone");
    }

    #[test]
    fn typing_in_the_field_sends_the_text_of_the_press_into_the_password() {
        let (mut m, _backend) = module();
        m.render_fixture_state(NetworkFixture::Joining);
        let _ = m.update(Message::RowClicked(Ssid::new("Cafe Slytherin")));
        let mut sim = simulator(dialog_card(&m, false));
        let y = crate::modules::testing::row_y(&mut sim, "Password");
        crate::modules::testing::press_at(&mut sim, iced::Point::new(480.0, y));
        let _ = sim.typewrite("Ab3$efgh");
        let sent: Vec<Message> = sim.into_messages().collect();
        assert!(!sent.is_empty() && sent.iter().all(|m| matches!(m, Message::PassphraseChanged(_))), "{sent:?}");
        for message in sent {
            let _ = m.update(message);
        }
        assert_eq!(m.joining.as_ref().unwrap().password.expose(), "Ab3$efgh", "capitals and symbols arrive as typed");
    }

    #[test]
    fn a_wrong_password_keeps_the_dialog_open_with_what_was_typed_and_says_so_in_networkmanagers_words() {
        let (mut m, _backend) = joining();
        let sentence = NetworkError::BadPassphrase.to_string();
        let _ = m.update(Message::JoinConfirm);
        assert!(dialog_says(&m, "Connecting…"));
        let _ = m.update(Message::Connected(Err(LoadError::from(NetworkError::BadPassphrase))));
        assert!(m.dialog_open(), "it stays");
        assert_eq!(m.joining.as_ref().unwrap().password.expose(), SECRET, "with the dots kept");
        assert!(dialog_says(&m, &sentence));
        assert_eq!(sentence, "The password for this network wasn't accepted.");
        assert!(!dialog_says(&m, "Couldn't connect to Cafe Slytherin"), "it blames the password, not the connection");
        assert!(m.dialog(FontScale::default(), false).unwrap().card.confirm_message().is_some(), "Connect can be pressed again");
        assert_eq!(m.status.as_ref().and_then(|s| s.connected_to.as_ref()), Some(&Ssid::new("Home-5G")), "nothing claims a new connection");
        // Typing again is correcting it.
        let _ = m.update(Message::PassphraseChanged(Psk::new(format!("{SECRET}x"))));
        assert!(!dialog_says(&m, &sentence));
    }

    #[test]
    fn any_other_failure_keeps_the_dialog_open_and_says_couldnt_connect_to_that_network() {
        let (mut m, _backend) = joining();
        let timed = NetworkError::TimedOut(Duration::from_secs(5));
        let library = timed.to_string();
        let _ = m.update(Message::JoinConfirm);
        let _ = m.update(Message::Connected(Err(LoadError::from(timed))));
        assert!(m.dialog_open());
        assert_eq!(m.joining.as_ref().unwrap().password.expose(), SECRET, "what was typed stays");
        assert!(dialog_says(&m, "Couldn't connect to Cafe Slytherin"));
        assert!(!dialog_says(&m, &NetworkError::BadPassphrase.to_string()));
        assert!(!dialog_says(&m, &library), "the library's words are not on the dialog…");
        assert!(says(dialog_card(&m, true), &library), "…except on the dim line while config names are shown");
    }

    #[test]
    fn a_saved_network_that_cannot_be_reached_says_couldnt_connect_on_its_row_and_never_blames_the_password() {
        let (mut m, _backend) = module();
        m.render_fixture_state(NetworkFixture::Connected);
        let _ = m.update(Message::RowClicked(Ssid::new("Cafe Slytherin")));
        assert!(!m.dialog_open());
        let _ = m.update(Message::Connected(Err(LoadError::from(NetworkError::BadPassphrase))));
        assert!(!m.dialog_open(), "no dialog for a saved network");
        assert!(says(network_page(&m, false), "Couldn't connect"));
        assert!(!says(network_page(&m, false), &NetworkError::BadPassphrase.to_string()));
    }

    #[test]
    fn while_a_network_connects_its_row_says_connecting_and_no_other_press_starts_another() {
        let (mut m, _backend) = module();
        m.render_fixture_state(NetworkFixture::Connected);
        assert!(m.update(Message::RowClicked(Ssid::new("voldemort-guest"))).units() > 0);
        assert!(says(network_page(&m, false), "Connecting…"));
        assert_eq!(m.update(Message::RowClicked(Ssid::new("Cafe Slytherin"))).units(), 0, "one at a time");
        let _ = m.update(Message::Connected(Ok(())));
        assert!(!says(network_page(&m, false), "Connecting…"));
    }

    #[test]
    fn cancel_while_connecting_closes_the_dialog_and_the_row_says_connecting_until_the_answer() {
        let (mut m, _backend) = joining();
        let _ = m.update(Message::JoinConfirm);
        assert!(m.is_joining_and_connecting());
        let _ = m.update(Message::JoinCancel);
        assert!(!m.dialog_open(), "closed, and the password with it");
        assert!(says(network_page(&m, false), "Connecting…"), "NetworkManager may still finish");
        assert_eq!(m.update(Message::RowClicked(Ssid::new("voldemort-guest"))).units(), 0);
        let _ = m.update(Message::Connected(Err(LoadError::from(NetworkError::BadPassphrase))));
        assert!(says(network_page(&m, false), "Couldn't connect"), "a failure now lands on the row");
        assert!(!says(network_page(&m, false), &NetworkError::BadPassphrase.to_string()));
    }

    #[test]
    fn the_password_is_dropped_on_cancel_escape_the_dim_success_leaving_the_page_wifi_going_off_and_the_service_going_away() {
        type Close = (&'static str, fn(&mut NetworkModule<MockBackend>));
        let closings: [Close; 7] = [
            ("cancel, escape and the dim", |m| {
                let _ = m.update(Message::JoinCancel);
            }),
            ("success", |m| {
                let _ = m.update(Message::JoinConfirm);
                let _ = m.update(Message::Connected(Ok(())));
            }),
            ("leaving the page", |m| {
                let _ = m.update(Message::Viewing(false));
            }),
            ("Wi-Fi switched off here", |m| {
                let _ = m.update(Message::RadioToggled(false));
                let _ = m.update(Message::RadioSet(Ok(())));
            }),
            ("Wi-Fi turned off elsewhere", |m| {
                let generation = m.generation;
                let _ = m.update(Message::Polled(generation, Box::new(loaded(status(RadioState::Off, None), vec![], vec![]))));
            }),
            ("NetworkManager going away", |m| {
                let generation = m.generation;
                let gone = || LoadError::from(NetworkError::Unavailable);
                let _ = m.update(Message::Polled(generation, Box::new(Loaded { status: Err(gone()), ..loaded(status(RadioState::On, None), vec![], vec![]) })));
            }),
            ("the radio being hard blocked", |m| {
                let generation = m.generation;
                let _ = m.update(Message::Polled(generation, Box::new(loaded(status(RadioState::HardwareOff, None), vec![], vec![]))));
            }),
        ];
        for (how, close) in closings {
            let (mut m, _backend) = joining();
            close(&mut m);
            assert!(m.joining.is_none(), "{how}: the form is gone");
            assert!(!m.dialog_open(), "{how}");
            assert!(!leaks(&format!("{m:?}"), SECRET), "{how}: nothing of it is left in the module");
        }
    }

    #[test]
    fn the_password_reaches_the_backend_unchanged_and_only_through_connect() {
        let (mut m, backend) = joining();
        let sent = outputs(m.update(Message::JoinConfirm));
        let calls = backend.connect_calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, Ssid::new("Cafe Slytherin"));
        assert_eq!(calls[0].1.as_deref(), Some(SECRET), "exactly what was typed");
        assert!(matches!(sent[..], [Message::Connected(Ok(()))]));
        assert!(!leaks(&format!("{sent:?}"), SECRET), "and nothing it sent back carries it");
        assert!(!leaks(&format!("{:?}", m.update(Message::Refresh).units()), SECRET));
    }

    #[test]
    fn a_debug_dump_of_the_network_page_while_a_password_is_typed_shows_a_count_and_nothing_else() {
        assert_eq!(SECRET.len(), 21);
        let (mut m, _backend) = joining();
        let dump = format!("{m:?}");
        assert!(dump.contains("<21 chars>"), "{dump}");
        assert!(!leaks(&dump, SECRET), "the module: {dump}");
        assert!(dump.contains("Cafe Slytherin"), "the network is there to be seen");
        let form = format!("{:?}", m.joining.as_ref().unwrap());
        assert!(form.contains("<21 chars>") && !leaks(&form, SECRET), "the form: {form}");
        let card = format!("{:?}", m.dialog(FontScale::default(), true).unwrap().card);
        assert!(!leaks(&card, SECRET), "the dialog: {card}");
        let typed = format!("{:?}", Message::PassphraseChanged(Psk::new(SECRET.to_string())));
        assert!(typed.contains("<21 chars>") && !leaks(&typed, SECRET), "the message: {typed}");
        // While it runs, and after a refusal, still.
        let _ = m.update(Message::JoinConfirm);
        assert!(!leaks(&format!("{m:?}"), SECRET));
        let _ = m.update(Message::Connected(Err(LoadError::from(NetworkError::BadPassphrase))));
        assert!(!leaks(&format!("{m:?}"), SECRET));
    }

    #[test]
    fn joining_never_raises_the_apply_bar() {
        let (mut m, _backend) = joining();
        assert!(m.pending().is_none());
        let _ = m.update(Message::JoinConfirm);
        assert!(m.pending().is_none());
        let _ = m.update(Message::Connected(Err(LoadError::from(NetworkError::BadPassphrase))));
        assert!(m.pending().is_none());
    }

    #[test]
    fn the_network_details_page_leaves_no_gap_above_a_list_with_nothing_over_it() {
        // The connected network held by a failed status read, with no
        // Disconnect row: the facts are first, and nothing is above them.
        let m = fixture(NetworkFixture::Details);
        let [first, second] = m.details_rows(FontScale::default(), false);
        assert!(!first.is_empty() && !second.is_empty());
        let mut m = fixture(NetworkFixture::Details);
        m.render_fixture_state(NetworkFixture::StatusFailed);
        let [first, second] = m.details_rows(FontScale::default(), false);
        assert!(first.is_empty() && !second.is_empty());
        let page = m.details_page(FontScale::default(), false);
        let mut sim = simulator(page);
        let y = crate::modules::testing::row_y(&mut sim, "IP address");
        let with_first = {
            let m = fixture(NetworkFixture::Details);
            let mut sim = simulator(m.details_page(FontScale::default(), false));
            crate::modules::testing::row_y(&mut sim, "IP address")
        };
        assert!(y < with_first - 60.0, "the facts start higher without a Connected row and its gap: {y} against {with_first}");
    }

    #[test]
    fn leaving_the_page_drops_what_was_typed() {
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(loaded(status(RadioState::On, None), vec![ap("home", Security::Wpa2Personal, 70)], vec![])));
        let _ = m.update(Message::Viewing(true));
        let _ = m.update(Message::RowClicked(Ssid::new("home")));
        let _ = m.update(Message::PassphraseChanged(Psk::new("a-plausible-passphrase".to_string())));
        assert!(m.joining.is_some());
        let _ = m.update(Message::Viewing(false));
        assert!(m.joining.is_none());
        assert!(m.update(Message::Viewing(true)).units() > 0, "and coming back reads the networks again");
        assert_eq!(m.update(Message::Viewing(true)).units(), 0, "but being told twice does not");
    }

    /// Every state the page can be in has to build without panicking.
    #[test]
    fn the_pages_build_in_every_state() {
        for which in [
            NetworkFixture::Connected,
            NetworkFixture::Off,
            NetworkFixture::HardOff,
            NetworkFixture::NotRunning,
            NetworkFixture::WiredOnly,
            NetworkFixture::Details,
            NetworkFixture::Saved,
            NetworkFixture::TwoProfiles,
            NetworkFixture::StatusFailed,
            NetworkFixture::Disconnected,
            NetworkFixture::NotAnswering,
        ] {
            let m = fixture(which);
            for names in [false, true] {
                let _ = m.network_page(FontScale::default(), names, Instant::now());
                let _ = m.details_page(FontScale::default(), names);
                let _ = m.saved_page(FontScale::default(), names);
            }
        }
        let (m, _backend) = module();
        let _ = m.view(FontScale::default());
    }


    // --- what the sub-pages say when the answer is not there --------------------

    #[test]
    fn saved_networks_says_the_service_isnt_running_instead_of_an_empty_list() {
        let m = fixture(NetworkFixture::NotRunning);
        assert_eq!(m.saved_rows(FontScale::default(), false).len(), 1);
        assert!(says(m.saved_page(FontScale::default(), false), NOT_RUNNING));
        // Before anything has answered, nothing is said at all.
        let (m, _backend) = module();
        assert!(m.saved_rows(FontScale::default(), false).is_empty());
    }

    #[test]
    fn the_networks_page_says_the_service_isnt_running_instead_of_going_blank() {
        let m = fixture(NetworkFixture::NotRunning);
        assert!(says(m.details_page(FontScale::default(), false), NOT_RUNNING));
    }

    #[test]
    fn saved_networks_on_a_machine_with_no_wifi_says_there_is_no_wifi_even_with_a_cable_port() {
        let m = fixture(NetworkFixture::WiredOnly);
        assert!(!m.wired.is_empty(), "this machine has a cable port");
        assert!(says(m.saved_page(FontScale::default(), false), NO_WIFI));
        assert!(!says(m.saved_page(FontScale::default(), false), NO_ADAPTER), "which would be untrue");
    }

    #[test]
    fn after_a_failed_status_read_the_networks_page_keeps_its_addresses_and_forget_and_drops_only_connected() {
        let mut m = fixture(NetworkFixture::Details);
        fn page(m: &NetworkModule<MockBackend>) -> Element<'_, Message> {
            m.details_page(FontScale::default(), false)
        }
        assert!(says(page(&m), "Connected") && says(page(&m), "Disconnect"));
        m.render_fixture_state(NetworkFixture::StatusFailed);
        assert!(m.status_silent);
        assert!(!says(page(&m), "Connected"), "nothing claims a state");
        assert!(!says(page(&m), "Disconnect"));
        assert!(says(page(&m), "IP address"), "the addresses stay");
        assert!(says(page(&m), "192.0.2.42"));
        assert!(says(page(&m), "Forget this network"), "and so does Forget");
        // A failed read of the addresses is said, in the same place.
        let _ = m.update(Message::Polled(
            0,
            Box::new(Loaded {
                details: Err(timed_out()),
                status: Err(timed_out()),
                ..loaded(status(RadioState::On, None), vec![], vec![saved("Home-5G", "a", true)])
            }),
        ));
        assert!(says(page(&m), "Couldn't read this network's addresses"));
        assert!(says(page(&m), "Forget this network"));
    }

    #[test]
    fn a_failed_first_saved_read_does_not_send_saved_networks_back() {
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(Loaded { saved: Err(timed_out()), ..loaded(status(RadioState::On, None), vec![], vec![]) }));
        assert!(!m.saved_gone(), "a list that never answered is not an empty one");
        let _ = m.update(loaded_message(loaded(status(RadioState::On, None), vec![], vec![])));
        assert!(m.saved_gone(), "an answer that says nothing is saved is");
        // NetworkManager going away forgets what had answered.
        let _ = m.update(loaded_message(Loaded {
            saved: Err(LoadError::from(NetworkError::Unavailable)),
            ..loaded(status(RadioState::On, None), vec![], vec![])
        }));
        assert!(!m.saved_gone());
    }

    #[test]
    fn subject_gone_needs_an_answer_that_says_so() {
        let (mut m, _backend) = module();
        assert!(!m.subject_gone(), "nothing has answered");
        let _ = m.update(loaded_message(loaded(status(RadioState::On, None), vec![], vec![])));
        assert!(m.subject_gone());
        m.status_silent = true;
        assert!(!m.subject_gone(), "a status read that failed says nothing");
        m.status_silent = false;
        m.unavailable = true;
        assert!(!m.subject_gone(), "nor does the service being away");
        m.unavailable = false;
        m.loading = true;
        assert!(!m.subject_gone());
    }

    // --- what a read that did not answer is never shown as -----------------------

    #[test]
    fn a_failed_first_wired_read_is_not_shown_as_no_network_adapter() {
        let (mut m, _backend) = module();
        let no_wifi = || LoadError::from(NetworkError::NoWifiDevice);
        let _ = m.update(loaded_message(Loaded {
            access_points: Err(no_wifi()),
            wired: Err(timed_out()),
            ..loaded(status(RadioState::On, None), vec![], vec![])
        }));
        assert!(m.network_rows(FontScale::default(), false, Instant::now()).is_empty(), "nothing is claimed");
        assert_eq!(m.reading(), crate::states::Reading::Silent, "Home says nothing either");
        // Heard from, and empty: that is no adapter.
        let _ = m.update(loaded_message(Loaded { access_points: Err(no_wifi()), ..loaded_with_wired(vec![]) }));
        assert!(says(network_page(&m, false), NO_ADAPTER));
    }

    #[test]
    fn with_two_saved_networks_of_one_name_forget_this_network_is_not_drawn() {
        let m = fixture(NetworkFixture::TwoProfiles);
        let page = || m.details_page(FontScale::default(), false);
        assert!(!says(page(), "Forget this network"), "which profile is in use cannot be told");
        assert!(says(page(), "IP address"), "the rest of the page is there");
        assert_eq!(m.saved_rows(FontScale::default(), false).len(), 3, "Saved networks offers a Forget for each");
        let single = fixture(NetworkFixture::Details);
        assert!(says(single.details_page(FontScale::default(), false), "Forget this network"));
    }

    #[test]
    fn two_saved_profiles_of_one_name_do_not_both_say_connected() {
        let m = fixture(NetworkFixture::TwoProfiles);
        assert!(!says(m.saved_page(FontScale::default(), false), "Connected"));
        let m = fixture(NetworkFixture::Saved);
        assert!(says(m.saved_page(FontScale::default(), false), "Connected"), "exactly one: it says so");
    }

    #[test]
    fn a_later_poll_that_answers_brings_the_rows_back_after_not_running() {
        let mut m = fixture(NetworkFixture::NotRunning);
        assert!(says(network_page(&m, false), NOT_RUNNING));
        assert_eq!(m.subscription().units(), 1, "the poll keeps running, since there is no Refresh to press");
        let generation = m.generation;
        let _ = m.update(Message::Polled(
            generation,
            Box::new(loaded(status(RadioState::On, None), vec![ap("cafe", Security::Open, 60)], vec![])),
        ));
        assert!(!says(network_page(&m, false), NOT_RUNNING));
        assert!(says(network_page(&m, false), "cafe"));
        assert!(says(network_page(&m, false), "Wi-Fi"));
    }

    #[test]
    fn a_failed_read_after_a_hard_block_says_neither_off_nor_turned_off_by_a_switch() {
        let mut m = fixture(NetworkFixture::HardOff);
        assert!(says(network_page(&m, false), "Turned off by a switch or key on this computer"));
        m.render_fixture_state(NetworkFixture::NotAnswering);
        assert!(m.status_silent);
        assert!(!says(network_page(&m, false), "Turned off by a switch or key on this computer"));
        assert!(!says(network_page(&m, false), "Off"));
        assert!(says(network_page(&m, false), "Wi-Fi"), "the row stays");
    }

    // --- the real backend's wrapper ------------------------------------------------

    /// The lazy wrapper is what the app runs on, and a trait method it does
    /// not forward falls through to the trait's default — a refusal — which
    /// for a real machine is the only answer it would ever give. Every
    /// method this page uses must reach what is behind it.
    #[tokio::test]
    async fn the_lazy_networkmanager_backend_forwards_every_method_the_page_uses() {
        let behind = Arc::new(MockBackend::new());
        *behind.status.lock().unwrap() = Some(status(RadioState::Off, Some("home")));
        *behind.points.lock().unwrap() = vec![ap("home", Security::Open, 50)];
        *behind.saved.lock().unwrap() = vec![saved("home", "conn-1", true)];
        *behind.wired.lock().unwrap() = vec![port("enp3s0", WiredState::Disconnected)];
        *behind.details.lock().unwrap() = Some(full_details());
        let lazy = LazyNetworkManagerBackend::connected_to(behind.clone());

        assert_eq!(lazy.status().await.unwrap(), status(RadioState::Off, Some("home")));
        assert_eq!(lazy.access_points().await.unwrap().len(), 1);
        assert_eq!(lazy.saved_networks().await.unwrap().len(), 1);
        assert_eq!(lazy.wired().await.unwrap().len(), 1);
        assert!(lazy.wifi_details().await.unwrap().is_some(), "the default would have refused");
        assert_eq!(lazy.last_scan().await.unwrap(), None, "the default would have refused");
        lazy.request_scan().await.unwrap();
        assert_eq!(*behind.scans.lock().unwrap(), 1);
        assert!(lazy.last_scan().await.unwrap().is_some(), "and it reads what the scan moved");
        lazy.wired_connect("enp3s0").await.unwrap();
        assert_eq!(behind.wired.lock().unwrap()[0].state, WiredState::Connected);
        lazy.wired_disconnect("enp3s0").await.unwrap();
        assert_eq!(behind.wired.lock().unwrap()[0].state, WiredState::Disconnected);
        lazy.connect(&ap("home", Security::Open, 50), None).await.unwrap();
        lazy.connect_saved("conn-1").await.unwrap();
        assert_eq!(behind.connect_calls.lock().unwrap().len(), 2);
        lazy.disconnect().await.unwrap();
        assert_eq!(behind.status.lock().unwrap().as_ref().unwrap().connected_to, None);
        lazy.forget("conn-1").await.unwrap();
        assert_eq!(*behind.forgotten.lock().unwrap(), ["conn-1"]);
        lazy.set_radio(true).await.unwrap();
        assert_eq!(behind.status.lock().unwrap().as_ref().unwrap().radio, RadioState::On);
    }

    // --- tasks run against the mock ---------------------------------------------------

    #[test]
    fn disconnecting_from_wifi_asks_the_backend_and_a_refresh_follows() {
        let (mut m, backend) = module();
        *backend.status.lock().unwrap() = Some(status(RadioState::On, Some("home")));
        let sent = outputs(m.update(Message::WifiDisconnect));
        assert_eq!(sent.len(), 1, "one answer to the one request");
        assert!(matches!(sent[0], Message::WifiDisconnected(Ok(()))), "the backend did it");
        assert_eq!(
            backend.status.lock().unwrap().as_ref().unwrap().connected_to,
            None,
            "and the backend, not just the page, is disconnected"
        );
        let [answer] = <[Message; 1]>::try_from(sent).expect("one message");
        let after = outputs(m.update(answer));
        assert!(!m.wifi_busy, "the button is free again");
        assert_eq!(after.len(), 1, "one refresh follows");
        let Message::Polled(asked, loaded) = &after[0] else { panic!("the refresh is a poll") };
        assert_eq!(*asked, m.generation, "asked under the generation that includes the disconnect");
        assert_eq!(loaded.status.as_ref().unwrap().connected_to, None, "and it reads the disconnected state");
    }

    #[test]
    fn connecting_a_wired_port_asks_for_that_port_and_a_refresh_follows() {
        let (mut m, backend) = module();
        *backend.wired.lock().unwrap() =
            vec![port("enp3s0", WiredState::Disconnected), port("enp4s0", WiredState::Disconnected)];
        let sent = outputs(m.update(Message::WiredConnect("enp4s0".to_string())));
        assert!(matches!(sent[..], [Message::WiredChanged(Ok(()))]));
        {
            let wired = backend.wired.lock().unwrap();
            assert_eq!(wired[0].state, WiredState::Disconnected, "the other port was left alone");
            assert_eq!(wired[1].state, WiredState::Connected, "the one named was connected");
        }
        let [answer] = <[Message; 1]>::try_from(sent).expect("one message");
        let after = outputs(m.update(answer));
        assert!(m.wired_busy.is_none());
        let Some(Message::Polled(_, loaded)) = after.first() else { panic!("a refresh follows") };
        let ports = loaded.wired.as_ref().expect("the ports read");
        assert_eq!(ports[1].state, WiredState::Connected, "and it reads what was done");
    }
    // --- the list: looking, not found, show more, connect under the pointer ------

    /// A module that is on the page with Wi-Fi on and `points` in range,
    /// as if the first read had answered.
    fn viewing_with(points: Vec<AccessPoint>) -> (NetworkModule<MockBackend>, Arc<MockBackend>) {
        let (mut m, backend) = module();
        let _ = m.update(loaded_message(loaded(status(RadioState::On, None), points, vec![])));
        let _ = m.update(Message::Viewing(true));
        (m, backend)
    }

    const LOOKING: &str = "Looking for networks\u{2026}";

    fn stamp(ms: i64) -> Option<ScanStamp> {
        ScanStamp::from_boottime_ms(ms)
    }

    /// The scan was taken with no scan ever finished before it, and the adapter
    /// then said one had: from here a list read is the scan's.
    fn scan_finished(m: &mut NetworkModule<MockBackend>) {
        let _ = m.update(Message::Scanned(m.visit, Some(None), Ok(())));
        let _ = m.update(Message::ScanChecked(m.visit, Instant::now(), Ok(stamp(1_000))));
    }

    #[test]
    fn opening_the_network_page_asks_for_one_scan_and_staying_asks_for_no_more() {
        let (mut m, backend) = module();
        let opened = outputs(m.update(Message::Viewing(true)));
        assert_eq!(*backend.scans.lock().unwrap(), 1, "one scan, asked on opening");
        assert!(opened.iter().any(|message| matches!(message, Message::Scanned(_, _, Ok(())))));
        // Told again, polled again, switched on again: still the one.
        assert_eq!(m.update(Message::Viewing(true)).units(), 0);
        let _ = outputs(m.update(Message::Refresh));
        let _ = outputs(m.update(loaded_message(loaded(status(RadioState::On, None), vec![], vec![]))));
        assert_eq!(*backend.scans.lock().unwrap(), 1, "staying, and being polled, ask for no more");
        // Leaving and coming back is a new visit, with a scan of its own.
        let _ = m.update(Message::Viewing(false));
        let _ = outputs(m.update(Message::Viewing(true)));
        assert_eq!(*backend.scans.lock().unwrap(), 2);
    }

    #[test]
    fn no_scan_is_asked_while_wifi_is_known_to_be_off_and_one_is_when_it_comes_on() {
        let (mut m, backend) = module();
        let _ = m.update(loaded_message(loaded(status(RadioState::Off, None), vec![], vec![])));
        let _ = outputs(m.update(Message::Viewing(true)));
        assert_eq!(*backend.scans.lock().unwrap(), 0, "nothing to scan with the radio off");
        assert!(!m.looking);
        // Switched on from this page: the visit's one scan is asked then.
        let _ = m.update(Message::RadioToggled(true));
        let _ = outputs(m.update(Message::RadioSet(Ok(()))));
        assert_eq!(*backend.scans.lock().unwrap(), 1);
    }

    #[test]
    fn a_refused_scan_changes_nothing_on_screen() {
        let (mut m, _backend) = viewing_with(vec![ap("home", Security::Wpa2Personal, 70)]);
        assert!(m.looking, "asked for, and still to be taken");
        let drawn = |m: &NetworkModule<MockBackend>| {
            (says(network_page(m, true), LOOKING), m.network_rows(FontScale::default(), true, Instant::now()).len())
        };
        assert_eq!(drawn(&m), (true, 3), "the switch, the network, and looking");
        let _ = m.update(Message::Scanned(m.visit, None, Err(LoadError::from(NetworkError::Refused("too soon".to_string())))));
        assert!(!m.looking, "nothing is being waited for");
        assert!(!m.scan_answered, "and nothing is claimed about what was found");
        assert_eq!(drawn(&m), (false, 2), "the page reads as if no scan had been asked");
        assert!(!says(network_page(&m, true), "too soon"), "the refusal's words are nowhere on it");
        // Nor does a list that answered empty, after a scan that was refused,
        // claim that nothing was found: the answer is not the scan's.
        let (mut m, _backend) = viewing_with(vec![]);
        let _ = m.update(Message::Scanned(m.visit, None, Err(LoadError::from(NetworkError::Refused("too soon".to_string())))));
        let _ = m.update(Message::Polled(m.generation, Box::new(loaded(status(RadioState::On, None), vec![], vec![]))));
        assert!(!says(network_page(&m, true), "No networks found") && !says(network_page(&m, true), LOOKING));
    }

    #[test]
    fn looking_for_networks_shows_until_the_first_answer_after_the_scan_and_never_after() {
        let (mut m, _backend) = viewing_with(vec![ap("home", Security::Wpa2Personal, 70)]);
        let looking = |m: &NetworkModule<MockBackend>| says(network_page(m, false), LOOKING);
        let one = || loaded(status(RadioState::On, None), vec![ap("home", Security::Wpa2Personal, 70)], vec![]);
        assert!(looking(&m), "from the request");
        // A poll that is not the scan's does not end it.
        let _ = m.update(Message::Polled(m.generation, Box::new(one())));
        assert!(looking(&m), "an ordinary poll is not the answer after the scan");
        scan_finished(&mut m);
        assert!(!looking(&m), "the adapter saying the scan finished ends it");
        // And a later poll does not bring it back.
        let _ = m.update(Message::Polled(m.generation, Box::new(loaded(status(RadioState::On, None), vec![], vec![]))));
        assert!(!looking(&m));
        // With a screenful listed there is nothing to wait for, whatever the scan is doing.
        let (m, _backend) = viewing_with((0..3).map(|n| ap(&format!("net-{n}"), Security::Open, 50)).collect());
        assert!(m.looking && !says(network_page(&m, false), LOOKING));
    }

    #[test]
    fn a_scan_answered_for_an_earlier_visit_does_not_end_this_visits_looking() {
        let (mut m, _backend) = viewing_with(vec![]);
        let old = m.visit;
        let _ = m.update(Message::Viewing(false));
        let _ = m.update(Message::Viewing(true));
        assert!(m.looking && m.visit != old);
        let _ = m.update(Message::Scanned(old, None, Err(LoadError::from(NetworkError::Refused("late".to_string())))));
        let _ = m.update(Message::ScanChecked(old, Instant::now(), Ok(stamp(9_000))));
        let _ = m.update(Message::ScanPolled(old, m.generation, Box::new(loaded(status(RadioState::On, None), vec![], vec![]))));
        assert!(m.looking && !m.scan_answered, "an answer for the visit before is not about this one");
    }

    #[test]
    fn a_list_read_asked_before_a_verb_finished_claims_nothing() {
        let (mut m, _backend) = viewing_with(vec![]);
        scan_finished(&mut m);
        let asked = m.generation;
        let _ = m.update(Message::WifiDisconnected(Ok(())));
        assert_ne!(asked, m.generation);
        let _ = m.update(Message::ScanPolled(m.visit, asked, Box::new(loaded(status(RadioState::On, None), vec![], vec![]))));
        assert!(!m.no_networks_found(), "a read nobody believes does not say none were found");
    }

    #[test]
    fn no_networks_found_is_one_dim_row_with_no_suggestion() {
        let (mut m, _backend) = viewing_with(vec![]);
        fn page(m: &NetworkModule<MockBackend>) -> Element<'_, Message> {
            network_page(m, true)
        }
        assert!(!says(page(&m), "No networks found"), "not before the scan has answered");
        scan_finished(&mut m);
        assert!(!says(page(&m), "No networks found"), "nor before the list has been read after it");
        let _ = m.update(Message::ScanPolled(m.visit, m.generation, Box::new(loaded(status(RadioState::On, None), vec![], vec![]))));
        assert!(says(page(&m), "No networks found"));
        assert!(!says(page(&m), LOOKING));
        // One row, with nothing pressable in it, and nothing said to do about it.
        assert_eq!(m.network_rows(FontScale::default(), false, Instant::now()).len(), 2, "the switch and that row");
        let mut sim = simulator(page(&m));
        let _ = sim.click("No networks found");
        assert_eq!(sim.into_messages().count(), 0);
        for advice in ["Try", "Move", "Scan", "Refresh", "check"] {
            assert!(!says(page(&m), advice), "{advice:?}");
        }
        // A list that did not read is not an empty one.
        let (mut m, _backend) = viewing_with(vec![]);
        scan_finished(&mut m);
        let _ = m.update(Message::ScanPolled(
            m.visit,
            m.generation,
            Box::new(Loaded { access_points: Err(timed_out()), ..loaded(status(RadioState::On, None), vec![], vec![]) }),
        ));
        assert!(!says(page(&m), "No networks found"));
        // A status read that failed is a state nobody can vouch for.
        let (mut m, _backend) = viewing_with(vec![]);
        scan_finished(&mut m);
        let _ = m.update(Message::ScanPolled(
            m.visit,
            m.generation,
            Box::new(Loaded { status: Err(timed_out()), ..loaded(status(RadioState::On, None), vec![], vec![]) }),
        ));
        assert!(m.status_silent && !says(page(&m), "No networks found"));
        // Nor is it said beside a network in use.
        let (mut m, _backend) = viewing_with(vec![]);
        scan_finished(&mut m);
        let _ = m.update(Message::ScanPolled(m.visit, m.generation, Box::new(loaded(status(RadioState::On, Some("home")), vec![], vec![]))));
        assert!(!says(page(&m), "No networks found"));
    }

    #[test]
    fn an_empty_list_without_an_advanced_last_scan_never_says_no_networks_found_at_any_time() {
        let (mut m, _backend) = viewing_with(vec![]);
        let started = m.scan_started.expect("the scan was asked for");
        let _ = m.update(Message::Scanned(m.visit, Some(stamp(5_000)), Ok(())));
        let empty = || loaded(status(RadioState::On, None), vec![], vec![]);
        // Checked again and again: the stamp has not moved past the one read before.
        for secs in [1, 5, 10, 19] {
            let task = m.update(Message::ScanChecked(m.visit, started + Duration::from_secs(secs), Ok(stamp(5_000))));
            assert!(task.units() > 0, "checked again at {secs}s");
            let _ = m.update(Message::Polled(m.generation, Box::new(empty())));
            let _ = m.update(Message::ScanPolled(m.visit, m.generation, Box::new(empty())));
            assert!(m.looking && !says(network_page(&m, false), "No networks found"), "{secs}s");
        }
        // Past the bound: "Looking…" goes, and still nothing is claimed.
        let task = m.update(Message::ScanChecked(m.visit, started + Duration::from_secs(21), Ok(stamp(5_000))));
        assert_eq!(task.units(), 0, "no more checks");
        let _ = m.update(Message::ScanPolled(m.visit, m.generation, Box::new(empty())));
        assert!(!m.looking && !says(network_page(&m, false), "No networks found") && !says(network_page(&m, false), LOOKING));
    }

    #[test]
    fn a_scan_that_finished_before_the_visit_does_not_count_and_one_after_the_baseline_does() {
        let (mut m, _backend) = viewing_with(vec![]);
        let started = m.scan_started.unwrap();
        // The baseline was read before the request: the adapter had finished one at 5000.
        let _ = m.update(Message::Scanned(m.visit, Some(stamp(5_000)), Ok(())));
        let _ = m.update(Message::ScanChecked(m.visit, started, Ok(stamp(5_000))));
        assert!(m.looking && !m.scan_advanced, "the same stamp is the old scan");
        let task = m.update(Message::ScanChecked(m.visit, started, Ok(stamp(7_000))));
        assert!(!m.looking && m.scan_advanced, "a later one is this visit's");
        assert!(task.units() > 0, "and the list is read next");
        let _ = m.update(Message::ScanPolled(m.visit, m.generation, Box::new(loaded(status(RadioState::On, None), vec![], vec![]))));
        assert!(m.no_networks_found());
    }

    #[test]
    fn a_backend_that_cannot_say_when_a_scan_finished_never_yields_the_claim() {
        let (mut m, _backend) = viewing_with(vec![]);
        let started = m.scan_started.unwrap();
        // The baseline could not be read (the default refusal, an older daemon):
        // nothing can show the scan finished, so there is nothing to wait for.
        let task = m.update(Message::Scanned(m.visit, None, Ok(())));
        assert!(!m.looking, "\"Looking…\" goes at once");
        assert_eq!(task.units(), 0, "and nothing is read for twenty seconds to no end");
        // A stamp that turns up anyway is compared with nothing and says nothing.
        let _ = m.update(Message::ScanChecked(m.visit, started, Ok(stamp(9_000))));
        assert!(!m.scan_advanced);
        let _ = m.update(Message::ScanPolled(m.visit, m.generation, Box::new(loaded(status(RadioState::On, None), vec![], vec![]))));
        assert!(!says(network_page(&m, false), "No networks found"));
    }

    #[test]
    fn the_stamp_compared_against_is_the_one_read_before_the_request_is_made() {
        let (mut m, backend) = module();
        *backend.last_scan.lock().unwrap() = stamp(5_000);
        let sent = outputs(m.update(Message::Viewing(true)));
        let before = sent.iter().find_map(|message| match message {
            Message::Scanned(_, before, Ok(())) => Some(*before),
            _ => None,
        });
        assert_eq!(before, Some(Some(stamp(5_000))), "read before the mock moved it on");
        assert_eq!(*backend.last_scan.lock().unwrap(), stamp(6_000), "which the request then did");
    }

    #[test]
    fn after_a_taken_scan_the_page_checks_again_until_the_adapter_says_it_is_done() {
        let (mut m, backend) = module();
        *backend.last_scan.lock().unwrap() = stamp(5_000);
        let _ = outputs(m.update(Message::Viewing(true)));
        let before = Some(stamp(5_000));
        let sent = outputs(m.update(Message::Scanned(m.visit, before, Ok(()))));
        assert!(matches!(sent[..], [Message::ScanChecked(_, _, Ok(Some(_)))]), "{sent:?}");
        let [Message::ScanChecked(visit, at, read)] = <[Message; 1]>::try_from(sent).unwrap() else { panic!() };
        let sent = outputs(m.update(Message::ScanChecked(visit, at, read)));
        assert!(matches!(sent[..], [Message::ScanPolled(..)]), "moved on, so the list is read: {sent:?}");
    }

    fn nine_in_range() -> Vec<AccessPoint> {
        (0..9u8).map(|n| ap(&format!("Net {n:02}"), Security::Open, 90 - n)).collect()
    }

    #[test]
    fn six_networks_then_show_n_more_and_pressing_it_shows_the_rest() {
        let (mut m, _backend) = viewing_with(nine_in_range());
        let rows = |m: &NetworkModule<MockBackend>| m.network_rows(FontScale::default(), false, Instant::now()).len();
        assert_eq!(rows(&m), 1 + 6 + 1, "the switch, six networks, and the row that shows the rest");
        assert!(says(network_page(&m, false), "Show 3 more"));
        assert!(says(network_page(&m, false), "Net 05") && !says(network_page(&m, false), "Net 06"));
        let sent = pressing(network_page(&m, false), "Show 3 more");
        assert!(matches!(sent[..], [Message::ShowMore]));
        let _ = m.update(Message::ShowMore);
        assert_eq!(rows(&m), 1 + 9, "all nine, and no more row");
        assert!(says(network_page(&m, false), "Net 08") && !says(network_page(&m, false), "more"));
        // Six or fewer has nothing to show more of.
        let (m, _backend) = viewing_with(nine_in_range().into_iter().take(6).collect());
        assert!(!says(network_page(&m, false), "more"));
    }

    #[test]
    fn the_list_folds_back_to_six_when_the_page_is_left() {
        let (mut m, _backend) = viewing_with(nine_in_range());
        let _ = m.update(Message::ShowMore);
        assert!(m.expanded);
        let _ = m.update(Message::Viewing(false));
        assert!(!m.expanded, "folded");
        let _ = m.update(Message::Viewing(true));
        assert!(says(network_page(&m, false), "Show 3 more"));
    }

    #[test]
    fn the_connected_network_does_not_count_toward_the_six() {
        let (mut m, _backend) = module();
        let mut points = nine_in_range();
        points.push(ap("Home-5G", Security::Wpa2Personal, 99));
        let _ = m.update(loaded_message(loaded(status(RadioState::On, Some("Home-5G")), points, vec![])));
        assert!(says(network_page(&m, false), "Show 3 more"), "it is its own row above the run");
    }

    #[test]
    fn saved_networks_is_the_first_row_under_the_title() {
        let m = fixture(NetworkFixture::Connected);
        let mut sim = simulator(network_page(&m, false));
        let y = |sim: &mut iced_test::Simulator<'_, Message>, label: &str| crate::modules::testing::row_y(sim, label);
        let saved = y(&mut sim, "Saved networks");
        for below in ["Wi-Fi", "Home-5G", "voldemort-guest", "Cafe Slytherin"] {
            let at = y(&mut sim, below);
            assert!(saved < at, "Saved networks ({saved}) is above {below} ({at})");
        }
        // A row, a 24 gap, then the next list's first row.
        let wifi = y(&mut sim, "Wi-Fi");
        let wifi_only = {
            let (mut m, _backend) = module();
            let _ = m.update(loaded_message(loaded(status(RadioState::On, None), vec![], vec![])));
            let mut sim = simulator(network_page(&m, false));
            y(&mut sim, "Wi-Fi")
        };
        let row = hyprforge_ui::density::setting_row_height(FontScale::default());
        assert!(
            (wifi - wifi_only - row - 24.0).abs() < 2.0,
            "Saved networks pushes the switch down by a row and a 24 gap: {} against {}",
            wifi - wifi_only,
            wifi_only
        );
        // With Wi-Fi off it is still first, above the switch.
        let m = fixture(NetworkFixture::Off);
        let mut sim = simulator(network_page(&m, false));
        assert!(y(&mut sim, "Saved networks") < y(&mut sim, "Wi-Fi"));
        // With nothing saved there is no gap above the first row.
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(loaded(status(RadioState::On, None), vec![], vec![])));
        let mut sim = simulator(network_page(&m, false));
        assert!(y(&mut sim, "Wi-Fi") < 64.0, "the switch is the first row");
    }

    #[test]
    fn a_network_that_cannot_be_joined_has_no_connect_to_offer_and_none_is_offered_while_one_connects() {
        let layer_in = |m: &NetworkModule<MockBackend>| simulator(network_page(m, false)).find("Connect").is_ok();
        let (mut m, _backend) = module();
        let _ = m.update(loaded_message(loaded(
            status(RadioState::On, None),
            vec![ap("corp-wifi", Security::Enterprise, 80), ap("cafe", Security::Open, 60)],
            vec![],
        )));
        assert!(layer_in(&m), "the open network has its layer");
        let (mut only, _backend) = module();
        let _ = only.update(loaded_message(loaded(
            status(RadioState::On, None),
            vec![ap("corp-wifi", Security::Enterprise, 80)],
            vec![],
        )));
        assert!(!layer_in(&only), "an enterprise network has none");
        // While one connects, no other can start.
        let _ = m.update(Message::RowClicked(Ssid::new("cafe")));
        assert!(!layer_in(&m));
    }
}
