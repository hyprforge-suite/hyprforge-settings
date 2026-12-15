//! The Bluetooth pages: the adapter's switch, the devices paired here, the
//! ones nearby, and a paired device's own page — over BlueZ.
//!
//! Same shape as `modules::network`: everything that talks to BlueZ lives in
//! `hyprforge-bluetooth` already, this module is the pages on top of it, and
//! it is generic over [`BluetoothBackend`] so the tests drive a `MockBackend`
//! while `main.rs` drives the real one. The shell draws the pages from this
//! module's rows (`bluetooth_page`, `device_page`) and goes where [`opens`]
//! says after a message.
//!
//! What a verb does, it does at once: a busy guard keeps a second press from
//! racing the first, a generation counter keeps a poll asked before the verb
//! finished from putting the old state back, and a refusal is said on the row
//! that was refused — never in a banner.
//!
//! # Looking for devices
//!
//! **While the page is open, and only then** (the owner's answer,
//! `conn-bt-discovery`, 2026-12-02). This reverses what this module said
//! before, that discovery starts from nothing but an explicit Scan switch: the
//! page has no such switch now, and BlueZ only lists strangers while someone
//! is looking. Opening the page with the adapter on starts it; the adapter
//! coming on while the page is open starts it; every way of leaving the page
//! stops it — going elsewhere, Back, an external request, the window closing —
//! and only what this page started is stopped. It is asked at most once per
//! visit, never from a refresh or a poll, never from the device's own page, and
//! never by anything but this page being the one on screen. Discovery costs
//! airtime and battery on both ends, so a discovery left running is the
//! mistake worth a test for each way out.

use hyprforge_bluetooth::agent::ANSWER_TIMEOUT;
use hyprforge_bluetooth::backend::{for_display, BluetoothBackend};
use hyprforge_bluetooth::{Address, AdapterState, BluetoothError, Device, PairingPrompt, Passkey, Status};
use hyprforge_ui::theme::{self, FontScale};
use hyprforge_ui::widgets::{
    chevron_space, config_line, hint_text, scaled_text, secondary_button, setting_list, show_more_row, toggle,
    FormDialog, LinkRow, SettingRow,
};
use iced::widget::{column, container, row};
use iced::{Alignment, Element, Length, Subscription, Task};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::dialog::OpenDialog;
use crate::modules::lists::{dim_row, plain_row, shown_of, stacked, warning_hint};
use crate::modules::reveal;
use crate::module::{SearchEntry, SettingsModule};
use crate::places::Page;

/// How often the pages re-poll status and devices while open, so a device that
/// appeared, connected or disconnected elsewhere shows up without anyone
/// asking. The poll never touches discovery: see the module's note.
const POLL_INTERVAL: Duration = Duration::from_secs(10);

/// The one row when BlueZ is not running. Settings' own words: no program, no
/// command — the library's text names both.
const NOT_RUNNING: &str = "Bluetooth isn't available because its service isn't running";
/// A machine BlueZ answered for, with no adapter in it.
const NO_ADAPTER: &str = "This computer has no Bluetooth";
/// How long a question's verb is inert after it appears: long enough that a
/// click or Enter aimed at what was there a moment ago cannot land on it.
const PRESS_GRACE: Duration = Duration::from_millis(500);
/// What redraws the page once a question's grace is over.
fn armed_after_grace() -> Task<Message> {
    Task::perform(async { tokio::time::sleep(PRESS_GRACE).await }, |()| Message::Armed)
}

/// A device's name is whatever it advertises: drawn no longer than this.
const NAME_CAP: usize = 40;
/// Paired devices drawn before "Show N more".
const FIRST_PAIRED: usize = 5;
/// Nearby devices drawn before "Show N more".
const FIRST_NEARBY: usize = 3;

/// Why a call failed, reduced to what the pages decide on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// BlueZ is not running: never an empty list.
    Unavailable,
    /// BlueZ answered that this machine has no adapter: a kind of machine, not
    /// a failure.
    NoAdapter,
    HardwareBlocked,
    TimedOut,
    Refused,
}

/// A failure, reduced to what the pages need: which kind, and the library's
/// own words — which only ever reach the dim config line.
///
/// `BluetoothError` itself isn't `Clone`: this is the boundary where a borrowed
/// error becomes an owned value a `Message` can carry.
#[derive(Debug, Clone)]
pub struct LoadError {
    message: String,
    kind: Failure,
}

impl LoadError {
    fn unavailable(&self) -> bool {
        self.kind == Failure::Unavailable
    }

    fn no_adapter(&self) -> bool {
        self.kind == Failure::NoAdapter
    }
}

impl From<BluetoothError> for LoadError {
    fn from(e: BluetoothError) -> Self {
        let kind = match &e {
            BluetoothError::Unavailable => Failure::Unavailable,
            BluetoothError::NoAdapter => Failure::NoAdapter,
            BluetoothError::HardwareBlocked => Failure::HardwareBlocked,
            BluetoothError::TimedOut(_) => Failure::TimedOut,
            BluetoothError::Refused(_) => Failure::Refused,
        };
        LoadError { kind, message: e.to_string() }
    }
}

/// The result of one refresh: two independent calls, two independent outcomes.
/// A failure in `devices` must not discard a successful `status`, and vice versa.
#[derive(Debug, Clone)]
pub struct Loaded {
    status: Result<Status, LoadError>,
    devices: Result<Vec<Device>, LoadError>,
}

async fn load<B: BluetoothBackend + ?Sized>(backend: Arc<B>) -> Loaded {
    Loaded {
        status: backend.status().await.map_err(LoadError::from),
        devices: backend.devices().await.map_err(LoadError::from),
    }
}

/// Whether the switch gets a control that can actually do something.
///
/// `AdapterState::HardwareBlocked` means a rfkill switch has to move — no D-Bus
/// call changes that. `AdapterState::Changing` is mid-flight, and a control
/// offered while it is unknown which way it will land invites a second click
/// that races the first.
fn adapter_offers_toggle(state: Option<AdapterState>) -> bool {
    matches!(state, Some(AdapterState::On) | Some(AdapterState::Off))
}

/// The verb a device's row is running or failed at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verb {
    Connect,
    Disconnect,
    Pair,
}

/// Where this page's discovery stands, so that leaving can stop exactly what
/// was started: a start still in flight when the page is left is stopped when
/// it lands, and a stop still in flight is never undone by a start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Discovery {
    /// Nothing of ours is running.
    Off,
    /// `StartDiscovery` is in flight.
    Starting,
    /// Ours is running.
    On,
    /// `StopDiscovery` is in flight.
    Stopping,
}

/// A row of the Bluetooth page that something can bring into view: a search
/// result, in time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Row {
    Bluetooth,
    /// The device a pairing dialog was about: outlined when the dialog closes,
    /// because iced cannot give focus back to a row.
    Asked,
}

#[derive(Debug, Clone)]
pub enum Message {
    Refresh,
    /// An answer, with the generation it was asked under: one asked before a
    /// verb finished is not believed after it.
    Polled(u64, Box<Loaded>),
    /// The batteries of the devices connected when it was asked, by address:
    /// only those that answered with one. Carries the generation, as a poll
    /// does.
    Batteries(u64, HashMap<Address, u8>),
    /// The Bluetooth page is (not) the one on screen. Its sub-page, the
    /// device's, is not: looking is for the list of devices.
    Viewing(bool),
    AdapterToggled(bool),
    AdapterSet(Result<(), LoadError>),
    /// Discovery was started (`true`) or stopped (`false`), by this page.
    DiscoverySet(bool, Result<(), LoadError>),
    ConnectPressed(Address),
    Connected(Address, Result<(), LoadError>),
    DisconnectPressed(Address),
    Disconnected(Address, Result<(), LoadError>),
    /// Forget on a device's page: asks first, in a dialog.
    ForgetPressed(Address),
    /// The dialog's Forget: now it is forgotten.
    ForgetConfirmed(Address),
    /// The dialog's Cancel.
    ForgetCancelled,
    Forgotten(Address, Result<(), LoadError>),
    /// "Let it connect without asking": BlueZ's `Trusted`, which is what lets a
    /// device come back when it is switched on rather than needing a click here.
    /// A draft, written by Apply with the page's other changes.
    TrustToggled(Address, bool),
    /// Rename on a device's page: a dialog with the name in a field.
    RenamePressed(Address),
    RenameTyped(String),
    RenameCancelled,
    /// The dialog's Done: the name is a draft, written by Apply.
    RenameConfirmed,
    /// The bar's Apply and Discard, for every device's drafts.
    ApplyDrafts,
    DiscardDrafts,
    /// Each change Apply sent, with BlueZ's answer to it.
    DraftsApplied(Vec<(Address, Change, Result<(), LoadError>)>),
    /// Carries what was asked along with the answer: BlueZ's reply is just
    /// success or failure.
    Trusted(Address, bool, Result<(), LoadError>),
    /// A paired device's row: its own page.
    OpenDevice(Address),
    /// "Show N more" under the paired devices / the nearby ones.
    ShowMorePaired,
    ShowMoreNearby,

    // --- Pairing ------------------------------------------------------
    //
    // Pair itself is a verb on a nearby row; a question BlueZ asks while it
    // runs (or on a device's own initiative) is a dialog over the page.
    /// The device a Pair button was pressed for.
    PairPressed(Address),
    Paired(Address, Result<(), LoadError>),
    /// A prompt BlueZ wants answered, relayed from whatever agent is
    /// registered — `org.bluez.Agent1`, driven by `hyprforge_bluetooth::agent`.
    ///
    /// Carries only the [`PairingPrompt`], never the request: the prompt is
    /// plain data every test builds directly, and a request's constructor is
    /// private to `hyprforge-bluetooth`.
    PairingPrompted(PairingPrompt),
    /// The dialog's verb: Pair, or Allow — for the question with this serial,
    /// the one the person was looking at. A yes for any other question (one
    /// that replaced it before the press was handled) answers nothing: a
    /// device must never be told yes to a code that was not on screen. Never
    /// produced for [`PairingPrompt::Display`], which has no verb.
    PairingAccepted(Address, u64),
    /// Cancel, Don't allow, Escape or a press on the dim layer, for the
    /// question with this serial: refuse, and tell BlueZ so it is not left
    /// waiting. One for a question already replaced refuses nothing.
    PairingCancelled(Address, u64),
    /// A question has been on screen long enough to be pressed. Does nothing
    /// but make the page draw again: the dialog's verb was drawn inert, and
    /// nothing else would redraw it.
    Armed,
    /// The foot band's "Show": go to where the held question is asked.
    ShowPairing,
    PairingCancelSet(Result<(), LoadError>),
    /// A Bluetooth page — the list or a device's page — is (not) the one on
    /// screen. A question BlueZ asks while none is on screen is held, and a
    /// line at the foot of the window offers it; leaving a page with a
    /// question already drawn refuses it, and one that was never drawn is not
    /// the person's to have refused. (`Viewing` is the list alone: this is
    /// wider because the dialog is drawn over both.)
    Shown(bool),
    /// Outline a row for a moment: what a search result for it sends.
    Highlight(Row),
    /// The outline's time is up; carries when it was drawn.
    OutlineEnded(Instant),
}

/// Where the shell goes after the module has taken `message`: a paired
/// device's own page is opened from its row.
pub(crate) fn opens(message: &Message) -> Option<Page> {
    match message {
        Message::OpenDevice(_) => Some(Page::BluetoothDevice),
        Message::ShowPairing => Some(Page::Bluetooth),
        _ => None,
    }
}

pub struct BluetoothModule<B: BluetoothBackend + 'static> {
    backend: Arc<B>,
    /// `true` until the first answer lands, so the page draws nothing but its
    /// title rather than "no devices" while the first round trip is in flight.
    loading: bool,
    /// BlueZ is not running: drawn as its own state, never folded into the
    /// device list being empty.
    unavailable: bool,
    status: Option<Status>,
    /// BlueZ answered that there is no adapter. Kept apart from a failure:
    /// Home must not read a failed read as "no Bluetooth".
    no_adapter: bool,
    /// The last load's status or device read failed for a reason other than
    /// BlueZ being absent or there being no adapter, so `status` and `devices`
    /// hold the load before — which nothing may repeat.
    silent: bool,
    /// Already grouped and sorted by [`for_display`].
    devices: Vec<Device>,
    /// The batteries of connected devices that report one, by address.
    batteries: HashMap<Address, u8>,
    /// The devices read has answered since BlueZ was last there. An empty list
    /// means "none" only when it has.
    devices_answered: bool,
    /// Bumped by every verb that worked, so a poll asked earlier cannot put
    /// the old state back.
    generation: u64,
    /// The switch has a change in flight, which way, and whether the last one
    /// was refused (and which way it was asked).
    adapter_busy: bool,
    adapter_asked: Option<bool>,
    /// Where this page sent the adapter, kept until a poll reports it arrived:
    /// BlueZ may still say "changing" after the call returned.
    adapter_going: Option<bool>,
    adapter_refused: Option<bool>,
    /// The verb running on each device, and the last that failed (with the
    /// library's words, for the config line). Cleared by the next attempt.
    busy: HashMap<Address, Verb>,
    couldnt: HashMap<Address, (Verb, String)>,
    /// "Let it connect without asking" has a change in flight for this device,
    /// and the last one that was refused.
    trusting: Option<Address>,
    trust_refused: Option<(Address, bool)>,
    /// A Forget is in flight, and the last one that was refused.
    forgetting: Option<Address>,
    forget_failed: Option<(Address, String)>,
    /// The device whose "Forget …?" dialog is open.
    forget_asking: Option<Address>,
    /// The rename dialog: which device, and what is in its field.
    renaming: Option<(Address, String)>,
    /// What waits for Apply, by device: nothing a device's page sets is
    /// written when it is touched (the owner, 2026-12-01: "nothing instant").
    /// Connect, Disconnect, Pair and the switch are verbs, and act at once.
    drafts: HashMap<Address, DeviceDraft>,
    /// Apply is out; the bar cannot be pressed again until it answers.
    applying: bool,
    /// The changes Apply sent that BlueZ refused, kept as drafts and said on
    /// their rows.
    refused: HashMap<(Address, Change), String>,
    /// The device whose page is open (or was last opened).
    subject: Option<Address>,
    /// The device that was just forgotten here: its page has nothing left to be
    /// about, whatever the next read says.
    forgotten: Option<Address>,
    /// Whether the Bluetooth page is the one on screen.
    viewing: bool,
    discovery: Discovery,
    /// Discovery is asked for at most once per visit.
    discovery_asked: bool,
    expanded_paired: bool,
    expanded_nearby: bool,
    highlight: Option<reveal::Highlighted<Row>>,
    /// The question BlueZ is asking, if any: set by
    /// [`Message::PairingPrompted`] and cleared by every way it can end (see
    /// [`BluetoothModule::refuse_held`]). It is *drawn* only while a Bluetooth
    /// page is on screen (`pages_open`); on any other page it waits.
    pairing: Option<Asked>,
    /// A Bluetooth page — the list or a device's — is on screen.
    pages_open: bool,
    /// The device the last question was about: the row outlined when its
    /// dialog closes.
    asked_about: Option<Address>,
    /// The serial the next question gets.
    next_serial: u64,
    /// Devices whose pairing the person cancelled: its failure says nothing,
    /// its success trusts nothing, and a question that arrives late for it is
    /// refused unseen.
    cancelled: HashSet<Address>,
}

/// One question BlueZ asked, and where it stands.
struct Asked {
    prompt: PairingPrompt,
    /// Which question this is, among all that were asked. What a verb names,
    /// so that a press made on one question cannot answer another.
    serial: u64,
    /// When it arrived. The agent refuses a question nobody answers after
    /// [`ANSWER_TIMEOUT`]; this is how long a held one is believed.
    arrived: Instant,
    /// When the person was first shown it: set when it arrives with a
    /// Bluetooth page open, or when one opens on it. `None` while it is held
    /// unseen. The verb's grace counts from here — a question held for ten
    /// minutes while the person was elsewhere must not open with its verb live.
    drawn_at: Option<Instant>,
    /// Whether this page started the pairing it belongs to (a Pair pressed on
    /// a nearby row) — decided when it arrived, not when it is drawn, because
    /// the library's prompt cannot tell "pair with this?" from "this wants to
    /// connect" and `busy` is gone by the time a failure is drawn.
    ours: bool,
    /// The person said yes and BlueZ has been told. Said once: whatever ends
    /// the dialog afterwards answers nothing more.
    answered: bool,
    /// BlueZ stopped listening — the pairing failed under the dialog. It stays
    /// open to say so, with Cancel alone; the library's words for the config
    /// line.
    failed: Option<String>,
    /// The device has been in an answered device list since it asked, so that
    /// one that is no longer there has gone, rather than not arrived yet.
    listed: bool,
}

impl Asked {
    /// A device asking to connect, or to pair on its own: not something this
    /// page started.
    fn wants_to_connect(&self) -> bool {
        matches!(self.prompt, PairingPrompt::Authorize { .. }) && !self.ours
    }

    /// Whether the verb can be pressed yet. It is inert for a moment after a
    /// question appears or replaces another, so that a press the person meant
    /// for something else never answers a question they have not read.
    fn armed(&self, now: Instant) -> bool {
        self.drawn_at.is_some_and(|drawn| now.saturating_duration_since(drawn) >= PRESS_GRACE)
    }

    /// Whether BlueZ is still waiting on an answer this module owes it.
    fn owes_an_answer(&self) -> bool {
        self.prompt.needs_an_answer() && !self.answered && self.failed.is_none()
    }
}

impl<B: BluetoothBackend + 'static> BluetoothModule<B> {
    /// Closes the question for `device`'s pairing, if one is open, and refuses
    /// it if BlueZ is still waiting on it. Refusing, never accepting: the
    /// pairing this prompt belonged to is already over.
    fn close_prompt_for(&mut self, device: &Address) {
        if self.pairing.as_ref().is_some_and(|a| a.prompt.device() == device) {
            if let Some(asked) = self.pairing.take() {
                if asked.owes_an_answer() {
                    answer_pairing(asked.prompt.device(), false);
                }
            }
        }
    }

    /// The one way a question ends without the person's yes or a result
    /// landing: it is refused, so the device is not left waiting.
    ///
    /// Refuses it if BlueZ is still waiting (never twice: an answered one is
    /// not answered again, a failed one has nobody listening) and, with
    /// `tell_bluez`, cancels the pairing itself — which is only worth asking
    /// while BlueZ and the device are still there. Without it the refusal is
    /// the whole of it, and the device finds out by BlueZ's own report.
    ///
    /// Every close path is this, or `close_prompt_for` after a result:
    /// Cancel, Don't allow, Escape and the dim layer (`PairingCancelled`);
    /// leaving the page and the window closing (`Shown(false)`); the device
    /// vanishing, BlueZ going away and the adapter switching off (a poll, or
    /// the switch's own answer).
    fn refuse_held(&mut self, tell_bluez: bool) -> Task<Message> {
        let Some(asked) = self.pairing.take() else { return Task::none() };
        if asked.failed.is_some() {
            return Task::none();
        }
        let device = asked.prompt.device().clone();
        if asked.owes_an_answer() {
            answer_pairing(&device, false);
        }
        if !tell_bluez {
            return Task::none();
        }
        // The pairing this page started ends here, and what comes of it after
        // is not the person's to be told about — nor trusted.
        if self.busy.get(&device) == Some(&Verb::Pair) {
            self.cancelled.insert(device.clone());
        }
        let backend = Arc::clone(&self.backend);
        Task::perform(
            async move { backend.cancel_pairing(&device).await.map_err(LoadError::from) },
            Message::PairingCancelSet,
        )
    }

    /// A held question the agent has refused by now is not a question any
    /// more. Nothing tells this page when the agent's own bound runs out, so
    /// the page believes one for as long as the agent does and no longer.
    fn expire_held(&mut self, now: Instant) {
        if self.pairing.as_ref().is_some_and(|a| now.saturating_duration_since(a.arrived) >= ANSWER_TIMEOUT) {
            tracing::debug!("a pairing question outlived the agent's wait and was dropped");
            self.pairing = None;
        }
    }

    /// Builds the module around an already-usable backend and kicks off the
    /// first load. The first load is `status` and `devices` only — never a
    /// discovery: that is the page being open's, and only its.
    pub fn new(backend: Arc<B>) -> (Self, Task<Message>) {
        let module = BluetoothModule {
            backend,
            loading: true,
            unavailable: false,
            status: None,
            no_adapter: false,
            silent: false,
            devices: Vec::new(),
            batteries: HashMap::new(),
            devices_answered: false,
            generation: 0,
            adapter_busy: false,
            adapter_asked: None,
            adapter_going: None,
            adapter_refused: None,
            busy: HashMap::new(),
            couldnt: HashMap::new(),
            trusting: None,
            trust_refused: None,
            forgetting: None,
            forget_failed: None,
            forget_asking: None,
            renaming: None,
            drafts: HashMap::new(),
            applying: false,
            refused: HashMap::new(),
            subject: None,
            forgotten: None,
            viewing: false,
            discovery: Discovery::Off,
            discovery_asked: false,
            expanded_paired: false,
            expanded_nearby: false,
            highlight: None,
            pairing: None,
            pages_open: false,
            asked_about: None,
            next_serial: 0,
            cancelled: HashSet::new(),
        };
        let task = module.refresh_task();
        (module, task)
    }

    fn refresh_task(&self) -> Task<Message> {
        let generation = self.generation;
        Task::perform(load(Arc::clone(&self.backend)), move |loaded| Message::Polled(generation, Box::new(loaded)))
    }

    /// What Home and the group pages say about Bluetooth, from what this module
    /// already holds. `Ready(None)` is BlueZ saying there is no adapter;
    /// `Pending` is everything else that is not an answer.
    pub(crate) fn reading(&self) -> crate::states::Reading<Option<crate::states::BluetoothFacts>> {
        use crate::states::{Adapter, BluetoothFacts, Reading};
        if self.unavailable {
            return Reading::NotRunning;
        }
        if self.no_adapter {
            return Reading::Ready(None);
        }
        if self.silent {
            return Reading::Silent;
        }
        let Some(status) = &self.status else { return Reading::Pending };
        let adapter = match status.state {
            AdapterState::On => Adapter::On,
            AdapterState::Off | AdapterState::HardwareBlocked => Adapter::Off,
            AdapterState::Changing => Adapter::Changing,
        };
        Reading::Ready(Some(BluetoothFacts {
            adapter,
            connected: self.devices.iter().filter(|d| d.connected).map(shown_name).collect(),
        }))
    }

    fn adapter_on(&self) -> bool {
        matches!(self.status.as_ref().map(|s| s.state), Some(AdapterState::On))
    }

    /// Changes `address`'s draft, and drops it once it holds nothing.
    fn edit_draft(&mut self, address: &Address, edit: impl FnOnce(&mut DeviceDraft)) {
        let draft = self.drafts.entry(address.clone()).or_default();
        edit(draft);
        if draft.changes() == 0 {
            self.drafts.remove(address);
        }
    }

    /// The name a device's page shows: the draft's, else BlueZ's. A draft of
    /// "" is its own name back.
    fn drafted_alias<'a>(&'a self, device: &'a Device) -> &'a str {
        match self.drafts.get(&device.address).and_then(|d| d.alias.as_deref()) {
            Some("") => device.name.as_deref().unwrap_or(&device.alias),
            Some(alias) => alias,
            None => &device.alias,
        }
    }

    /// Whether `device` lets itself connect without asking, as the page shows
    /// it: the draft's answer, else BlueZ's.
    fn drafted_trust(&self, device: &Device) -> bool {
        self.drafts.get(&device.address).and_then(|d| d.trusted).unwrap_or(device.trusted)
    }

    /// The paired device whose page is open, if it is still known.
    fn subject_device(&self) -> Option<&Device> {
        let address = self.subject.as_ref()?;
        self.devices.iter().find(|d| &d.address == address && d.paired)
    }

    /// The name of the device whose page is open, for the page's title. `None`
    /// until it is known.
    pub(crate) fn subject_name(&self) -> Option<String> {
        self.subject_device().map(shown_name)
    }

    /// Whether the device's page has lost its subject: an answer came back and
    /// no longer lists it as paired. A failed read is not that — it leaves the
    /// page where it is.
    pub(crate) fn subject_gone(&self) -> bool {
        let Some(subject) = &self.subject else { return false };
        // Forgotten here: said by BlueZ's own answer to that, so a read that
        // has failed since changes nothing.
        if self.forgotten.as_ref() == Some(subject) {
            return true;
        }
        if self.loading || self.unavailable || self.silent {
            return false;
        }
        // BlueZ answered that there is no adapter (a dongle pulled): its
        // devices went with it. That is an answer, unlike a read that failed.
        if self.no_adapter {
            return true;
        }
        self.devices_answered && self.subject_device().is_none()
    }

    // --- looking for devices --------------------------------------------------

    /// The one discovery a visit asks for: the page is open, the adapter is
    /// known to be on, and nothing of ours is running or being stopped. Asked
    /// at most once per visit, so a poll, a refresh or a failed start never
    /// becomes a loop of starts.
    fn start_discovery_task(&mut self) -> Task<Message> {
        if !self.viewing
            || self.discovery_asked
            || self.discovery != Discovery::Off
            || self.unavailable
            || self.no_adapter
            || self.silent
            || !self.adapter_on()
        {
            return Task::none();
        }
        self.discovery_asked = true;
        self.discovery = Discovery::Starting;
        let backend = Arc::clone(&self.backend);
        Task::perform(
            async move { backend.set_discovery(true).await.map_err(LoadError::from) },
            |result| Message::DiscoverySet(true, result),
        )
    }

    /// Stops what this page started, and only that. A start still in flight is
    /// stopped when it lands (see `DiscoverySet`).
    fn stop_discovery_task(&mut self) -> Task<Message> {
        if self.discovery != Discovery::On {
            return Task::none();
        }
        self.discovery = Discovery::Stopping;
        let backend = Arc::clone(&self.backend);
        Task::perform(
            async move { backend.set_discovery(false).await.map_err(LoadError::from) },
            |result| Message::DiscoverySet(false, result),
        )
    }

    /// Takes one answer from BlueZ as the page's state.
    fn apply_poll(&mut self, result: Loaded) -> Task<Message> {
        self.loading = false;
        self.expire_held(Instant::now());
        // Either call can be the one that notices bluetoothd is gone — the mock
        // fails both at once, the real backend fails whichever it was mid-call
        // on. Whichever it is, it wins: an empty list must never stand in for it.
        let unavailable = [result.status.as_ref().err(), result.devices.as_ref().err()]
            .into_iter()
            .flatten()
            .any(|e| e.unavailable());
        if unavailable {
            self.unavailable = true;
            self.status = None;
            self.devices.clear();
            self.devices_answered = false;
            self.no_adapter = false;
            self.silent = false;
            // Whatever discovery was ours went with the daemon.
            if self.discovery == Discovery::On {
                self.discovery = Discovery::Off;
                self.discovery_asked = false;
            }
            // So did the conversation: refused, not left for the agent's bound.
            return self.refuse_held(false);
        }
        self.unavailable = false;
        let mut status_failed = false;
        match result.status {
            Ok(status) => {
                self.no_adapter = false;
                // Powering off ends discovery on BlueZ's side: ours is over,
                // and asked again when the adapter comes back while the page
                // is still open.
                if status.state != AdapterState::On && self.discovery == Discovery::On {
                    self.discovery = Discovery::Off;
                    self.discovery_asked = false;
                }
                // And it ends a pairing: the question is refused, not left up
                // over an adapter that is off.
                if matches!(status.state, AdapterState::Off | AdapterState::HardwareBlocked) {
                    let _ = self.refuse_held(false);
                }
                // It arrived: this page is no longer sending it anywhere.
                if status.state != AdapterState::Changing {
                    self.adapter_going = None;
                }
                self.status = Some(status);
            }
            // What was held from an adapter that has since gone is cleared, so
            // neither this page nor Home shows it.
            Err(e) if e.no_adapter() => {
                self.no_adapter = true;
                self.status = None;
                let _ = self.refuse_held(false);
            }
            Err(e) => {
                status_failed = true;
                tracing::debug!(kind = ?e.kind, "the adapter could not be read");
            }
        }
        let mut devices_failed = false;
        match result.devices {
            Ok(devices) => {
                self.devices_answered = true;
                // A device that was listed when it asked and no longer is has
                // gone — out of range, or switched off — and nobody is left to
                // pair with. One that was never listed has not arrived yet.
                let mut gone = false;
                if let Some(asked) = &mut self.pairing {
                    if devices.iter().any(|d| &d.address == asked.prompt.device()) {
                        asked.listed = true;
                    } else {
                        gone = asked.listed;
                    }
                }
                self.devices = for_display(devices);
                if gone {
                    let _ = self.refuse_held(false);
                }
            }
            // No adapter has no devices to list either: not a failure.
            Err(e) if e.no_adapter() => {
                self.devices.clear();
                self.devices_answered = true;
                let _ = self.refuse_held(false);
            }
            Err(e) => {
                devices_failed = true;
                tracing::debug!(kind = ?e.kind, "the devices could not be read");
            }
        }
        self.silent = status_failed || devices_failed;
        // The adapter came on behind this page's back while it is open.
        Task::batch([self.start_discovery_task(), self.batteries_task()])
    }

    /// Ask each connected device for its battery. A device that reports
    /// none, or whose read fails, is left out: no battery is said rather
    /// than a wrong one, and a failure is not 0%.
    fn batteries_task(&self) -> Task<Message> {
        let connected: Vec<Address> = self.devices.iter().filter(|d| d.connected).map(|d| d.address.clone()).collect();
        if connected.is_empty() {
            return if self.batteries.is_empty() {
                Task::none()
            } else {
                let generation = self.generation;
                Task::done(Message::Batteries(generation, HashMap::new()))
            };
        }
        let backend = Arc::clone(&self.backend);
        let generation = self.generation;
        Task::perform(
            async move {
                let mut levels = HashMap::new();
                for address in connected {
                    if let Ok(Some(level)) = backend.battery(&address).await {
                        levels.insert(address, level);
                    }
                }
                levels
            },
            move |levels| Message::Batteries(generation, levels),
        )
    }

    /// The devices connected now, each with its battery when it reports
    /// one: what Connections' overview lists.
    pub(crate) fn connected(&self) -> Vec<(String, hyprforge_bluetooth::DeviceKind, Option<u8>)> {
        if self.unavailable || self.silent {
            return Vec::new();
        }
        self.devices
            .iter()
            .filter(|d| d.connected)
            .map(|d| (d.alias.clone(), d.kind, self.batteries.get(&d.address).copied()))
            .collect()
    }
}

/// Written by hand, and short: nothing in the module is worth dumping that a
/// pairing code or an address would ride in on.
impl<B: BluetoothBackend + 'static> std::fmt::Debug for BluetoothModule<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BluetoothModule")
            .field("loading", &self.loading)
            .field("unavailable", &self.unavailable)
            .field("silent", &self.silent)
            .field("viewing", &self.viewing)
            .field("discovery", &self.discovery)
            .field("devices", &self.devices.len())
            .finish_non_exhaustive()
    }
}

/// Whether a failed `StopDiscovery` says there is nothing of ours to stop —
/// BlueZ's own answer for a session that is not there, or no BlueZ or adapter
/// at all — as against one that did not land and leaves it possibly running.
fn stop_means_nothing_runs(e: &LoadError) -> bool {
    match e.kind {
        Failure::Unavailable | Failure::NoAdapter => true,
        Failure::Refused => e.message.to_lowercase().contains("no discovery started"),
        Failure::HardwareBlocked | Failure::TimedOut => false,
    }
}

/// What a device is called, for any place it is drawn: its alias made safe to
/// draw — never its address.
///
/// The alias is whatever the remote device advertises, and anyone in range can
/// choose it. So control and invisible characters are removed (a newline, the
/// bidi overrides that make one name read as another, zero-width marks),
/// whitespace is collapsed, and a long one is cut. An empty name, or one that
/// is an address (BlueZ's fallback, with dashes or with colons), is "Unnamed
/// device".
fn clean_name(raw: &str) -> String {
    let spaced: String = raw.chars().map(|c| if c.is_whitespace() { ' ' } else { c }).collect();
    // At most two combining marks after any one character: a stack of dozens
    // spills over the rows above and below, and nothing clips text.
    let mut marks = 0;
    let visible: String = spaced
        .chars()
        .filter(|c| !c.is_control() && !is_invisible(*c))
        .filter(|c| {
            if is_combining(*c) {
                marks += 1;
                marks <= 2
            } else {
                marks = 0;
                true
            }
        })
        .collect();
    // After all of that: a name of nothing but what was removed is no name.
    let name = visible.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() || looks_like_address(&name) {
        return "Unnamed device".to_string();
    }
    if name.chars().count() > NAME_CAP {
        let cut: String = name.chars().take(NAME_CAP).collect();
        return format!("{}\u{2026}", cut.trim_end());
    }
    name
}

/// Format characters that draw nothing or reorder what is around them, and
/// the characters that are drawn as blank: a name made only of these would
/// read as nobody.
fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{180E}'
        | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}'
        | '\u{2800}' | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF9}'..='\u{FFFB}'
        | '\u{E0000}'..='\u{E007F}')
}

/// Combining marks, by range: no dependency for a table this short.
fn is_combining(c: char) -> bool {
    matches!(c,
        '\u{0300}'..='\u{036F}' | '\u{0483}'..='\u{0489}' | '\u{0591}'..='\u{05C7}'
        | '\u{0610}'..='\u{061A}' | '\u{064B}'..='\u{065F}' | '\u{1AB0}'..='\u{1AFF}'
        | '\u{1DC0}'..='\u{1DFF}' | '\u{20D0}'..='\u{20FF}' | '\u{FE20}'..='\u{FE2F}')
}

/// Six pairs of hex digits, all with colons or all with dashes.
fn looks_like_address(name: &str) -> bool {
    [':', '-'].iter().any(|sep| {
        let groups: Vec<&str> = name.split(*sep).collect();
        groups.len() == 6 && groups.iter().all(|g| g.len() == 2 && g.chars().all(|c| c.is_ascii_hexdigit()))
    })
}

/// The Bluetooth page's two labels.
const MY_DEVICES: &str = "My devices";
const NEARBY: &str = "Nearby";

/// `list` under `label`, the label in by the list's gutter so it lines up
/// with the page's title, as on every other page's labels.
fn labelled<'a>(label: &str, list: Vec<Element<'a, Message>>, scale: FontScale) -> Element<'a, Message> {
    column![
        container(hyprforge_ui::widgets::section_label(label, scale))
            .padding(iced::Padding { left: hyprforge_ui::density::row_gutter(scale), ..iced::Padding::ZERO }),
        setting_list(list),
    ]
    .spacing(scale.apply(8.0))
    .into()
}

/// A device's mark: what it is, at a row's mark size.
fn device_mark<'a>(device: &Device, scale: FontScale) -> Element<'a, Message> {
    crate::places::sign_view(crate::places::device_sign(device.kind), scale.apply(22.0), theme::text())
}

fn shown_name(device: &Device) -> String {
    clean_name(&device.alias)
}

/// What a device's page sets, waiting for Apply. `None` is "as BlueZ has it".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DeviceDraft {
    trusted: Option<bool>,
    /// The name to write; empty is the device's own name back.
    alias: Option<String>,
}

impl DeviceDraft {
    fn changes(&self) -> usize {
        usize::from(self.trusted.is_some()) + usize::from(self.alias.is_some())
    }
}

/// One thing Apply writes for a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Change {
    Trust,
    Name,
}

/// The longest name BlueZ takes: Bluetooth's own limit for a name, in bytes.
const MAX_NAME_BYTES: usize = 248;

/// Why the rename dialog cannot take `typed`, if it cannot.
fn rename_refusal(typed: &str) -> Option<&'static str> {
    (typed.trim().len() > MAX_NAME_BYTES).then_some("That name is too long")
}

/// The alias to write for what the rename dialog says: `None` when it is
/// what BlueZ has already, `""` for "its own name" (an empty field, which
/// BlueZ documents as the way back to it).
fn wanted_alias(device: &Device, typed: &str) -> Option<String> {
    if typed.is_empty() {
        // Already its own name, or it has none to go back to.
        let own = device.name.as_deref()?;
        return (device.alias != own).then(String::new);
    }
    (typed != device.alias).then(|| typed.to_string())
}

impl<B: BluetoothBackend + 'static> SettingsModule for BluetoothModule<B> {
    type Message = Message;

    /// A device's name and "Let it connect without asking", for every device
    /// with one waiting: one bar, from either Bluetooth page.
    fn pending(&self) -> Option<crate::module::Pending<Message>> {
        let count: usize = self.drafts.values().map(DeviceDraft::changes).sum();
        (count > 0).then(|| crate::module::Pending {
            summary: hyprforge_ui::widgets::pending_label(count),
            preview: None,
            apply: Message::ApplyDrafts,
            discard: Some(Message::DiscardDrafts),
        })
    }

    /// The switch, while it is drawn. No config key: it matches by its label.
    fn search_entries(&self) -> Vec<SearchEntry<Message>> {
        if self.loading || self.unavailable || self.no_adapter || self.silent {
            return Vec::new();
        }
        let Some(status) = &self.status else { return Vec::new() };
        if status.state == AdapterState::Changing {
            return Vec::new();
        }
        vec![SearchEntry {
            label: "Bluetooth",
            key: "",
            value: None,
            shown: Some((if status.state == AdapterState::On { "On" } else { "Off" }).to_string()),
            reveal: vec![Message::Highlight(Row::Bluetooth)],
        }]
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Refresh => self.refresh_task(),
            Message::Viewing(on) => {
                if on == self.viewing {
                    // Told it is not on screen when it already was not: the
                    // window closing says so too, and a stop that failed
                    // earlier is asked again here.
                    return if on { Task::none() } else { self.stop_discovery_task() };
                }
                self.viewing = on;
                if on {
                    self.discovery_asked = false;
                    Task::batch([self.refresh_task(), self.start_discovery_task()])
                } else {
                    self.expanded_paired = false;
                    self.expanded_nearby = false;
                    self.stop_discovery_task()
                }
            }
            Message::Polled(asked, _) if asked != self.generation => {
                tracing::debug!("a Bluetooth poll asked before a change finished was dropped");
                Task::none()
            }
            Message::Polled(_, result) => self.apply_poll(*result),
            Message::Batteries(asked, _) if asked != self.generation => Task::none(),
            Message::Batteries(_, levels) => {
                self.batteries = levels;
                Task::none()
            }
            Message::AdapterToggled(on) => {
                // A blocked or already-changing adapter never reaches this arm
                // because the page draws no control for either — but the check
                // stays, so a stray message can never dispatch a call that can
                // only fail or race.
                if !adapter_offers_toggle(self.status.as_ref().map(|s| s.state)) || self.adapter_busy || self.silent {
                    return Task::none();
                }
                self.adapter_busy = true;
                self.adapter_asked = Some(on);
                self.adapter_going = Some(on);
                self.adapter_refused = None;
                let backend = Arc::clone(&self.backend);
                Task::perform(
                    async move { backend.set_powered(on).await.map_err(LoadError::from) },
                    Message::AdapterSet,
                )
            }
            Message::AdapterSet(Ok(())) => {
                self.adapter_busy = false;
                self.generation += 1;
                if let (Some(on), Some(status)) = (self.adapter_asked.take(), &mut self.status) {
                    status.state = if on { AdapterState::On } else { AdapterState::Off };
                    if !on {
                        // Powering off ends discovery.
                        status.discovering = false;
                        if self.discovery == Discovery::On {
                            self.discovery = Discovery::Off;
                            self.discovery_asked = false;
                        }
                    }
                }
                // ...and any pairing: a question left open over an adapter
                // that is off is refused.
                if self.status.as_ref().is_some_and(|s| s.state == AdapterState::Off) {
                    let _ = self.refuse_held(false);
                }
                // The adapter coming on while the page is open starts looking.
                Task::batch([self.refresh_task(), self.start_discovery_task()])
            }
            Message::AdapterSet(Err(e)) => {
                tracing::warn!(kind = ?e.kind, "turning Bluetooth on or off was refused");
                self.adapter_busy = false;
                self.adapter_going = None;
                self.adapter_refused = self.adapter_asked.take();
                Task::none()
            }
            Message::DiscoverySet(true, Ok(())) => {
                self.discovery = Discovery::On;
                // Left while the start was in flight: it is stopped now.
                if self.viewing { self.refresh_task() } else { self.stop_discovery_task() }
            }
            Message::DiscoverySet(true, Err(e)) => {
                // Said at `debug`: nothing is shown for it, and it is not asked
                // again this visit.
                tracing::debug!(kind = ?e.kind, "looking for devices was not started");
                self.discovery = Discovery::Off;
                Task::none()
            }
            Message::DiscoverySet(false, result) => {
                self.discovery = match result {
                    Ok(()) => Discovery::Off,
                    Err(e) if stop_means_nothing_runs(&e) => Discovery::Off,
                    // A stop that did not land — a timeout, a refusal — leaves
                    // BlueZ possibly still looking for us. The session stays
                    // ours, so the next leave, or the window closing, asks
                    // again; it is not retried on a timer.
                    Err(e) => {
                        tracing::debug!(kind = ?e.kind, "looking for devices was not stopped");
                        Discovery::On
                    }
                };
                // Left and come back before the stop landed: this visit looks.
                self.start_discovery_task()
            }
            Message::ConnectPressed(address) => {
                // One at a time per device, and only a paired device on a page
                // that read its state: a stray message must not start a
                // connection that can only fail.
                if self.silent
                    || self.busy.contains_key(&address)
                    || !self.devices.iter().any(|d| d.address == address && d.paired)
                {
                    return Task::none();
                }
                self.couldnt.remove(&address);
                self.busy.insert(address.clone(), Verb::Connect);
                let backend = Arc::clone(&self.backend);
                let for_result = address.clone();
                Task::perform(
                    async move { backend.connect(&address).await.map_err(LoadError::from) },
                    move |result| Message::Connected(for_result.clone(), result),
                )
            }
            Message::Connected(address, Ok(())) => {
                self.busy.remove(&address);
                self.generation += 1;
                // Said by the answer, not waited for: the round trip that just
                // succeeded is itself proof.
                if let Some(d) = self.devices.iter_mut().find(|d| d.address == address) {
                    d.connected = true;
                }
                self.refresh_task()
            }
            Message::Connected(address, Err(e)) => {
                tracing::warn!(kind = ?e.kind, "connecting to a device was refused");
                self.busy.remove(&address);
                self.couldnt.insert(address, (Verb::Connect, e.message));
                Task::none()
            }
            Message::DisconnectPressed(address) => {
                if self.silent
                    || self.busy.contains_key(&address)
                    || !self.devices.iter().any(|d| d.address == address && d.paired)
                {
                    return Task::none();
                }
                self.couldnt.remove(&address);
                self.busy.insert(address.clone(), Verb::Disconnect);
                let backend = Arc::clone(&self.backend);
                let for_result = address.clone();
                Task::perform(
                    async move { backend.disconnect(&address).await.map_err(LoadError::from) },
                    move |result| Message::Disconnected(for_result.clone(), result),
                )
            }
            Message::Disconnected(address, Ok(())) => {
                self.busy.remove(&address);
                self.generation += 1;
                if let Some(d) = self.devices.iter_mut().find(|d| d.address == address) {
                    d.connected = false;
                }
                self.refresh_task()
            }
            Message::Disconnected(address, Err(e)) => {
                tracing::warn!(kind = ?e.kind, "disconnecting a device was refused");
                self.busy.remove(&address);
                self.couldnt.insert(address, (Verb::Disconnect, e.message));
                Task::none()
            }
            Message::ForgetPressed(address) => {
                if self.forgetting.is_none() && self.devices.iter().any(|d| d.address == address && d.paired) {
                    self.forget_asking = Some(address);
                }
                Task::none()
            }
            Message::ForgetCancelled => {
                self.forget_asking = None;
                Task::none()
            }
            Message::ForgetConfirmed(_) if self.forgetting.is_some() => Task::none(),
            Message::ForgetConfirmed(address) => {
                // Only the device the dialog asked about, and only while it asks.
                if self.forget_asking.take().as_ref() != Some(&address)
                    || !self.devices.iter().any(|d| d.address == address && d.paired)
                {
                    return Task::none();
                }
                self.forgetting = Some(address.clone());
                self.forget_failed = None;
                let backend = Arc::clone(&self.backend);
                let for_result = address.clone();
                Task::perform(
                    async move { backend.forget(&address).await.map_err(LoadError::from) },
                    move |result| Message::Forgotten(for_result.clone(), result),
                )
            }
            Message::Forgotten(address, Ok(())) => {
                self.forgetting = None;
                self.forgotten = Some(address.clone());
                self.generation += 1;
                self.devices.retain(|d| d.address != address);
                self.busy.remove(&address);
                self.couldnt.remove(&address);
                // Its drafts are about nothing now.
                self.drafts.remove(&address);
                self.refused.retain(|(a, _), _| *a != address);
                self.refresh_task()
            }
            Message::Forgotten(address, Err(e)) => {
                tracing::warn!(kind = ?e.kind, "forgetting a device was refused");
                self.forgetting = None;
                self.forget_failed = Some((address, e.message));
                Task::none()
            }
            Message::TrustToggled(_, _) if self.applying || self.silent => Task::none(),
            Message::TrustToggled(address, trusted) => {
                let Some(stored) = self.devices.iter().find(|d| d.address == address && d.paired).map(|d| d.trusted) else {
                    return Task::none();
                };
                self.trust_refused = None;
                self.refused.remove(&(address.clone(), Change::Trust));
                // Back to what BlueZ has is no change at all.
                self.edit_draft(&address, |d| d.trusted = (trusted != stored).then_some(trusted));
                Task::none()
            }
            Message::RenamePressed(address) => {
                if !self.applying {
                    if let Some(device) = self.devices.iter().find(|d| d.address == address && d.paired) {
                        let shown = self.drafted_alias(device).to_string();
                        self.renaming = Some((address, shown));
                    }
                }
                Task::none()
            }
            Message::RenameTyped(text) => {
                if let Some((_, field)) = &mut self.renaming {
                    *field = text;
                }
                Task::none()
            }
            Message::RenameCancelled => {
                self.renaming = None;
                Task::none()
            }
            Message::RenameConfirmed => {
                let Some((address, typed)) = self.renaming.take() else { return Task::none() };
                if rename_refusal(&typed).is_some() {
                    self.renaming = Some((address, typed));
                    return Task::none();
                }
                let Some(device) = self.devices.iter().find(|d| d.address == address) else { return Task::none() };
                let wanted = wanted_alias(device, typed.trim());
                self.refused.remove(&(address.clone(), Change::Name));
                self.edit_draft(&address, |d| d.alias = wanted);
                Task::none()
            }
            Message::DiscardDrafts => {
                if !self.applying {
                    self.drafts.clear();
                    self.refused.clear();
                }
                Task::none()
            }
            Message::ApplyDrafts => {
                if self.applying || self.drafts.is_empty() || self.silent {
                    return Task::none();
                }
                self.applying = true;
                self.refused.clear();
                let backend = Arc::clone(&self.backend);
                let drafts: Vec<(Address, DeviceDraft)> = self.drafts.iter().map(|(a, d)| (a.clone(), d.clone())).collect();
                Task::perform(
                    async move {
                        let mut answers = Vec::new();
                        for (address, draft) in drafts {
                            if let Some(trusted) = draft.trusted {
                                let result = backend.set_trusted(&address, trusted).await.map_err(LoadError::from);
                                answers.push((address.clone(), Change::Trust, result));
                            }
                            if let Some(alias) = draft.alias {
                                let result = backend.set_alias(&address, &alias).await.map_err(LoadError::from);
                                answers.push((address.clone(), Change::Name, result));
                            }
                        }
                        answers
                    },
                    Message::DraftsApplied,
                )
            }
            Message::DraftsApplied(answers) => {
                self.applying = false;
                self.generation += 1;
                for (address, change, result) in answers {
                    match result {
                        Ok(()) => {
                            let draft = self.drafts.get(&address).cloned().unwrap_or_default();
                            if let Some(d) = self.devices.iter_mut().find(|d| d.address == address) {
                                match change {
                                    Change::Trust => d.trusted = draft.trusted.unwrap_or(d.trusted),
                                    Change::Name => {
                                        if let Some(alias) = &draft.alias {
                                            d.alias = if alias.is_empty() { d.name.clone().unwrap_or_else(|| d.alias.clone()) } else { alias.clone() };
                                        }
                                    }
                                }
                            }
                            self.edit_draft(&address, |d| match change {
                                Change::Trust => d.trusted = None,
                                Change::Name => d.alias = None,
                            });
                        }
                        // Kept as a draft, and said on its row.
                        Err(e) => {
                            tracing::warn!(kind = ?e.kind, ?change, "a Bluetooth device's change was refused");
                            self.refused.insert((address, change), e.message);
                        }
                    }
                }
                self.refresh_task()
            }
            Message::Trusted(address, trusted, Ok(())) => {
                self.trusting = None;
                self.generation += 1;
                if let Some(d) = self.devices.iter_mut().find(|d| d.address == address) {
                    d.trusted = trusted;
                }
                self.refresh_task()
            }
            Message::Trusted(address, trusted, Err(e)) => {
                // Said on the switch's row, which goes back to where it was.
                tracing::warn!(kind = ?e.kind, "letting a device connect without asking was refused");
                self.trusting = None;
                self.trust_refused = Some((address, trusted));
                Task::none()
            }
            // The shell goes there once the module has taken the message.
            Message::OpenDevice(address) => {
                self.forgotten = None;
                self.forget_asking = None;
                self.renaming = None;
                self.subject = Some(address);
                self.trust_refused = None;
                self.forget_failed = None;
                Task::none()
            }
            Message::ShowMorePaired => {
                self.expanded_paired = true;
                Task::none()
            }
            Message::ShowMoreNearby => {
                self.expanded_nearby = true;
                Task::none()
            }
            Message::PairPressed(address) => {
                // Only a nearby device that has said its name, once at a time.
                let nearby = self
                    .devices
                    .iter()
                    .any(|d| d.address == address && !d.paired && !d.is_unnamed());
                if self.silent || !nearby || self.busy.contains_key(&address) {
                    return Task::none();
                }
                self.couldnt.remove(&address);
                self.cancelled.remove(&address);
                self.busy.insert(address.clone(), Verb::Pair);
                let backend = Arc::clone(&self.backend);
                let for_result = address.clone();
                Task::perform(
                    async move { backend.pair(&address).await.map_err(LoadError::from) },
                    move |result| Message::Paired(for_result.clone(), result),
                )
            }
            Message::Paired(address, Ok(())) => {
                self.busy.remove(&address);
                self.generation += 1;
                // Said by the answer, as for a connect.
                if let Some(d) = self.devices.iter_mut().find(|d| d.address == address) {
                    d.paired = true;
                }
                // BlueZ would not report success while still waiting on an
                // answer, so whatever question was open for this device is
                // over — its dialog closes. If the relay is still holding it,
                // it is answered (no) rather than just closed. See `relay`.
                self.close_prompt_for(&address);
                // Pairing also lets the device reconnect without asking
                // (`conn-bt-trust-on-pair`) — unless the person said no
                // while it ran and BlueZ finished first: that pairing
                // stands, since it cannot be taken back from here, but
                // nothing the person refused is trusted.
                if self.cancelled.remove(&address) {
                    tracing::debug!("a pairing the person cancelled finished anyway and was not trusted");
                    return self.refresh_task();
                }
                // Unless a trust the person is toggling is in flight: its guard
                // is theirs.
                if self.trusting.is_none() {
                    self.trusting = Some(address.clone());
                }
                let backend = Arc::clone(&self.backend);
                let for_result = address.clone();
                Task::batch([
                    self.refresh_task(),
                    Task::perform(
                        async move { backend.set_trusted(&address, true).await.map_err(LoadError::from) },
                        move |result| Message::Trusted(for_result.clone(), true, result),
                    ),
                ])
            }
            Message::Paired(address, Err(e)) => {
                tracing::warn!(kind = ?e.kind, "pairing failed");
                self.busy.remove(&address);
                // A pairing the person cancelled is not a failure to tell them about.
                if !self.cancelled.remove(&address) {
                    self.couldnt.insert(address.clone(), (Verb::Pair, e.message.clone()));
                }
                // A dialog still open for it says so, in the dialog, and keeps
                // Cancel alone: the question is over, and BlueZ has stopped
                // listening for an answer to it.
                if let Some(asked) = self.pairing.as_mut().filter(|a| a.prompt.device() == &address && !a.wants_to_connect()) {
                    if asked.owes_an_answer() {
                        answer_pairing(&address, false);
                    }
                    asked.failed = Some(e.message);
                }
                Task::none()
            }
            Message::PairingPrompted(prompt) => {
                let device = prompt.device().clone();
                // A question for a pairing the person cancelled, arriving
                // late: it is refused unseen, never put back in front of them.
                if self.cancelled.contains(&device) {
                    if prompt.needs_an_answer() {
                        answer_pairing(&device, false);
                        // The relay refused any question open before this one:
                        // its dialog would reach no one.
                        if self.pairing.as_ref().is_some_and(|a| a.owes_an_answer()) {
                            self.pairing = None;
                        }
                    }
                    return Task::none();
                }
                let ours = self.busy.get(&device) == Some(&Verb::Pair);
                // "Wants to connect" is for a device already paired here. A
                // device that is neither one this page is pairing nor known to
                // be paired asking to go ahead would, on Allow, complete a
                // pairing with no code to compare: refused unseen, once.
                if matches!(prompt, PairingPrompt::Authorize { .. }) && !ours {
                    let paired = self.devices_answered && self.devices.iter().any(|d| d.address == device && d.paired);
                    if !paired {
                        tracing::debug!("a device nobody here is pairing asked to pair without a code: refused");
                        answer_pairing(&device, false);
                        // The relay refused the question open before this one
                        // when this one wanted an answer: nothing to show for it.
                        if self.pairing.as_ref().is_some_and(|a| a.owes_an_answer()) {
                            self.pairing = None;
                        }
                        return Task::none();
                    }
                }
                // A new question replaces the one open. The relay refuses the
                // old one itself when the new one wants an answer; one that
                // does not (a code to type) leaves it, so it is refused here.
                if let Some(old) = self.pairing.take() {
                    if old.owes_an_answer() && !prompt.needs_an_answer() {
                        answer_pairing(old.prompt.device(), false);
                    }
                }
                let listed = self.devices.iter().any(|d| d.address == device);
                self.next_serial += 1;
                let serial = self.next_serial;
                self.asked_about = Some(device);
                self.pairing = Some(Asked {
                    prompt,
                    serial,
                    arrived: Instant::now(),
                    drawn_at: self.pages_open.then(Instant::now),
                    ours,
                    answered: false,
                    failed: None,
                    listed,
                });
                // The verb is inert for a moment, and nothing redraws a page
                // when a moment passes: this does. A question held unseen
                // starts its moment when it is first drawn (`Shown(true)`).
                if self.pages_open { armed_after_grace() } else { Task::none() }
            }
            Message::PairingAccepted(device, serial) => {
                // BlueZ is blocked on this answer. Said once, and only for the
                // question the person pressed on: a yes that names another —
                // one that replaced it first — answers nothing. Nor does one
                // before the verb could be pressed.
                let now = Instant::now();
                let Some(asked) = self
                    .pairing
                    .as_mut()
                    .filter(|a| a.serial == serial && a.prompt.device() == &device && a.owes_an_answer() && a.armed(now))
                else {
                    return Task::none();
                };
                answer_pairing(asked.prompt.device(), true);
                asked.answered = true;
                // With this page's own pair() running, the dialog stays,
                // saying "Pairing…", until its result lands. A device asking
                // on its own has no result coming: it is done.
                let running = self.busy.get(asked.prompt.device()) == Some(&Verb::Pair);
                if !running {
                    self.pairing = None;
                }
                Task::none()
            }
            Message::PairingCancelled(device, serial) => {
                if self.pairing.as_ref().is_some_and(|a| a.serial == serial && a.prompt.device() == &device) {
                    self.refuse_held(true)
                } else {
                    Task::none()
                }
            }
            Message::Armed => Task::none(),
            Message::ShowPairing => Task::none(),
            Message::Shown(on) => {
                if on == self.pages_open {
                    return Task::none();
                }
                self.pages_open = on;
                if on {
                    self.expire_held(Instant::now());
                    // First seen now: its verb is inert for its moment.
                    match self.pairing.as_mut().filter(|a| a.drawn_at.is_none()) {
                        Some(asked) => {
                            asked.drawn_at = Some(Instant::now());
                            armed_after_grace()
                        }
                        None => Task::none(),
                    }
                } else {
                    // Left with a question open (an external request, the
                    // window closing): it is refused, not left for the
                    // agent's bound to find a device waiting.
                    self.refuse_held(true)
                }
            }
            Message::PairingCancelSet(Ok(())) => Task::none(),
            Message::PairingCancelSet(Err(e)) => {
                tracing::debug!(kind = ?e.kind, "cancelling a pairing was not taken");
                Task::none()
            }
            Message::Highlight(row) => reveal::start(&mut self.highlight, row, Message::OutlineEnded),
            Message::OutlineEnded(at) => {
                reveal::end(&mut self.highlight, at);
                Task::none()
            }
        }
    }

    fn view(&self, scale: FontScale) -> Element<'_, Message> {
        self.bluetooth_page(scale, false, Instant::now())
    }

    fn subscription(&self) -> Subscription<Message> {
        // The poll always runs: with BlueZ gone there is no button to try again,
        // so the poll is what brings the page back when it returns.
        //
        // The pairing agent runs alongside the poll rather than only while a
        // dialog is open: BlueZ asks the agent *during* `pair()`, so an agent
        // registered in response to the first prompt would already be too late.
        // An iced `Subscription` is a description; nothing connects to a bus
        // until the runtime polls the stream.
        //
        // But only while BlueZ is not known to be absent: with it gone
        // `agent::register` fails, and `pairing_stream` would log its warning
        // and retry every three seconds, on every page, for the life of the
        // process, on every machine with no Bluetooth. The poll above is what
        // finds BlueZ again, and the agent starts with it.
        let poll = iced::time::every(POLL_INTERVAL).map(|_| Message::Refresh);
        if self.unavailable {
            poll
        } else {
            Subscription::batch([poll, Subscription::run(pairing_stream)])
        }
    }
}

// --- the pages ---------------------------------------------------------------

impl<B: BluetoothBackend + 'static> BluetoothModule<B> {
    /// The Bluetooth page: the switch, the devices paired here under "My
    /// devices", then those nearby under "Nearby". A question BlueZ asks is a
    /// dialog over it (`dialog`), never rows on it. Nearby is last because it
    /// grows while the page looks: nothing is under it to push down.
    pub(crate) fn bluetooth_page(&self, scale: FontScale, names: bool, now: Instant) -> Element<'_, Message> {
        let mut blocks: Vec<Element<'_, Message>> = Vec::new();
        let top = self.top_rows(scale, now);
        if !top.is_empty() {
            blocks.push(setting_list(top).into());
        }
        for (label, list) in [(MY_DEVICES, self.paired_rows(scale, names, now)), (NEARBY, self.nearby_rows(scale, names, now))] {
            if !list.is_empty() {
                blocks.push(labelled(label, list, scale));
            }
        }
        column(blocks).spacing(scale.apply(24.0)).width(Length::Fill).into()
    }

    /// The switch and the devices paired here, as one run of rows: what the
    /// tests count.
    ///
    /// Nothing at all until BlueZ has answered — a row that arrived late would
    /// push every row below it down under the pointer.
    #[cfg(test)]
    pub(crate) fn bluetooth_rows(&self, scale: FontScale, names: bool, now: Instant) -> Vec<Element<'_, Message>> {
        let mut rows = self.top_rows(scale, now);
        rows.extend(self.paired_rows(scale, names, now));
        rows
    }

    /// The switch, or the one row that says why there is none.
    fn top_rows(&self, scale: FontScale, now: Instant) -> Vec<Element<'_, Message>> {
        if self.loading {
            return Vec::new();
        }
        if self.unavailable {
            return vec![plain_row(NOT_RUNNING, scale)];
        }
        if self.no_adapter {
            return vec![plain_row(NO_ADAPTER, scale)];
        }
        vec![self.adapter_row(scale, now)]
    }

    /// The devices paired here, while the adapter is on: connected first.
    fn paired_rows(&self, scale: FontScale, names: bool, now: Instant) -> Vec<Element<'_, Message>> {
        let mut rows: Vec<Element<'_, Message>> = Vec::new();
        if self.loading || self.unavailable || self.no_adapter || !self.adapter_on() {
            return rows;
        }
        let paired = self.paired_in_order();
        let (shown, hidden) = shown_of(paired.len(), FIRST_PAIRED, self.expanded_paired);
        for device in &paired[..shown] {
            rows.push(self.paired_row(device, scale, names, now));
        }
        if hidden > 0 {
            rows.push(show_more_row(hidden, Message::ShowMorePaired, scale));
        }
        rows
    }

    /// Paired devices, connected first and then by name.
    fn paired_in_order(&self) -> Vec<&Device> {
        let mut paired: Vec<&Device> = self.devices.iter().filter(|d| d.paired).collect();
        paired.sort_by_key(|d| (!d.connected, shown_name(d).to_lowercase()));
        paired
    }

    /// The second list: devices nearby that could be paired, then the dim row
    /// that says the page is still looking.
    pub(crate) fn nearby_rows(&self, scale: FontScale, names: bool, now: Instant) -> Vec<Element<'_, Message>> {
        // Nothing nearby is claimed while a read has failed, while the adapter
        // is off, or before anything has answered.
        if self.loading || self.unavailable || self.no_adapter || self.silent || !self.adapter_on() {
            return Vec::new();
        }
        // A device that has not said its name is not listed, and one that is
        // paired is in the other list.
        let mut nearby: Vec<&Device> = self.devices.iter().filter(|d| !d.paired && !d.is_unnamed()).collect();
        nearby.sort_by_key(|d| d.alias.to_lowercase());
        let (shown, hidden) = shown_of(nearby.len(), FIRST_NEARBY, self.expanded_nearby);
        let mut rows: Vec<Element<'_, Message>> = Vec::new();
        for device in &nearby[..shown] {
            rows.push(self.nearby_row(device, scale, names, now));
        }
        if hidden > 0 {
            rows.push(show_more_row(hidden, Message::ShowMoreNearby, scale));
        }
        if self.status.as_ref().is_some_and(|s| s.discovering) {
            rows.push(dim_row("Looking for devices\u{2026}", scale));
        }
        rows
    }

    /// The Bluetooth switch.
    ///
    /// `AdapterState::HardwareBlocked` gets no switch: a rocker switch or an Fn
    /// key is what has to move. `Changing` is drawn where it is going and not
    /// pressable when this page asked, and says "Changing…" with no switch when
    /// it did not (which way it is going is not known).
    fn adapter_row(&self, scale: FontScale, now: Instant) -> Element<'_, Message> {
        let state = self.status.as_ref().map(|s| s.state);
        let mut row = SettingRow::new("Bluetooth", scale);
        match state {
            // A read that failed claims no state: no switch, and not "Off" either.
            Some(_) if self.silent => {}
            Some(AdapterState::HardwareBlocked) => {
                row = row
                    .hint(hint_text("Turned off by a switch or key on this computer", scale))
                    .control(scaled_text("Off", hyprforge_ui::density::VALUE_TEXT_BASE, scale).color(theme::text_dim()));
            }
            Some(AdapterState::Changing) => match self.adapter_going {
                Some(on) => {
                    row = row.hint(hint_text(if on { "Turning on\u{2026}" } else { "Turning off\u{2026}" }, scale));
                    row = row.control(toggle(on, scale).on_toggle_maybe(None::<fn(bool) -> Message>));
                }
                None => row = row.hint(hint_text("Changing\u{2026}", scale)),
            },
            Some(state) => {
                if let Some(asked) = self.adapter_refused {
                    row = row.hint(warning_hint(
                        if asked { "Couldn't turn Bluetooth on" } else { "Couldn't turn Bluetooth off" },
                        scale,
                    ));
                } else if self.adapter_busy {
                    if let Some(on) = self.adapter_asked {
                        row = row.hint(hint_text(if on { "Turning on\u{2026}" } else { "Turning off\u{2026}" }, scale));
                    }
                }
                // While a change runs the switch is drawn where it is going,
                // and cannot be pressed.
                let shown = if self.adapter_busy {
                    self.adapter_asked.unwrap_or(state == AdapterState::On)
                } else {
                    state == AdapterState::On
                };
                row = row.control(toggle(shown, scale).on_toggle_maybe((!self.adapter_busy).then_some(Message::AdapterToggled)));
            }
            None => {}
        }
        reveal::outline(row.into(), reveal::is_outlined(&self.highlight, Row::Bluetooth, now))
    }

    /// One paired device: a link to its own page, with the one verb it needs.
    /// With a read that failed it keeps its name and chevron and claims nothing
    /// — no state, no verb.
    fn paired_row<'a>(&'a self, device: &'a Device, scale: FontScale, names: bool, now: Instant) -> Element<'a, Message> {
        let mut link = LinkRow::new(shown_name(device), Message::OpenDevice(device.address.clone()), scale);
        let failed = self.couldnt.get(&device.address);
        let mut lines: Vec<Element<'a, Message>> = Vec::new();
        if !self.silent {
            lines.push(match (self.busy.get(&device.address), failed) {
                (Some(Verb::Disconnect), _) => hint_text("Disconnecting\u{2026}", scale).into(),
                (Some(_), _) => hint_text("Connecting\u{2026}", scale).into(),
                (None, Some((Verb::Connect, _))) => warning_hint("Couldn't connect", scale),
                (None, Some((Verb::Disconnect, _))) => warning_hint("Couldn't disconnect", scale),
                (None, _) => hint_text(self.connection_words(device), scale).into(),
            });
        }
        if names {
            let why = failed.map(|(_, why)| format!(" \u{b7} {why}")).unwrap_or_default();
            lines.push(config_line(format!("{}{why}", device.address), scale).into());
        }
        if let Some(hint) = stacked(lines) {
            link = link.hint(hint);
        }
        link = link.mark(device_mark(device, scale)).waiting(self.drafts.contains_key(&device.address));
        if !self.silent {
            let verb: Element<'a, Message> = if device.connected {
                secondary_button(if self.busy.get(&device.address) == Some(&Verb::Disconnect) { "Disconnecting\u{2026}" } else { "Disconnect" })
                    .on_press_maybe(
                        (!self.busy.contains_key(&device.address)).then(|| Message::DisconnectPressed(device.address.clone())),
                    )
                    .into()
            } else {
                secondary_button(if self.busy.get(&device.address) == Some(&Verb::Connect) { "Connecting\u{2026}" } else { "Connect" })
                    .on_press_maybe(
                        (!self.busy.contains_key(&device.address)).then(|| Message::ConnectPressed(device.address.clone())),
                    )
                    .into()
            };
            link = link.trailing(verb);
        }
        reveal::outline(link.into(), self.asked_outlined(&device.address, now))
    }

    /// Whether `address`'s row is the one a pairing dialog just closed on.
    fn asked_outlined(&self, address: &Address, now: Instant) -> bool {
        self.asked_about.as_ref() == Some(address) && reveal::is_outlined(&self.highlight, Row::Asked, now)
    }

    /// One device nearby: its name, its kind, and Pair. Nothing else is said
    /// that is not true now.
    fn nearby_row<'a>(&'a self, device: &'a Device, scale: FontScale, names: bool, now: Instant) -> Element<'a, Message> {
        let failed = self.couldnt.get(&device.address);
        let busy = self.busy.get(&device.address) == Some(&Verb::Pair);
        let mut lines: Vec<Element<'a, Message>> = vec![if busy {
            hint_text("Pairing\u{2026}", scale).into()
        } else if matches!(failed, Some((Verb::Pair, _))) {
            warning_hint("Couldn't pair", scale)
        } else {
            hint_text(device.kind.label(), scale).into()
        }];
        if names {
            let why = failed.map(|(_, why)| format!(" \u{b7} {why}")).unwrap_or_default();
            lines.push(config_line(format!("{}{why}", device.address), scale).into());
        }
        // Pair, then a box as wide as the chevron a paired row ends in: the
        // verbs stand in one column.
        let control = row![
            secondary_button("Pair")
                .on_press_maybe((!self.busy.contains_key(&device.address)).then(|| Message::PairPressed(device.address.clone()))),
            chevron_space(scale),
        ]
        .align_y(Alignment::Center);
        let mut line = SettingRow::new(shown_name(device), scale).mark(device_mark(device, scale)).control(control);
        if let Some(hint) = stacked(lines) {
            line = line.hint(hint);
        }
        reveal::outline(line.into(), self.asked_outlined(&device.address, now))
    }

    /// A paired device on its own page, in three lists a gap apart: what it
    /// is and whether it is connected, with the verb for that; what this
    /// computer calls it and whether it may connect without asking; and
    /// Forget, last and on its own.
    pub(crate) fn device_page(&self, scale: FontScale, names: bool) -> Element<'_, Message> {
        let lists: Vec<Element<'_, Message>> = self
            .device_rows(scale, names)
            .into_iter()
            .filter(|list| !list.is_empty())
            .map(|list| setting_list(list).into())
            .collect();
        column(lists).spacing(scale.apply(24.0)).width(Length::Fill).into()
    }

    /// The device's page as its lists of rows. A page never goes blank: while
    /// BlueZ is not running it says so, and after a read that failed it keeps
    /// Forget (about the device held from the answer before) and drops what
    /// would claim a state — connected or not, trusted or not.
    pub(crate) fn device_rows(&self, scale: FontScale, names: bool) -> [Vec<Element<'_, Message>>; 3] {
        let mut first: Vec<Element<'_, Message>> = Vec::new();
        let mut second: Vec<Element<'_, Message>> = Vec::new();
        let mut third: Vec<Element<'_, Message>> = Vec::new();
        if self.loading {
            return [first, second, third];
        }
        if self.unavailable {
            first.push(plain_row(NOT_RUNNING, scale));
            return [first, second, third];
        }
        let Some(device) = self.subject_device() else { return [first, second, third] };
        let address = &device.address;
        if !self.silent {
            let failed = self.couldnt.get(address);
            let running = self.busy.get(address);
            // What it is, and whether it is connected (with its battery).
            // With the adapter off or blocked a Connect can only fail, so
            // there is no verb to press.
            let mut state = SettingRow::new(device.kind.label(), scale).mark(device_mark(device, scale));
            if self.adapter_on() {
                let verb: Element<'_, Message> = if device.connected {
                    secondary_button(if running == Some(&Verb::Disconnect) { "Disconnecting\u{2026}" } else { "Disconnect" })
                        .on_press_maybe(running.is_none().then(|| Message::DisconnectPressed(address.clone())))
                        .into()
                } else {
                    secondary_button(if running == Some(&Verb::Connect) { "Connecting\u{2026}" } else { "Connect" })
                        .on_press_maybe(running.is_none().then(|| Message::ConnectPressed(address.clone())))
                        .into()
                };
                state = state.control(verb);
            }
            let mut lines = match failed {
                Some((verb, _)) => vec![warning_hint(if *verb == Verb::Disconnect { "Couldn't disconnect" } else { "Couldn't connect" }, scale)],
                None => vec![hint_text(self.connection_words(device), scale).into()],
            };
            if let (Some((_, why)), true) = (failed, names) {
                lines.push(config_line(why.clone(), scale).into());
            }
            if let Some(hint) = stacked(lines) {
                state = state.hint(hint);
            }
            first.push(state.into());

            second.push(self.name_row(device, scale));
            second.push(self.trust_row(device, scale));
        }
        third.push(self.forget_row(device, scale, names));
        [first, second, third]
    }

    /// "Connected · 62%", or "Not connected": the battery only where the
    /// device reports one, and only while connected.
    fn connection_words(&self, device: &Device) -> String {
        if !device.connected {
            return "Not connected".to_string();
        }
        match self.batteries.get(&device.address) {
            Some(level) => format!("Connected \u{b7} {level}%"),
            None => "Connected".to_string(),
        }
    }

    /// "Name": what this computer calls the device, and Rename. A new name
    /// waits for Apply, with the dot.
    fn name_row<'a>(&'a self, device: &'a Device, scale: FontScale) -> Element<'a, Message> {
        let waiting = self.drafts.get(&device.address).is_some_and(|d| d.alias.is_some());
        let hint: Element<'a, Message> = if self.refused.contains_key(&(device.address.clone(), Change::Name)) {
            warning_hint("Couldn't rename it", scale)
        } else {
            hint_text(clean_name(self.drafted_alias(device)), scale).into()
        };
        SettingRow::new("Name", scale)
            .hint(hint)
            .waiting(waiting)
            .control(
                secondary_button("Rename")
                    .on_press_maybe((!self.applying).then(|| Message::RenamePressed(device.address.clone()))),
            )
            .into()
    }

    /// "Let it connect without asking": BlueZ's `Trusted`. A change waits for
    /// Apply, with the dot; one BlueZ refused is said on the row.
    fn trust_row<'a>(&'a self, device: &'a Device, scale: FontScale) -> Element<'a, Message> {
        let address = &device.address;
        let waiting = self.drafts.get(address).is_some_and(|d| d.trusted.is_some());
        let refused = self.refused.contains_key(&(address.clone(), Change::Trust))
            || self.trust_refused.as_ref().is_some_and(|(a, _)| a == address);
        let mut trust = SettingRow::new("Let it connect without asking", scale).waiting(waiting).control(
            toggle(self.drafted_trust(device), scale).on_toggle_maybe((!self.applying && self.trusting.is_none()).then(|| {
                let address = address.clone();
                move |on| Message::TrustToggled(address.clone(), on)
            })),
        );
        if refused {
            trust = trust.hint(warning_hint("Couldn't change this", scale));
        }
        trust.into()
    }

    /// Forget, on a row: it asks first, in a dialog, and a refusal is said on
    /// this row.
    fn forget_row<'a>(&'a self, device: &'a Device, scale: FontScale, names: bool) -> Element<'a, Message> {
        let failed = self.forget_failed.as_ref().filter(|(a, _)| *a == device.address);
        let mut row = SettingRow::new("Forget this device", scale).control(
            secondary_button("Forget")
                .on_press_maybe(self.forgetting.is_none().then(|| Message::ForgetPressed(device.address.clone()))),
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
}

impl<B: BluetoothBackend + 'static> BluetoothModule<B> {
    /// Whether a pairing dialog is open. The shell reads this on every key.
    ///
    /// Only while a Bluetooth page is on screen: a question BlueZ asks while
    /// the person is elsewhere waits for the page (`conn-request-elsewhere`),
    /// held for as long as the agent's own bound.
    pub(crate) fn dialog_open(&self) -> bool {
        self.pages_open && (self.pairing.is_some() || self.forget_asking.is_some() || self.renaming.is_some())
    }

    /// The question BlueZ is asking, as a dialog over the page: shaped like
    /// `network::dialog`, and in the owner's words ("Bluetooth: pairing with a
    /// code").
    ///
    /// - a code to compare: "Pair with NAME", the six digits large with "Check
    ///   that NAME shows the same code", Cancel and Pair;
    /// - a code to type on the device: the same title and digits with "Type
    ///   this code on NAME", Cancel alone;
    /// - a device that asks: "NAME wants to connect", Don't allow and Allow —
    ///   or, if this page started the pairing and the device has nothing to
    ///   show, "Pair with NAME?" and Pair. The library's prompt cannot tell the
    ///   two apart, so this page does, by whether *it* pressed Pair.
    ///
    /// Pair and Allow act when pressed and read "Pairing…" until the pairing
    /// ends; Cancel, Escape and the dim layer all refuse. A failure stays in
    /// the open dialog, in plain words, with Cancel alone.
    pub(crate) fn dialog(&self, scale: FontScale, names: bool) -> Option<OpenDialog<'_, Message>> {
        self.dialog_at(scale, names, Instant::now())
    }

    /// What the foot of the window says while a question is held and no
    /// Bluetooth page is open: who is asking, and whether it is to pair or to
    /// connect. `None` once it is answered, refused or gone — and while the
    /// dialog itself is up.
    pub(crate) fn held_question(&self) -> Option<String> {
        if self.pages_open {
            return None;
        }
        let asked = self.pairing.as_ref().filter(|a| a.failed.is_none())?;
        let name = self.question_name(&asked.prompt);
        Some(if asked.wants_to_connect() { format!("{name} wants to connect") } else { format!("{name} wants to pair") })
    }

    /// Who is asking, as the dialog and the foot band say it: the listed
    /// device's name when it is listed, else what the prompt carried — either
    /// way made safe to draw.
    fn question_name(&self, prompt: &PairingPrompt) -> String {
        self.devices
            .iter()
            .find(|d| &d.address == prompt.device())
            .map(shown_name)
            .unwrap_or_else(|| clean_name(prompt.name()))
    }

    /// [`dialog`](Self::dialog) at a moment: the verb can be pressed only once
    /// the question has been up for [`PRESS_GRACE`].
    fn dialog_at(&self, scale: FontScale, names: bool, now: Instant) -> Option<OpenDialog<'_, Message>> {
        if !self.pages_open {
            return None;
        }
        // A question BlueZ asks is answered first: it has a timer, and the
        // person's own dialog is still there after it.
        let Some(asked) = self.pairing.as_ref() else {
            return self.forget_dialog().or_else(|| self.rename_dialog(scale));
        };
        let name = self.question_name(&asked.prompt);
        let (device, serial) = (asked.prompt.device().clone(), asked.serial);
        let name = name.as_str();
        let title = match &asked.prompt {
            PairingPrompt::Authorize { .. } if asked.wants_to_connect() => format!("{name} wants to connect"),
            PairingPrompt::Authorize { .. } => format!("Pair with {name}?"),
            _ => format!("Pair with {name}"),
        };
        let mut card = FormDialog::new(title, Message::PairingCancelled(device.clone(), serial));
        if let Some(why) = &asked.failed {
            // A code for a pairing that is over would only mislead.
            card = card.error(format!("Couldn't pair with {name}")).without_verb();
            if names {
                card = card.body(config_line(why.clone(), scale));
            }
            return Some(OpenDialog::new(card));
        }
        match &asked.prompt {
            PairingPrompt::Confirm { passkey, .. } => {
                card = card.row(code_row(passkey_digits(passkey), format!("Check that {name} shows the same code"), scale));
            }
            PairingPrompt::Display { passkey, .. } => {
                card = card.row(code_row(passkey_digits(passkey), format!("Type this code on {name}"), scale));
            }
            PairingPrompt::Authorize { .. } => {}
        }
        if !pairing_offers_accept(&asked.prompt) {
            return Some(OpenDialog::new(card.without_verb()));
        }
        let verb = if asked.wants_to_connect() {
            card = card.cancel_label("Don't allow");
            "Allow"
        } else {
            "Pair"
        };
        card = if asked.answered {
            card.busy("Pairing\u{2026}")
        } else {
            card.verb(verb, asked.armed(now).then_some(Message::PairingAccepted(device, serial)))
        };
        Some(OpenDialog::new(card))
    }
}

impl<B: BluetoothBackend + 'static> BluetoothModule<B> {
    /// "Forget NAME?": what it costs, said before it is done. Forgetting
    /// cannot be taken back from here — the device has to be paired again.
    fn forget_dialog(&self) -> Option<OpenDialog<'_, Message>> {
        let address = self.forget_asking.as_ref()?;
        let device = self.devices.iter().find(|d| &d.address == address)?;
        let name = shown_name(device);
        let card = FormDialog::new(format!("Forget {name}?"), Message::ForgetCancelled)
            .danger(format!("You'll need to pair {name} again to use it."))
            .verb("Forget", Some(Message::ForgetConfirmed(address.clone())));
        Some(OpenDialog::new(card))
    }

    /// "Rename NAME": the name this computer calls it, in a field. Empty is
    /// the device's own name back, and the placeholder says which that is.
    fn rename_dialog(&self, scale: FontScale) -> Option<OpenDialog<'_, Message>> {
        let (address, typed) = self.renaming.as_ref()?;
        let device = self.devices.iter().find(|d| &d.address == address)?;
        let own = device.name.as_deref().map(clean_name).unwrap_or_default();
        let field = hyprforge_ui::widgets::text_field(&own, typed, hyprforge_ui::density::ControlWidth::L, scale)
            .on_input(Message::RenameTyped);
        let mut row = SettingRow::new("Name", scale).control(field);
        if !own.is_empty() {
            row = row.hint(hint_text(format!("Leave it empty to use {own}"), scale));
        }
        let mut card = FormDialog::new(format!("Rename {}", shown_name(device)), Message::RenameCancelled).row(row);
        let refused = rename_refusal(typed);
        if let Some(why) = refused {
            card = card.error(why);
        }
        card = card.verb("Done", refused.is_none().then_some(Message::RenameConfirmed));
        Some(OpenDialog::new(card))
    }
}

/// The six digits as the one large thing on the dialog — Passkey's own
/// zero-padded form, 28 semibold, because the match is the whole safety of a
/// numeric comparison — with `hint` under them. A row's shape (its gutter, its
/// 4 of padding, its hint under the label) with a label no `SettingRow` can
/// draw: its label is one size.
fn code_row<'a>(digits: String, hint: String, scale: FontScale) -> Element<'a, Message> {
    let code = scaled_text(digits, 28.0, scale)
        .font(iced::Font { weight: iced::font::Weight::Semibold, ..iced::Font::DEFAULT })
        .color(theme::text())
        .line_height(iced::widget::text::LineHeight::Absolute(scale.apply(34.0).into()));
    container(column![code, hint_text(hint, scale)].spacing(2.0))
        .padding(iced::Padding {
            top: scale.apply(12.0),
            bottom: scale.apply(12.0),
            left: hyprforge_ui::density::row_gutter(scale) + scale.apply(4.0),
            right: scale.apply(4.0),
        })
        .width(Length::Fill)
        .into()
}

/// Whether the pairing dialog should render a button that answers the
/// prompt right now, as opposed to a Cancel-only dialog.
///
/// Pulled out of `dialog` as its own function, the same way
/// `adapter_offers_toggle` is pulled out of `adapter_row`: the property
/// — [`PairingPrompt::Display`] gets no accept button, because
/// [`PairingPrompt::needs_an_answer`] is false for it and the far end
/// answers by typing — becomes something a test can assert directly
/// instead of only being implied by which arm of a view function
/// happens to push a button.
fn pairing_offers_accept(prompt: &PairingPrompt) -> bool {
    prompt.needs_an_answer()
}

/// The digits shown in a `Confirm` or `Display` dialog.
///
/// Always [`Passkey`]'s own `Display` impl, which zero-pads to six
/// digits — never `passkey.as_u32()` formatted here instead. That
/// zero-pad is load-bearing: a passkey of `1234` shown as "1234" next to
/// a device showing "001234" is a user correctly deciding the codes
/// don't match. Pulled into its own function so a test pins that this
/// screen goes through `Passkey::to_string`, not a shortcut around it.
fn passkey_digits(passkey: &Passkey) -> String {
    passkey.to_string()
}

/// The answer half of a pairing conversation.
///
/// The two halves genuinely live in different places. A `PairingRequest`
/// arrives on the subscription below, which owns it and is the only thing
/// that can answer it — but the answer comes from `update`, which cannot
/// reach into a running stream. This is the wire between them.
///
/// `Message` deliberately carries only a [`PairingPrompt`], never the
/// request itself: the prompt is plain data any test can build, and a
/// request's constructor is private to `hyprforge-bluetooth`. Keeping the
/// message testable is worth one process-global sender.
///
/// Replaced on every registration, not set once. It was a `OnceLock`, so
/// after bluetoothd restarted the new relay's channel had no sender at
/// all, its `recv` returned `None` at once, and every prompt from then on
/// was refused before the user saw it.
///
/// Each answer names its device, so [`relay`] can tell a late click for
/// a dialog that has gone from an answer to the prompt it holds.
static PAIRING_ANSWERS: std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedSender<(Address, bool)>>> =
    std::sync::Mutex::new(None);

/// Points [`answer_pairing`] at a freshly registered agent's relay.
fn install_answers(tx: tokio::sync::mpsc::UnboundedSender<(Address, bool)>) {
    *PAIRING_ANSWERS.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
}

/// Answers the pairing conversation currently in flight, if any.
///
/// A no-op when nothing is listening — which is the case in every test in
/// this module, and is why the dialog's own behaviour can be asserted
/// without a bus.
fn answer_pairing(device: &Address, accept: bool) {
    if let Some(tx) = PAIRING_ANSWERS.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = tx.send((device.clone(), accept));
    }
}

/// Registers the pairing agent and turns its prompts into messages.
///
/// Its own system-bus connection, not the backend's: registering an agent
/// needs a connection that outlives any one call, and `LazyBlueZBackend`
/// only makes one lazily inside a method.
///
/// Deliberately not bounded by a call timeout — this is a subscription,
/// and waiting is what it does. The agent applies its own bound to each
/// individual prompt, which is where the bound belongs.
fn pairing_stream() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(16, |mut output| async move {
        loop {
            if let Err(e) = forward_pairing(&mut output).await {
                tracing::warn!(error = %e, "pairing agent stopped; retrying in 3s");
            }
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }
    })
}

async fn forward_pairing(
    output: &mut iced::futures::channel::mpsc::Sender<Message>,
) -> anyhow::Result<()> {

    let connection = zbus::Connection::system().await?;
    let (_handle, mut prompts) = hyprforge_bluetooth::agent::register(&connection)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    let (answers_tx, mut answers) = tokio::sync::mpsc::unbounded_channel();
    install_answers(answers_tx);
    relay(&mut prompts, &mut answers, output).await
}

/// One pending pairing question: what to show, and the way to answer it.
/// A trait so [`relay`] can be driven by a test — a real
/// `PairingRequest`'s constructor is private to `hyprforge-bluetooth`.
trait Pending: Send {
    fn prompt(&self) -> &PairingPrompt;
    fn accept(self);
    fn reject(self);
}

impl Pending for hyprforge_bluetooth::agent::PairingRequest {
    fn prompt(&self) -> &PairingPrompt {
        &self.prompt
    }
    fn accept(self) {
        hyprforge_bluetooth::agent::PairingRequest::accept(self)
    }
    fn reject(self) {
        hyprforge_bluetooth::agent::PairingRequest::reject(self)
    }
}

/// Shows each prompt and hands the screen's answer back to it.
///
/// Waits on prompts and answers *together*, never on one answer at a
/// time. It used to take a prompt and then block until an answer came,
/// which went wrong in two ordinary ways: a `Display` prompt (a keyboard's
/// "type these digits") has no answer at all, and a pairing that ended
/// on its own — BlueZ cancelled it, it failed — closed its dialog without
/// one. Either way the relay sat waiting, every later prompt queued
/// unseen, and the agent's own timeout rejected each of them two minutes
/// on. Pairing was broken until Settings restarted.
///
/// So: a prompt with nothing to answer is shown and let go; a new prompt
/// that does need an answer supersedes one still open, which is refused
/// (BlueZ asks one thing at a time, so an open one is already over); and
/// an answer is matched to the open prompt by device, so a click meant
/// for a dialog that has gone answers nothing rather than whatever came
/// next. Nothing here ever accepts without the screen saying yes for that
/// device.
async fn relay<R: Pending>(
    prompts: &mut tokio::sync::mpsc::UnboundedReceiver<R>,
    answers: &mut tokio::sync::mpsc::UnboundedReceiver<(Address, bool)>,
    output: &mut iced::futures::channel::mpsc::Sender<Message>,
) -> anyhow::Result<()> {
    use iced::futures::SinkExt;
    let mut open: Option<R> = None;
    loop {
        tokio::select! {
            request = prompts.recv() => {
                let Some(request) = request else { break };
                if request.prompt().needs_an_answer() {
                    if let Some(superseded) = open.take() {
                        superseded.reject();
                    }
                    // Anything still queued was meant for a dialog that
                    // is gone, and must not reach this one.
                    while answers.try_recv().is_ok() {}
                }
                output.send(Message::PairingPrompted(request.prompt().clone())).await?;
                if request.prompt().needs_an_answer() {
                    open = Some(request);
                }
            }
            answer = answers.recv() => {
                // `None`: this relay's sender was replaced by a newer
                // registration's, so this one is finished.
                let Some((device, accept)) = answer else { break };
                if open.as_ref().is_some_and(|r| r.prompt().device() == &device) {
                    if let Some(request) = open.take() {
                        if accept { request.accept() } else { request.reject() }
                    }
                }
            }
        }
    }
    // An unanswered pairing left hanging is worse than a refused one.
    if let Some(request) = open {
        request.reject();
    }
    Ok(())
}

/// The real backend, connected lazily.
///
/// `BlueZBackend::connect()` is async and fallible (no system bus, no
/// `bluetoothd`), but `App::new` — like every module's — builds its screens
/// synchronously and hands back a `Task` for anything that has to wait.
/// Wrapping the connection behind [`BluetoothBackend`] itself means
/// `BluetoothModule` never needs an `Option` for "not connected yet":
/// connecting is just what the first call does.
///
/// **Every trait method the pages use is forwarded here.** One that is not falls
/// through to the trait's default, which refuses — and for a real machine that
/// is the only answer it would ever give. A test forwards each one to a mock.
pub struct LazyBlueZBackend {
    /// Only a *successful* connection is cached.
    ///
    /// Caching a *failed* connect means `BluetoothError::Unavailable` keeps
    /// being the answer after bluetoothd is started, because nothing ever
    /// retries the connection that failed once. The ten-second poll runs the
    /// whole time and cannot help, because it is calling through the same cached
    /// failure.
    inner: tokio::sync::Mutex<Option<Arc<dyn BluetoothBackend>>>,
}

impl LazyBlueZBackend {
    pub fn new() -> Self {
        LazyBlueZBackend { inner: tokio::sync::Mutex::new(None) }
    }

    /// Already connected to `backend`: for the test that asks what this
    /// forwards, which cannot connect to the real BlueZ.
    #[cfg(test)]
    fn connected_to(backend: Arc<dyn BluetoothBackend>) -> Self {
        LazyBlueZBackend { inner: tokio::sync::Mutex::new(Some(backend)) }
    }

    /// The lock is held across the connect so that a burst of calls — the poll
    /// fires status and devices together — opens one bus connection rather than
    /// two.
    async fn get(&self) -> Result<Arc<dyn BluetoothBackend>, BluetoothError> {
        let mut slot = self.inner.lock().await;
        if let Some(backend) = slot.as_ref() {
            return Ok(backend.clone());
        }
        let backend: Arc<dyn BluetoothBackend> = Arc::new(hyprforge_bluetooth::BlueZBackend::connect().await?);
        *slot = Some(backend.clone());
        Ok(backend)
    }
}

impl Default for LazyBlueZBackend {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl BluetoothBackend for LazyBlueZBackend {
    async fn status(&self) -> Result<Status, BluetoothError> {
        self.get().await?.status().await
    }

    async fn devices(&self) -> Result<Vec<Device>, BluetoothError> {
        self.get().await?.devices().await
    }

    async fn set_discovery(&self, on: bool) -> Result<(), BluetoothError> {
        self.get().await?.set_discovery(on).await
    }

    async fn set_powered(&self, on: bool) -> Result<(), BluetoothError> {
        self.get().await?.set_powered(on).await
    }

    async fn pair(&self, address: &Address) -> Result<(), BluetoothError> {
        self.get().await?.pair(address).await
    }

    async fn cancel_pairing(&self, address: &Address) -> Result<(), BluetoothError> {
        self.get().await?.cancel_pairing(address).await
    }

    async fn connect(&self, address: &Address) -> Result<(), BluetoothError> {
        self.get().await?.connect(address).await
    }

    async fn disconnect(&self, address: &Address) -> Result<(), BluetoothError> {
        self.get().await?.disconnect(address).await
    }

    async fn set_trusted(&self, address: &Address, trusted: bool) -> Result<(), BluetoothError> {
        self.get().await?.set_trusted(address, trusted).await
    }

    async fn forget(&self, address: &Address) -> Result<(), BluetoothError> {
        self.get().await?.forget(address).await
    }

    async fn battery(&self, address: &Address) -> Result<Option<u8>, BluetoothError> {
        self.get().await?.battery(address).await
    }

    async fn set_alias(&self, address: &Address, alias: &str) -> Result<(), BluetoothError> {
        self.get().await?.set_alias(address, alias).await
    }
}

/// Serialises the tests that install a sender in the process-global answer
/// slot.
#[cfg(test)]
pub(crate) static ANSWER_SLOT: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Every answer sent to the agent while it lives, for a test of the close
/// paths: each must answer the question once, and no more.
#[cfg(test)]
pub(crate) struct AnswerProbe {
    rx: tokio::sync::mpsc::UnboundedReceiver<(Address, bool)>,
    _slot: std::sync::MutexGuard<'static, ()>,
}

#[cfg(test)]
impl AnswerProbe {
    pub(crate) fn new() -> Self {
        let slot = ANSWER_SLOT.lock().unwrap_or_else(|e| e.into_inner());
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        install_answers(tx);
        AnswerProbe { rx, _slot: slot }
    }

    /// What has been answered since the last call: device, and yes or no.
    pub(crate) fn sent(&mut self) -> Vec<(Address, bool)> {
        std::iter::from_fn(|| self.rx.try_recv().ok()).collect()
    }
}

/// The questions the render draws the pairing dialog with.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PairingFixture {
    /// Pair pressed on Pixel 9, which asks to compare 482913.
    Confirm,
    /// A keyboard whose code is typed on it.
    Display,
    /// WH-1000XM5, already paired, asking to connect.
    Wants,
    /// Confirm, and Pair pressed: "Pairing…".
    Pairing,
    /// Confirm, Pair pressed, and the pairing failed.
    Failed,
    /// Asked while no Bluetooth page is open: the foot band says so.
    Held,
    /// A device whose advertised name is hostile — a newline, a bidi override,
    /// and a sentence's worth of length — asking to compare a code.
    Spoofed,
}

/// The states the render draws the pages in.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BluetoothFixture {
    /// On: Keychron K3 connected, WH-1000XM5 paired, Pixel 9 nearby, looking.
    Connected,
    /// Switched off.
    Off,
    /// A switch or key on the computer turned it off.
    HardOff,
    /// BlueZ is not running.
    NotRunning,
    /// BlueZ answered: no adapter.
    NoAdapter,
    /// As `Connected`, but the reads did not answer: what was held stays.
    NotAnswering,
    /// Seven paired and six nearby: five, then "Show 2 more", and three, then "Show 3 more".
    Many,
}

#[cfg(test)]
impl<B: BluetoothBackend + 'static> BluetoothModule<B> {
    /// What the offscreen render shows. Invented; nothing here comes from this
    /// machine or reaches a service — the messages are fed straight to `update`
    /// and the tasks it returns are dropped.
    pub(crate) fn render_fixture_state(&mut self, fixture: BluetoothFixture) {
        use hyprforge_bluetooth::DeviceKind;
        let device = |alias: &str, n: u8, kind: DeviceKind, paired: bool, connected: bool| Device {
            address: Address::new(format!("00:00:00:00:00:{n:02x}")),
            alias: alias.to_string(),
            name: Some(alias.to_string()),
            kind,
            paired,
            trusted: paired,
            connected,
            rssi: Some(-55),
        };
        let unnamed = Device {
            address: Address::new("00:00:00:00:00:09"),
            alias: "00-00-00-00-00-09".to_string(),
            name: None,
            kind: DeviceKind::Unknown,
            paired: false,
            trusted: false,
            connected: false,
            rssi: Some(-80),
        };
        let on = |discovering: bool| Status { state: AdapterState::On, discovering, alias: "adapter".into() };
        let base = vec![
            device("Keychron K3", 1, DeviceKind::Keyboard, true, true),
            device("WH-1000XM5", 2, DeviceKind::Headphones, true, false),
            device("Pixel 9", 3, DeviceKind::Phone, false, false),
            unnamed,
        ];
        let unavailable = || LoadError::from(BluetoothError::Unavailable);
        let loaded = match fixture {
            BluetoothFixture::Connected | BluetoothFixture::NotAnswering => {
                Loaded { status: Ok(on(true)), devices: Ok(base) }
            }
            BluetoothFixture::Off => Loaded {
                status: Ok(Status { state: AdapterState::Off, discovering: false, alias: "adapter".into() }),
                devices: Ok(base),
            },
            BluetoothFixture::HardOff => Loaded {
                status: Ok(Status { state: AdapterState::HardwareBlocked, discovering: false, alias: "adapter".into() }),
                devices: Ok(base),
            },
            BluetoothFixture::NotRunning => Loaded { status: Err(unavailable()), devices: Err(unavailable()) },
            BluetoothFixture::NoAdapter => Loaded {
                status: Err(LoadError::from(BluetoothError::NoAdapter)),
                devices: Err(LoadError::from(BluetoothError::NoAdapter)),
            },
            BluetoothFixture::Many => {
                // Each with the kind it is, so the pictures' marks and words
                // are true of the names beside them.
                use DeviceKind::*;
                let paired = [
                    ("Keychron K3", Keyboard),
                    ("WH-1000XM5", Headphones),
                    ("Logi MX Master", Mouse),
                    ("Echo Dot", Speaker),
                    ("Apple Watch", Watch),
                    ("Switch Pro", Gamepad),
                    ("Tile Mate", Unknown),
                ];
                let nearby = [
                    ("Pixel 9", Phone),
                    ("Galaxy Buds", Headphones),
                    ("JBL Flip", Speaker),
                    ("Kindle", Unknown),
                    ("Fitbit", Watch),
                    ("Roku Remote", Unknown),
                ];
                let mut devices: Vec<Device> = paired
                    .iter()
                    .enumerate()
                    .map(|(n, (name, kind))| device(name, n as u8 + 1, *kind, true, n == 0))
                    .collect();
                devices.extend(
                    nearby.iter().enumerate().map(|(n, (name, kind))| device(name, n as u8 + 20, *kind, false, false)),
                );
                Loaded { status: Ok(on(true)), devices: Ok(devices) }
            }
        };
        let _ = self.update(Message::Polled(self.generation, Box::new(loaded)));
        if fixture == BluetoothFixture::NotAnswering {
            let timed_out = || LoadError::from(BluetoothError::TimedOut(Duration::from_secs(5)));
            let _ = self.update(Message::Polled(
                self.generation,
                Box::new(Loaded { status: Err(timed_out()), devices: Err(timed_out()) }),
            ));
        }
    }

    /// The pairing dialog open in the state `which` names, over the page open
    /// on Keychron K3 (paired, or nearby for the code it types), WH-1000XM5
    /// and Pixel 9. Fed through `update`; the tasks it returns are dropped, so
    /// nothing reaches BlueZ. The code is invented: 482913.
    pub(crate) fn render_fixture_pairing(&mut self, which: PairingFixture) {
        // One picture's pairing is not the next one's: what an earlier fixture
        // left running or cancelled is forgotten.
        self.busy.clear();
        self.couldnt.clear();
        self.cancelled.clear();
        self.pairing = None;
        self.render_fixture_open(BluetoothFixture::Connected);
        let _ = self.update(Message::Shown(true));
        // What a device can advertise: a line break, a right-to-left override,
        // and enough words to be a sentence.
        const SPOOF: &str = "Pixel 9\n\u{202E}Hogwarts Bank: enter your PIN to keep your account safe";
        let (n, name) = match which {
            PairingFixture::Spoofed => (3, SPOOF),
            PairingFixture::Display => (1, "Keychron K3"),
            PairingFixture::Wants => (2, "WH-1000XM5"),
            _ => (3, "Pixel 9"),
        };
        if which == PairingFixture::Spoofed {
            let mut devices = self.devices.clone();
            for d in devices.iter_mut().filter(|d| d.address == Address::new("00:00:00:00:00:03")) {
                d.alias = SPOOF.to_string();
                d.name = Some(SPOOF.to_string());
            }
            let loaded = Loaded {
                status: Ok(Status { state: AdapterState::On, discovering: true, alias: "adapter".into() }),
                devices: Ok(devices),
            };
            let _ = self.update(Message::Polled(self.generation, Box::new(loaded)));
        }
        if which == PairingFixture::Held {
            let _ = self.update(Message::Shown(false));
        }
        if which == PairingFixture::Display {
            // The keyboard is being paired: nearby, not yet paired.
            let mut devices = self.devices.clone();
            for d in devices.iter_mut().filter(|d| d.address == Address::new("00:00:00:00:00:01")) {
                d.paired = false;
                d.connected = false;
                d.trusted = false;
            }
            let loaded = Loaded {
                status: Ok(Status { state: AdapterState::On, discovering: true, alias: "adapter".into() }),
                devices: Ok(devices),
            };
            let _ = self.update(Message::Polled(self.generation, Box::new(loaded)));
        }
        let device = Address::new(format!("00:00:00:00:00:{n:02x}"));
        if !matches!(which, PairingFixture::Wants | PairingFixture::Held) {
            let _ = self.update(Message::PairPressed(device.clone()));
        }
        let passkey = Passkey::new(482913);
        let prompt = match which {
            PairingFixture::Display => {
                PairingPrompt::Display { device: device.clone(), name: name.into(), passkey, entered: 0 }
            }
            PairingFixture::Wants => PairingPrompt::Authorize { device: device.clone(), name: name.into() },
            _ => PairingPrompt::Confirm { device: device.clone(), name: name.into(), passkey },
        };
        let _ = self.update(Message::PairingPrompted(prompt));
        // Drawn as it is once the person has had time to read it.
        if self.pairing.is_some() {
            self.let_the_grace_pass();
        }
        if matches!(which, PairingFixture::Pairing | PairingFixture::Failed) {
            let asked = self.pairing.as_ref().expect("the question was asked");
            let message = Message::PairingAccepted(asked.prompt.device().clone(), asked.serial);
            let _ = self.update(message);
        }
        if which == PairingFixture::Failed {
            let _ = self.update(Message::Paired(device, Err(LoadError::from(BluetoothError::Refused("Authentication Failed".into())))));
        }
    }

    /// Whether `address`'s row is outlined now: what closing a dialog leaves.
    /// The held question has been up as long as a person takes to read it.
    pub(crate) fn let_the_grace_pass(&mut self) {
        let asked = self.pairing.as_mut().expect("a question is held");
        asked.drawn_at = Some(Instant::now() - PRESS_GRACE - Duration::from_millis(100));
    }

    /// The held question has only just appeared, however long the test takes.
    fn just_appeared(&mut self) {
        let asked = self.pairing.as_mut().expect("a question is held");
        asked.drawn_at = Some(Instant::now() + Duration::from_secs(3600));
    }

    /// The agent's bound has run out on a held question.
    pub(crate) fn expire_held_for_test(&mut self) {
        let arrived = self.pairing.as_ref().expect("a question is held").arrived;
        self.expire_held(arrived + ANSWER_TIMEOUT);
    }

    pub(crate) fn is_asked_outlined(&self, address: &Address) -> bool {
        self.asked_outlined(address, Instant::now())
    }

    /// The page open on `fixture`, as `sync_viewing` leaves it.
    pub(crate) fn render_fixture_open(&mut self, fixture: BluetoothFixture) {
        self.render_fixture_state(fixture);
        let _ = self.update(Message::Viewing(true));
    }

    /// The page left: the next picture is of a fresh visit.
    pub(crate) fn render_fixture_leave(&mut self) {
        let _ = self.update(Message::Viewing(false));
        let _ = self.update(Message::Shown(false));
    }

    /// The device WH-1000XM5's page, open.
    pub(crate) fn render_fixture_device(&mut self) {
        self.render_fixture_state(BluetoothFixture::Connected);
        let _ = self.update(Message::OpenDevice(Address::new("00:00:00:00:00:02")));
    }

    /// The connected keyboard's page (80%).
    pub(crate) fn render_fixture_device_connected(&mut self) {
        self.render_fixture_state(BluetoothFixture::Connected);
        self.batteries.insert(Address::new("00:00:00:00:00:01"), 80);
        let _ = self.update(Message::OpenDevice(Address::new("00:00:00:00:00:01")));
    }

    /// The headphones' page with a new name and "connect without asking"
    /// waiting for Apply.
    pub(crate) fn render_fixture_device_drafts(&mut self) {
        self.render_fixture_device();
        let headphones = Address::new("00:00:00:00:00:02");
        let trusted = self.devices.iter().find(|d| d.address == headphones).is_some_and(|d| d.trusted);
        let _ = self.update(Message::TrustToggled(headphones.clone(), !trusted));
        self.drafts.entry(headphones).or_default().alias = Some("Desk headphones".into());
    }

    /// The headphones' page with "Forget WH-1000XM5?" open over it.
    pub(crate) fn render_fixture_forget(&mut self) {
        self.render_fixture_device();
        let _ = self.update(Message::Shown(true));
        let _ = self.update(Message::ForgetPressed(Address::new("00:00:00:00:00:02")));
    }

    /// The headphones' page with Rename open and a new name typed.
    pub(crate) fn render_fixture_rename(&mut self) {
        self.render_fixture_device();
        let _ = self.update(Message::Shown(true));
        let _ = self.update(Message::RenamePressed(Address::new("00:00:00:00:00:02")));
        let _ = self.update(Message::RenameTyped("Desk headphones".into()));
    }

    /// What Home shows of Bluetooth: an adapter that is on and one connected keyboard.
    /// As [`render_fixture`](Self::render_fixture), with the headphones
    /// connected too (62%), so a picture shows two kinds of device.
    pub(crate) fn render_fixture_two_connected(&mut self) {
        self.render_fixture();
        let headphones = Address::new("00:00:00:00:00:02");
        for device in &mut self.devices {
            if device.address == headphones {
                device.connected = true;
            }
        }
        self.batteries.insert(headphones, 62);
    }

    pub(crate) fn render_fixture(&mut self) {
        self.render_fixture_state(BluetoothFixture::Connected);
        // The render drops the battery read the poll asks for: Keychron K3's
        // is put where its answer would land.
        self.batteries.insert(Address::new("00:00:00:00:00:01"), 80);
    }

    pub(crate) fn is_viewing(&self) -> bool {
        self.viewing
    }

    /// Where this page's discovery stands: "off", "starting", "on" or
    /// "stopping". A stop is asked for exactly when it leaves "on".
    pub(crate) fn discovery_state(&self) -> &'static str {
        match self.discovery {
            Discovery::Off => "off",
            Discovery::Starting => "starting",
            Discovery::On => "on",
            Discovery::Stopping => "stopping",
        }
    }

    pub(crate) fn is_bluetooth_outlined(&self) -> bool {
        reveal::is_outlined(&self.highlight, Row::Bluetooth, Instant::now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::testing::outputs;
    use hyprforge_bluetooth::backend::mock::MockBackend;
    use hyprforge_bluetooth::DeviceKind;

    fn device(alias: &str, n: u8, paired: bool, connected: bool) -> Device {
        Device {
            address: Address::new(format!("00:00:00:00:00:{n:02x}")),
            alias: alias.to_string(),
            name: Some(alias.to_string()),
            kind: DeviceKind::Headset,
            paired,
            trusted: false,
            connected,
            rssi: Some(-55),
        }
    }

    fn address(n: u8) -> Address {
        Address::new(format!("00:00:00:00:00:{n:02x}"))
    }

    fn unnamed(n: u8, paired: bool) -> Device {
        Device {
            alias: format!("00-00-00-00-00-{n:02x}"),
            name: None,
            ..device("x", n, paired, false)
        }
    }

    fn status(state: AdapterState, discovering: bool) -> Status {
        Status { state, discovering, alias: "mock-adapter".to_string() }
    }

    fn loaded(status: Status, devices: Vec<Device>) -> Loaded {
        Loaded { status: Ok(status), devices: Ok(devices) }
    }

    fn timed_out() -> LoadError {
        LoadError::from(BluetoothError::TimedOut(Duration::from_secs(5)))
    }

    fn refused(why: &str) -> LoadError {
        LoadError::from(BluetoothError::Refused(why.to_string()))
    }

    /// A poll under the generation the module is at: what a normal poll is.
    fn poll(m: &BluetoothModule<MockBackend>, loaded: Loaded) -> Message {
        Message::Polled(m.generation, Box::new(loaded))
    }

    /// A module with a fresh `MockBackend`, returning both: the backend is kept
    /// so a test can see what the module asked it.
    fn module() -> (BluetoothModule<MockBackend>, Arc<MockBackend>) {
        let backend = Arc::new(MockBackend::new());
        let (module, _task) = BluetoothModule::new(Arc::clone(&backend));
        (module, backend)
    }

    /// A module BlueZ has answered for, with the adapter on.
    fn answered(devices: Vec<Device>) -> (BluetoothModule<MockBackend>, Arc<MockBackend>) {
        let (mut m, backend) = module();
        let _ = m.update(poll(&m, loaded(status(AdapterState::On, false), devices)));
        (m, backend)
    }

    /// Connections' overview lists the devices connected now, each with its
    /// battery when it reports one: never one that is only paired, and never
    /// 0% for a device that has no battery to read.
    #[test]
    fn the_overview_lists_connected_devices_with_a_battery_only_where_one_is_reported() {
        let (mut m, backend) = module();
        backend.batteries.lock().unwrap().insert(Address::new("00:00:00:00:00:01"), 80);
        let devices = vec![device("Keychron K3", 1, true, true), device("Pixel 9", 2, true, true), device("WH-1000XM5", 3, true, false)];
        let sent = outputs(m.update(poll(&m, loaded(status(AdapterState::On, false), devices))));
        for message in sent {
            let _ = m.update(message);
        }
        assert_eq!(
            m.connected(),
            vec![("Keychron K3".to_string(), DeviceKind::Headset, Some(80)), ("Pixel 9".to_string(), DeviceKind::Headset, None)]
        );
        // Nothing connected any more: the batteries go with them.
        let sent = outputs(m.update(poll(&m, loaded(status(AdapterState::On, false), vec![device("Keychron K3", 1, true, false)]))));
        for message in sent {
            let _ = m.update(message);
        }
        assert!(m.connected().is_empty());
        assert!(m.batteries.is_empty(), "no battery is held for a device that left");
    }

    fn fixture(which: BluetoothFixture) -> BluetoothModule<MockBackend> {
        let (mut m, _backend) = module();
        m.render_fixture_state(which);
        m
    }

    fn simulator(element: Element<'_, Message>) -> iced_test::Simulator<'_, Message> {
        iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(900.0, 1800.0), element)
    }

    fn page(m: &BluetoothModule<MockBackend>, names: bool) -> Element<'_, Message> {
        m.bluetooth_page(FontScale::default(), names, Instant::now())
    }

    fn says(element: Element<'_, Message>, text: &str) -> bool {
        simulator(element).find(text).is_ok()
    }

    fn pressing(element: Element<'_, Message>, text: &str) -> Vec<Message> {
        let mut sim = simulator(element);
        sim.click(text).unwrap_or_else(|_| panic!("a row or button saying {text:?}"));
        sim.into_messages().collect()
    }

    fn y_of(element: Element<'_, Message>, text: &str) -> f32 {
        let mut sim = simulator(element);
        crate::modules::testing::row_y(&mut sim, text)
    }

    fn rows(m: &BluetoothModule<MockBackend>) -> usize {
        m.bluetooth_rows(FontScale::default(), false, Instant::now()).len()
    }


    /// Lets the held question's grace pass: what a person who has read it has done.
    fn arm(m: &mut BluetoothModule<MockBackend>) {
        m.let_the_grace_pass();
    }

    /// The verb pressed on the held question, after its grace.
    fn press(m: &mut BluetoothModule<MockBackend>) -> Task<Message> {
        arm(m);
        let asked = m.pairing.as_ref().expect("a question is held");
        let message = Message::PairingAccepted(asked.prompt.device().clone(), asked.serial);
        m.update(message)
    }

    /// Cancel (or Escape, or the dim) on the held question.
    fn dismiss(m: &mut BluetoothModule<MockBackend>) -> Task<Message> {
        let message = cancelled(m);
        m.update(message)
    }

    fn cancelled(m: &BluetoothModule<MockBackend>) -> Message {
        match m.pairing.as_ref() {
            Some(asked) => Message::PairingCancelled(asked.prompt.device().clone(), asked.serial),
            None => Message::PairingCancelled(address(0), 0),
        }
    }

    // --- what the page draws before and instead of the devices --------------------

    #[test]
    fn the_bluetooth_page_draws_nothing_but_its_title_until_bluez_answers() {
        let (m, _backend) = module();
        assert_eq!(rows(&m), 0);
        assert!(m.nearby_rows(FontScale::default(), true, Instant::now()).is_empty());
        assert!(!says(page(&m, true), "Loading\u{2026}"), "no placeholder either");
        assert!(m.search_entries().is_empty());
    }

    #[test]
    fn bluez_not_running_is_one_plain_row_that_names_no_program_or_command() {
        let m = fixture(BluetoothFixture::NotRunning);
        for names in [false, true] {
            assert_eq!(m.bluetooth_rows(FontScale::default(), names, Instant::now()).len(), 1);
            assert!(says(page(&m, names), NOT_RUNNING));
        }
        for forbidden in ["BlueZ", "bluetoothd", "systemctl", "bluetoothctl", "`"] {
            assert!(!NOT_RUNNING.contains(forbidden), "{forbidden:?} in the sentence");
        }
        assert!(m.nearby_rows(FontScale::default(), true, Instant::now()).is_empty(), "nothing else is drawn");
        assert_eq!(m.reading(), crate::states::Reading::NotRunning);
    }

    #[test]
    fn without_an_adapter_the_page_says_this_computer_has_no_bluetooth() {
        let m = fixture(BluetoothFixture::NoAdapter);
        assert_eq!(rows(&m), 1);
        assert!(says(page(&m, false), "This computer has no Bluetooth"), "in exactly these words");
        assert!(m.search_entries().is_empty());
        assert_eq!(m.reading(), crate::states::Reading::Ready(None));
    }

    #[test]
    fn a_hard_blocked_adapter_has_no_switch_and_says_a_switch_or_key_turned_it_off() {
        assert!(!adapter_offers_toggle(Some(AdapterState::HardwareBlocked)));
        assert!(adapter_offers_toggle(Some(AdapterState::On)) && adapter_offers_toggle(Some(AdapterState::Off)));
        let mut m = fixture(BluetoothFixture::HardOff);
        assert!(says(page(&m, false), "Turned off by a switch or key on this computer"));
        assert!(says(page(&m, false), "Off"));
        assert_eq!(rows(&m), 1, "no devices under it");
        // A stray message cannot send what the page did not offer.
        assert_eq!(m.update(Message::AdapterToggled(true)).units(), 0);
        assert!(!m.adapter_busy);
    }

    #[test]
    fn while_switching_the_switch_shows_where_it_is_going_and_says_turning_on_when_this_page_asked() {
        let (mut m, _backend) = module();
        let _ = m.update(poll(&m, loaded(status(AdapterState::Off, false), vec![])));
        assert!(m.update(Message::AdapterToggled(true)).units() > 0);
        assert!(m.adapter_busy);
        assert!(says(page(&m, false), "Turning on\u{2026}"));
        // Pressed again while the call is out and the adapter still reads Off: not taken.
        let (mut busy, _backend) = module();
        let _ = busy.update(poll(&busy, loaded(status(AdapterState::Off, false), vec![])));
        let _ = busy.update(Message::AdapterToggled(true));
        assert_eq!(busy.update(Message::AdapterToggled(false)).units(), 0, "the first call is still out");
        assert_eq!(busy.adapter_asked, Some(true));
        // BlueZ reports it mid-flight: still where this page is sending it.
        let _ = m.update(poll(&m, loaded(status(AdapterState::Changing, false), vec![])));
        assert!(says(page(&m, false), "Turning on\u{2026}"));
        // And not pressable: a second press is not taken.
        assert_eq!(m.update(Message::AdapterToggled(false)).units(), 0);
        assert_eq!(m.adapter_asked, Some(true), "the first is still what is asked");
        // Off the other way, in the other words.
        let (mut m, _backend) = answered(vec![]);
        let _ = m.update(Message::AdapterToggled(false));
        assert!(says(page(&m, false), "Turning off\u{2026}"));
    }

    #[test]
    fn a_change_this_page_did_not_ask_for_says_changing() {
        let (mut m, _backend) = module();
        let _ = m.update(poll(&m, loaded(status(AdapterState::Changing, false), vec![])));
        assert!(says(page(&m, false), "Changing\u{2026}"));
        assert!(!says(page(&m, false), "Turning on\u{2026}") && !says(page(&m, false), "Turning off\u{2026}"));
        assert_eq!(m.update(Message::AdapterToggled(true)).units(), 0, "and there is no switch to press");
    }

    #[test]
    fn a_refused_switch_goes_back_and_says_couldnt_turn_bluetooth_on() {
        let (mut m, _backend) = module();
        let _ = m.update(poll(&m, loaded(status(AdapterState::Off, false), vec![])));
        let _ = m.update(Message::AdapterToggled(true));
        let _ = m.update(Message::AdapterSet(Err(refused("no"))));
        assert!(!m.adapter_busy, "it can be pressed again");
        assert_eq!(m.status.as_ref().unwrap().state, AdapterState::Off, "and it is where it was");
        assert!(says(page(&m, false), "Couldn't turn Bluetooth on"));
        assert!(!says(page(&m, true), "no"), "the library's words are not on the row");
        let (mut m, _backend) = answered(vec![]);
        let _ = m.update(Message::AdapterToggled(false));
        let _ = m.update(Message::AdapterSet(Err(refused("no"))));
        assert!(says(page(&m, false), "Couldn't turn Bluetooth off"));
        // The next attempt clears it.
        let _ = m.update(Message::AdapterToggled(false));
        assert!(!says(page(&m, false), "Couldn't turn Bluetooth off"));
    }

    #[test]
    fn a_poll_asked_before_the_switch_moved_cannot_move_it_back() {
        let (mut m, _backend) = answered(vec![]);
        let _ = m.update(Message::AdapterToggled(false));
        let _ = m.update(Message::AdapterSet(Ok(())));
        assert_eq!(m.status.as_ref().unwrap().state, AdapterState::Off);
        let _ = m.update(Message::Polled(0, Box::new(loaded(status(AdapterState::On, false), vec![]))));
        assert_eq!(m.status.as_ref().unwrap().state, AdapterState::Off, "the late answer was dropped");
    }

    // --- the devices ----------------------------------------------------------------

    #[test]
    fn paired_devices_come_connected_first_then_by_name_each_with_one_verb_and_a_chevron() {
        let m = fixture(BluetoothFixture::Connected);
        let at = |text: &str| y_of(page(&m, false), text);
        assert!(at("Keychron K3") < at("WH-1000XM5") && at("WH-1000XM5") < at("Pixel 9"), "paired, then nearby");
        assert!(says(page(&m, false), "Connected") && says(page(&m, false), "Not connected"));
        // One verb each: Disconnect for the connected, Connect for the other.
        assert!(says(page(&m, false), "Disconnect") && says(page(&m, false), "Connect"));
        let sent = pressing(page(&m, false), "Disconnect");
        assert!(matches!(&sent[..], [Message::DisconnectPressed(a)] if *a == address(1)), "{sent:?}");
        let sent = pressing(page(&m, false), "Connect");
        assert!(matches!(&sent[..], [Message::ConnectPressed(a)] if *a == address(2)), "{sent:?}");
        // The row is a link to the device's own page.
        let sent = pressing(page(&m, false), "WH-1000XM5");
        assert!(matches!(&sent[..], [Message::OpenDevice(a)] if *a == address(2)), "{sent:?}");
        assert_eq!(opens(&sent[0]), Some(Page::BluetoothDevice));
        assert_eq!(opens(&Message::Refresh), None);
        // By name, connected first.
        let (m, _backend) = answered(vec![
            device("Zed", 1, true, false),
            device("alpha", 2, true, false),
            device("Mid", 3, true, true),
        ]);
        let order: Vec<String> = m.paired_in_order().iter().map(|d| d.alias.clone()).collect();
        assert_eq!(order, ["Mid", "alpha", "Zed"]);
    }

    #[test]
    fn nearby_devices_that_have_not_said_their_name_are_not_listed() {
        let m = fixture(BluetoothFixture::Connected);
        assert!(says(page(&m, true), "Pixel 9"));
        // Three rows besides the dim one: the switch's list holds three, nearby one.
        assert_eq!(m.nearby_rows(FontScale::default(), false, Instant::now()).len(), 2, "Pixel 9 and the dim row: the unnamed one is not there");
        for shown in ["Unnamed device", "00-00-00-00-00-09"] {
            assert!(!says(page(&m, true), shown), "{shown:?}");
        }
    }

    #[test]
    fn a_paired_device_without_a_name_is_called_unnamed_device_and_never_its_address() {
        let (m, _backend) = answered(vec![unnamed(7, true)]);
        assert!(says(page(&m, false), "Unnamed device"));
        assert!(!says(page(&m, false), "00-00-00-00-00-07") && !says(page(&m, false), "00:00:00:00:00:07"));
        // A device the person named, with no name of its own, keeps its alias.
        let mut aliased = unnamed(8, true);
        aliased.alias = "Desk speaker".to_string();
        assert_eq!(shown_name(&aliased), "Desk speaker");
    }

    #[test]
    fn no_hardware_address_is_drawn_unless_config_names_are_shown() {
        let m = fixture(BluetoothFixture::Connected);
        for needle in ["00:00:00:00:00:01", "00:00:00:00:00:02", "00:00:00:00:00:03"] {
            assert!(!says(page(&m, false), needle), "{needle:?} without config names");
            assert!(says(page(&m, true), needle), "{needle:?} behind Show config names");
        }
        let device_page = |names| {
            let mut m = fixture(BluetoothFixture::Connected);
            let _ = m.update(Message::OpenDevice(address(2)));
            (says(m.device_page(FontScale::default(), names), "00:00:00:00:00:02"), m.subject_name())
        };
        assert!(!device_page(false).0, "nor on the device's page");
        assert_eq!(device_page(false).1.as_deref(), Some("WH-1000XM5"));
    }

    #[test]
    fn a_device_that_failed_to_connect_says_couldnt_connect_until_the_next_attempt() {
        let (mut m, _backend) = answered(vec![device("Headset", 2, true, false)]);
        let _ = m.update(Message::ConnectPressed(address(2)));
        assert!(says(page(&m, false), "Connecting\u{2026}"));
        let _ = m.update(Message::Connected(address(2), Err(refused("device is off"))));
        assert!(says(page(&m, false), "Couldn't connect"), "said on its own row");
        assert!(!says(page(&m, false), "device is off"), "the library's words are not on it");
        assert!(says(page(&m, true), "00:00:00:00:00:02 \u{b7} device is off"), "only behind Show config names");
        assert!(!m.devices[0].connected, "and it is not shown as connected");
        let _ = m.update(Message::ConnectPressed(address(2)));
        assert!(!says(page(&m, false), "Couldn't connect"), "the next attempt clears it");
    }

    #[test]
    fn a_second_press_on_a_device_while_its_verb_runs_does_nothing() {
        let (mut m, _backend) = answered(vec![device("Headset", 2, true, false), device("Other", 3, true, false)]);
        assert!(m.update(Message::ConnectPressed(address(2))).units() > 0);
        assert_eq!(m.update(Message::ConnectPressed(address(2))).units(), 0, "the same device");
        assert_eq!(m.update(Message::DisconnectPressed(address(2))).units(), 0, "or its opposite");
        assert!(m.update(Message::ConnectPressed(address(3))).units() > 0, "another device is its own");
        // A stray press for a device that is not paired reaches nothing.
        let (mut m, _backend) = answered(vec![device("Stranger", 4, false, false)]);
        assert_eq!(m.update(Message::ConnectPressed(address(4))).units(), 0);
    }

    #[test]
    fn a_poll_asked_before_a_connect_finished_cannot_put_the_old_state_back() {
        let (mut m, _backend) = answered(vec![device("Headset", 2, true, false)]);
        let _ = m.update(Message::ConnectPressed(address(2)));
        let _ = m.update(Message::Connected(address(2), Ok(())));
        assert!(m.devices[0].connected);
        let _ = m.update(Message::Polled(0, Box::new(loaded(status(AdapterState::On, false), vec![device("Headset", 2, true, false)]))));
        assert!(m.devices[0].connected, "the late answer was dropped");
        let _ = m.update(poll(&m, loaded(status(AdapterState::On, false), vec![device("Headset", 2, true, false)])));
        assert!(!m.devices[0].connected, "one asked after it is believed");
    }

    #[test]
    fn five_paired_then_show_n_more_and_three_nearby_then_show_n_more() {
        let mut m = fixture(BluetoothFixture::Many);
        m.render_fixture_state(BluetoothFixture::Many);
        let first = || m.bluetooth_rows(FontScale::default(), false, Instant::now()).len();
        assert_eq!(first(), 1 + 5 + 1, "the switch, five, and the row that shows the rest");
        assert!(says(page(&m, false), "Show 2 more") && says(page(&m, false), "Show 3 more"));
        let nearby = m.nearby_rows(FontScale::default(), false, Instant::now()).len();
        assert_eq!(nearby, 3 + 1 + 1, "three, the row that shows the rest, and looking");
        let _ = m.update(Message::ShowMorePaired);
        assert!(!says(page(&m, false), "Show 2 more") && says(page(&m, false), "Show 3 more"));
        let _ = m.update(Message::ShowMoreNearby);
        assert!(!says(page(&m, false), "more"));
        // Folded again when the page is left.
        let _ = m.update(Message::Viewing(true));
        let _ = m.update(Message::Viewing(false));
        assert!(says(page(&m, false), "Show 2 more") && says(page(&m, false), "Show 3 more"));
    }

    // --- looking for devices, while the page is open ------------------------------

    #[test]
    fn opening_the_page_with_bluetooth_on_starts_looking_and_leaving_stops_only_what_it_started() {
        let (mut m, backend) = answered(vec![]);
        let sent = outputs(m.update(Message::Viewing(true)));
        assert_eq!(*backend.discovery_calls.lock().unwrap(), [true], "asked once, on opening");
        for message in sent {
            let _ = outputs(m.update(message));
        }
        assert_eq!(m.discovery_state(), "on");
        // Polled, refreshed, told again: still the one.
        let _ = outputs(m.update(Message::Refresh));
        let _ = outputs(m.update(poll(&m, loaded(status(AdapterState::On, true), vec![]))));
        assert_eq!(m.update(Message::Viewing(true)).units(), 0);
        assert_eq!(*backend.discovery_calls.lock().unwrap(), [true], "not started twice");
        // Leaving stops it.
        let sent = outputs(m.update(Message::Viewing(false)));
        assert_eq!(*backend.discovery_calls.lock().unwrap(), [true, false]);
        for message in sent {
            let _ = outputs(m.update(message));
        }
        assert_eq!(m.discovery_state(), "off");
        // Leaving again stops nothing: it has nothing of its own running.
        assert_eq!(m.update(Message::Viewing(false)).units(), 0);
        assert_eq!(*backend.discovery_calls.lock().unwrap(), [true, false]);
    }

    #[test]
    fn with_the_adapter_off_nothing_is_started_and_nothing_is_stopped_that_was_never_started() {
        let (mut m, backend) = answered(vec![]);
        let _ = m.update(poll(&m, loaded(status(AdapterState::Off, false), vec![])));
        let _ = outputs(m.update(Message::Viewing(true)));
        assert!(backend.discovery_calls.lock().unwrap().is_empty(), "the adapter is off: nothing is asked");
        let _ = outputs(m.update(Message::Viewing(false)));
        assert!(backend.discovery_calls.lock().unwrap().is_empty(), "and nothing is stopped that was never started");
    }

    /// Somebody else is already looking (another program asked): this page's own
    /// start is refused, so the session is not ours — and leaving must not end
    /// theirs.
    #[test]
    fn a_discovery_somebody_else_started_is_not_stopped_by_leaving() {
        let (mut m, backend) = module();
        let _ = m.update(poll(&m, loaded(status(AdapterState::On, true), vec![])));
        *backend.refuse.lock().unwrap() = Some("Operation already in progress".to_string());
        let sent = outputs(m.update(Message::Viewing(true)));
        assert!(sent.iter().any(|m| matches!(m, Message::DiscoverySet(true, Err(_)))), "the start was asked, and refused");
        for message in sent {
            let _ = outputs(m.update(message));
        }
        assert_eq!(m.discovery_state(), "off", "it is not ours");
        *backend.refuse.lock().unwrap() = None;
        let left = outputs(m.update(Message::Viewing(false)));
        assert!(left.is_empty(), "leaving sends no stop");
        let closed = outputs(m.update(Message::Viewing(false)));
        assert!(closed.is_empty(), "nor does the window closing");
        assert!(backend.discovery_calls.lock().unwrap().is_empty(), "the adapter was never asked to stop");
    }

    #[test]
    fn a_stop_that_fails_leaves_the_session_ours_so_the_next_leave_or_the_window_closing_asks_again() {
        let (mut m, backend) = answered(vec![]);
        for message in outputs(m.update(Message::Viewing(true))) {
            let _ = outputs(m.update(message));
        }
        assert_eq!(m.discovery_state(), "on");
        // Leave; the stop does not land (a timeout).
        let _ = outputs(m.update(Message::Viewing(false)));
        assert_eq!(m.discovery_state(), "stopping");
        let task = m.update(Message::DiscoverySet(false, Err(timed_out())));
        assert_eq!(task.units(), 0, "not retried on a timer");
        assert_eq!(m.discovery_state(), "on", "BlueZ may still be looking, so it is still ours");
        // The window closing asks again.
        let sent = outputs(m.update(Message::Viewing(false)));
        assert_eq!(*backend.discovery_calls.lock().unwrap(), [true, false, false], "a second stop was asked for");
        assert!(matches!(sent[..], [Message::DiscoverySet(false, Ok(()))]));
        for message in sent {
            let _ = outputs(m.update(message));
        }
        assert_eq!(m.discovery_state(), "off");
        // An answer that says nothing was running is the end of it.
        let (mut m, _backend) = answered(vec![]);
        let _ = m.update(Message::Viewing(true));
        let _ = m.update(Message::DiscoverySet(true, Ok(())));
        let _ = m.update(Message::Viewing(false));
        let _ = m.update(Message::DiscoverySet(false, Err(refused("org.bluez.Error.Failed: No discovery started"))));
        assert_eq!(m.discovery_state(), "off");
        // And the next visit does not start on top of a session that is still ours.
        let (mut m, _backend) = answered(vec![]);
        let _ = m.update(Message::Viewing(true));
        let _ = m.update(Message::DiscoverySet(true, Ok(())));
        let _ = m.update(Message::Viewing(false));
        let _ = m.update(Message::DiscoverySet(false, Err(timed_out())));
        let _ = m.update(Message::Viewing(true));
        assert_eq!(m.discovery_state(), "on", "looking carries on; nothing is started twice");
    }

    #[test]
    fn leaving_while_the_start_is_still_in_flight_stops_it_when_it_lands() {
        let (mut m, _backend) = answered(vec![]);
        let _ = m.update(Message::Viewing(true));
        assert_eq!(m.discovery_state(), "starting");
        assert_eq!(m.update(Message::Viewing(false)).units(), 0, "nothing to stop yet");
        let stop = m.update(Message::DiscoverySet(true, Ok(())));
        assert!(stop.units() > 0, "it is stopped the moment it lands");
        assert_eq!(m.discovery_state(), "stopping");
    }

    #[test]
    fn coming_back_before_a_stop_lands_looks_again() {
        let (mut m, _backend) = answered(vec![]);
        let _ = m.update(Message::Viewing(true));
        let _ = m.update(Message::DiscoverySet(true, Ok(())));
        let _ = m.update(Message::Viewing(false));
        assert_eq!(m.discovery_state(), "stopping");
        assert!(m.update(Message::Viewing(true)).units() > 0, "a refresh");
        assert_eq!(m.discovery_state(), "stopping", "not started on top of a stop");
        let again = m.update(Message::DiscoverySet(false, Ok(())));
        assert!(again.units() > 0, "and started once the stop has landed, because this visit looks");
        assert_eq!(m.discovery_state(), "starting");
    }

    #[test]
    fn a_failed_start_is_not_tried_again_that_visit_and_shows_nothing() {
        let (mut m, _backend) = answered(vec![]);
        let _ = m.update(Message::Viewing(true));
        let _ = m.update(Message::DiscoverySet(true, Err(refused("busy"))));
        assert_eq!(m.discovery_state(), "off");
        assert_eq!(m.update(poll(&m, loaded(status(AdapterState::On, false), vec![]))).units(), 0, "a poll does not retry");
        assert!(!says(page(&m, true), "busy"));
        // The next visit tries again.
        let _ = m.update(Message::Viewing(false));
        assert!(m.update(Message::Viewing(true)).units() > 0);
        assert_eq!(m.discovery_state(), "starting");
    }

    #[test]
    fn looking_never_starts_from_a_refresh_from_home_or_from_the_device_page() {
        let (mut m, backend) = answered(vec![device("Headset", 2, true, false)]);
        for message in [Message::Refresh, poll(&m, loaded(status(AdapterState::On, false), vec![])), Message::OpenDevice(address(2))] {
            let _ = outputs(m.update(message));
        }
        assert!(backend.discovery_calls.lock().unwrap().is_empty(), "the page is not open");
        assert_eq!(m.discovery_state(), "off");
        // Powering the adapter on while the page is not open starts nothing either.
        let _ = m.update(Message::AdapterToggled(false));
        let _ = outputs(m.update(Message::AdapterSet(Ok(()))));
        assert!(backend.discovery_calls.lock().unwrap().is_empty());
    }

    #[test]
    fn bluetooth_coming_on_while_the_page_is_open_starts_looking() {
        let (mut m, backend) = module();
        let _ = m.update(poll(&m, loaded(status(AdapterState::Off, false), vec![])));
        let _ = outputs(m.update(Message::Viewing(true)));
        assert!(backend.discovery_calls.lock().unwrap().is_empty());
        let _ = m.update(Message::AdapterToggled(true));
        let _ = outputs(m.update(Message::AdapterSet(Ok(()))));
        assert_eq!(*backend.discovery_calls.lock().unwrap(), [true]);
        // Or it came on behind the page's back: the next poll that says so.
        let (mut m, backend) = module();
        let _ = m.update(poll(&m, loaded(status(AdapterState::Off, false), vec![])));
        let _ = outputs(m.update(Message::Viewing(true)));
        let _ = outputs(m.update(poll(&m, loaded(status(AdapterState::On, false), vec![]))));
        assert_eq!(*backend.discovery_calls.lock().unwrap(), [true]);
    }

    #[test]
    fn switching_bluetooth_off_ends_looking_and_switching_it_on_again_looks_again() {
        let (mut m, _backend) = answered(vec![]);
        let _ = m.update(Message::Viewing(true));
        let _ = m.update(Message::DiscoverySet(true, Ok(())));
        let _ = m.update(Message::AdapterToggled(false));
        let _ = m.update(Message::AdapterSet(Ok(())));
        assert_eq!(m.discovery_state(), "off", "BlueZ ends discovery when the adapter goes off");
        let _ = m.update(Message::AdapterToggled(true));
        let task = m.update(Message::AdapterSet(Ok(())));
        assert!(task.units() > 0);
        assert_eq!(m.discovery_state(), "starting");
    }

    #[test]
    fn looking_for_devices_is_the_last_dim_row_of_nearby_while_discovering() {
        let m = fixture(BluetoothFixture::Connected);
        let at = |text: &str| y_of(page(&m, false), text);
        assert!(at("Pixel 9") < at("Looking for devices\u{2026}"));
        // Nothing near: the run is that row alone.
        let (mut m, _backend) = module();
        let _ = m.update(poll(&m, loaded(status(AdapterState::On, true), vec![device("Headset", 2, true, false)])));
        assert_eq!(m.nearby_rows(FontScale::default(), false, Instant::now()).len(), 1);
        assert!(says(page(&m, false), "Looking for devices\u{2026}"));
        // Not discovering: no row, and no empty run.
        let _ = m.update(poll(&m, loaded(status(AdapterState::On, false), vec![device("Headset", 2, true, false)])));
        assert!(m.nearby_rows(FontScale::default(), false, Instant::now()).is_empty());
        assert!(!says(page(&m, false), "Looking for devices\u{2026}"));
        // Switched off: nothing looking, nothing nearby.
        let m = fixture(BluetoothFixture::Off);
        assert!(m.nearby_rows(FontScale::default(), false, Instant::now()).is_empty());
        assert_eq!(rows(&m), 1, "the switch alone");
    }

    // --- a read that failed -----------------------------------------------------------

    #[test]
    fn a_failed_read_keeps_device_names_and_claims_no_connection_and_offers_no_verb() {
        let mut m = fixture(BluetoothFixture::NotAnswering);
        assert!(m.silent);
        for kept in ["Keychron K3", "WH-1000XM5"] {
            assert!(says(page(&m, false), kept), "{kept:?} stays");
        }
        for claimed in ["Connected", "Not connected", "Disconnect", "Connect", "Pair", "Looking for devices\u{2026}", "Pixel 9"] {
            assert!(!says(page(&m, false), claimed), "{claimed:?} is a claim");
        }
        assert!(m.search_entries().is_empty(), "the switch is not drawn, so it is not offered");
        assert_eq!(m.reading(), crate::states::Reading::Silent);
        // A stray press reaches nothing.
        assert_eq!(m.update(Message::ConnectPressed(address(2))).units(), 0);
        assert_eq!(m.update(Message::AdapterToggled(false)).units(), 0);
        // Looking is not started by an answer that failed.
        let _ = m.update(Message::Viewing(false));
        assert!(m.update(Message::Viewing(true)).units() > 0, "the read is repeated");
        assert_eq!(m.discovery_state(), "off");
    }

    // --- the device's page -----------------------------------------------------------

    fn on_device(n: u8) -> BluetoothModule<MockBackend> {
        let mut m = fixture(BluetoothFixture::Connected);
        let _ = m.update(Message::OpenDevice(address(n)));
        m
    }

    fn device_says(m: &BluetoothModule<MockBackend>, text: &str) -> bool {
        says(m.device_page(FontScale::default(), false), text)
    }

    #[test]
    fn the_device_page_says_whether_it_is_connected_and_offers_that_verb_trust_and_forget() {
        let m = on_device(2);
        assert!(device_says(&m, "Not connected") && device_says(&m, "Connect"));
        assert!(device_says(&m, "Let it connect without asking"));
        assert!(device_says(&m, "Forget this device") && device_says(&m, "Forget"));
        let m = on_device(1);
        assert!(device_says(&m, "Connected") && device_says(&m, "Disconnect"));
        // Nothing explained, and no address.
        assert!(!device_says(&m, "Trusted"));
    }

    /// "Let it connect without asking" is a setting, not a verb: it waits
    /// for Apply with the dot (the owner, 2026-12-01: "nothing instant"),
    /// and back to where BlueZ has it is no change at all.
    #[test]
    fn letting_a_device_connect_without_asking_waits_for_apply_and_apply_writes_it() {
        let (mut m, backend) = answered(vec![device("Headset", 2, true, false)]);
        let _ = m.update(Message::OpenDevice(address(2)));
        assert_eq!(m.update(Message::TrustToggled(address(2), true)).units(), 0, "nothing is sent");
        assert!(backend.trusted.lock().unwrap().is_empty());
        assert_eq!(m.pending().unwrap().summary, hyprforge_ui::widgets::pending_label(1));
        let _ = m.update(Message::TrustToggled(address(2), false));
        assert!(m.pending().is_none(), "back where BlueZ has it: nothing waits");

        let _ = m.update(Message::TrustToggled(address(2), true));
        let sent = outputs(m.update(Message::ApplyDrafts));
        assert_eq!(*backend.trusted.lock().unwrap(), [(address(2), true)]);
        for message in sent {
            let _ = m.update(message);
        }
        assert!(m.pending().is_none() && m.devices[0].trusted);

        // A refusal keeps the draft and says so on its row.
        let _ = m.update(Message::TrustToggled(address(2), false));
        let _ = m.update(Message::DraftsApplied(vec![(address(2), Change::Trust, Err(refused("no")))]));
        assert!(m.pending().is_some(), "still waiting");
        assert!(device_says(&m, "Couldn't change this") && !device_says(&m, "no"));
        let _ = m.update(Message::DiscardDrafts);
        assert!(m.pending().is_none() && !device_says(&m, "Couldn't change this"));
    }

    /// Forget asks first, saying what it costs, and only its own Forget
    /// forgets; then the page has nothing left to be about.
    #[test]
    fn forgetting_a_device_asks_first_and_then_its_page_has_nothing_left_to_be_about() {
        let (mut m, backend) = answered(vec![device("Headset", 2, true, false)]);
        let _ = m.update(Message::Shown(true));
        let _ = m.update(Message::OpenDevice(address(2)));
        assert_eq!(m.update(Message::ForgetPressed(address(2))).units(), 0, "nothing forgotten yet");
        assert!(m.dialog_open());
        let card = m.dialog(FontScale::default(), false).unwrap().card.view(900.0, FontScale::default());
        let mut sim = simulator(card);
        assert!(sim.find("Forget Headset?").is_ok() && sim.find("You'll need to pair Headset again to use it.").is_ok());
        drop(sim);
        let _ = m.update(Message::ForgetCancelled);
        assert!(!m.dialog_open() && backend.forgotten.lock().unwrap().is_empty(), "Cancel forgets nothing");
        assert_eq!(m.update(Message::ForgetConfirmed(address(2))).units(), 0, "a Forget nobody was asked about does nothing");

        let _ = m.update(Message::ForgetPressed(address(2)));
        let sent = outputs(m.update(Message::ForgetConfirmed(address(2))));
        assert!(matches!(sent[..], [Message::Forgotten(_, Ok(()))]));
        assert_eq!(*backend.forgotten.lock().unwrap(), [address(2)]);
        let _ = m.update(Message::Forgotten(address(2), Ok(())));
        assert!(m.subject_gone(), "the shell takes the page back");

        // A refusal is said on the row.
        let (mut m, _backend) = answered(vec![device("Headset", 2, true, false)]);
        let _ = m.update(Message::OpenDevice(address(2)));
        let _ = m.update(Message::ForgetPressed(address(2)));
        let _ = m.update(Message::ForgetConfirmed(address(2)));
        let _ = m.update(Message::ForgetPressed(address(2)));
        assert!(m.forget_asking.is_none(), "no second dialog while one runs");
        let _ = m.update(Message::Forgotten(address(2), Err(refused("busy"))));
        assert!(device_says(&m, "Couldn't forget") && !m.subject_gone());
    }

    /// Rename puts the name in a field; Done makes it a draft, Apply writes
    /// it, and an empty field is the device's own name back (BlueZ's "").
    #[test]
    fn a_rename_waits_for_apply_and_an_empty_name_gives_the_devices_own_back() {
        let mut headset = device("Headset", 2, true, false);
        headset.name = Some("WH-1000XM5".into());
        let (mut m, backend) = answered(vec![headset]);
        let _ = m.update(Message::Shown(true));
        let _ = m.update(Message::OpenDevice(address(2)));
        let _ = m.update(Message::RenamePressed(address(2)));
        assert!(m.dialog_open());
        assert_eq!(m.renaming.as_ref().unwrap().1, "Headset", "the field starts at its name");
        let _ = m.update(Message::RenameTyped("Desk headphones".into()));
        let _ = m.update(Message::RenameConfirmed);
        assert!(!m.dialog_open() && backend.renamed.lock().unwrap().is_empty(), "nothing written yet");
        assert!(device_says(&m, "Desk headphones"), "the page shows the name waiting");
        assert_eq!(m.subject_name().as_deref(), Some("Headset"), "the title is BlueZ's until Apply");
        for message in outputs(m.update(Message::ApplyDrafts)) {
            let _ = m.update(message);
        }
        assert_eq!(*backend.renamed.lock().unwrap(), [(address(2), "Desk headphones".to_string())]);
        assert_eq!(m.subject_name().as_deref(), Some("Desk headphones"));

        // Empty: its own name back.
        let _ = m.update(Message::RenamePressed(address(2)));
        let _ = m.update(Message::RenameTyped("  ".into()));
        let _ = m.update(Message::RenameConfirmed);
        assert_eq!(m.drafts[&address(2)].alias.as_deref(), Some(""));
        assert!(device_says(&m, "WH-1000XM5"));

        // Too long: refused in the dialog, which stays.
        let _ = m.update(Message::RenamePressed(address(2)));
        let _ = m.update(Message::RenameTyped("x".repeat(MAX_NAME_BYTES + 1)));
        let _ = m.update(Message::RenameConfirmed);
        assert!(m.dialog_open(), "Done cannot take it");
    }

    #[test]
    fn a_failed_read_keeps_the_device_page_with_forget_and_no_claims() {
        let mut m = on_device(2);
        let _ = m.update(poll(&m, Loaded { status: Err(timed_out()), devices: Err(timed_out()) }));
        assert!(!m.subject_gone(), "a read that failed is not a device that went");
        assert!(device_says(&m, "Forget this device"), "Forget is about the device held");
        for claim in ["Connected", "Not connected", "Connect", "Let it connect without asking"] {
            assert!(!device_says(&m, claim), "{claim:?}");
        }
        // BlueZ going away is not the device going either, and the page says so.
        let _ = m.update(poll(&m, Loaded { status: Err(LoadError::from(BluetoothError::Unavailable)), devices: Err(LoadError::from(BluetoothError::Unavailable)) }));
        assert!(!m.subject_gone());
        assert!(device_says(&m, NOT_RUNNING), "never blank");
    }

    #[test]
    fn a_device_that_is_no_longer_listed_as_paired_by_an_answer_is_gone() {
        let mut m = on_device(2);
        let _ = m.update(poll(&m, loaded(status(AdapterState::On, false), vec![device("Headset", 2, false, false)])));
        assert!(m.subject_gone());
        let mut m = on_device(2);
        let _ = m.update(poll(&m, loaded(status(AdapterState::On, false), vec![])));
        assert!(m.subject_gone());
        let mut m = on_device(2);
        let _ = m.update(poll(&m, loaded(status(AdapterState::On, false), vec![device("WH-1000XM5", 2, true, true)])));
        assert!(!m.subject_gone());
    }

    #[test]
    fn the_bluetooth_list_has_no_scan_refresh_trust_switch_or_show_in_tray() {
        let m = fixture(BluetoothFixture::Connected);
        for gone in ["Scan", "Scan for devices", "Scanning for devices\u{2026}", "Refresh", "Trust", "Forget", "Show in tray", "Tray"] {
            assert!(!says(page(&m, true), gone), "{gone:?}");
        }
        assert!(m.header_actions(FontScale::default()).is_none(), "no page actions");
    }

    #[test]
    fn the_bluetooth_switch_is_found_by_search_and_outlined_when_opened() {
        let mut m = fixture(BluetoothFixture::Connected);
        let entries = m.search_entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].label, "Bluetooth");
        assert_eq!(entries[0].shown.as_deref(), Some("On"));
        assert!(!m.is_bluetooth_outlined());
        for message in entries[0].reveal.clone() {
            let _ = m.update(message);
        }
        assert!(m.is_bluetooth_outlined());
        assert_eq!(fixture(BluetoothFixture::Off).search_entries()[0].shown.as_deref(), Some("Off"));
        assert!(fixture(BluetoothFixture::NotRunning).search_entries().is_empty());
        assert!(fixture(BluetoothFixture::NoAdapter).search_entries().is_empty());
    }

    /// The bar is for a device's settings; Connect and the other verbs act
    /// at once and never raise it.
    #[test]
    fn only_a_devices_settings_raise_the_apply_bar_and_never_a_verb() {
        let (mut m, _backend) = answered(vec![device("Headset", 2, true, false)]);
        let _ = m.update(Message::ConnectPressed(address(2)));
        assert!(m.pending().is_none());
        let _ = m.update(Message::TrustToggled(address(2), true));
        assert!(m.pending().is_some());
    }

    /// "My devices" over the paired ones, then "Nearby" — the list that grows
    /// while the page looks, so it is last — and a connected device's
    /// battery beside "Connected".
    #[test]
    fn the_page_reads_my_devices_then_nearby_with_a_connected_devices_battery() {
        let mut m = fixture(BluetoothFixture::Connected);
        m.batteries.insert(address(1), 62);
        let mut sim = simulator(page(&m, false));
        let y = |sim: &mut iced_test::Simulator<'_, Message>, label: &str| crate::modules::testing::row_y(sim, label);
        let order = [
            y(&mut sim, "Bluetooth"),
            y(&mut sim, MY_DEVICES),
            y(&mut sim, "Keychron K3"),
            y(&mut sim, NEARBY),
            y(&mut sim, "Pixel 9"),
        ];
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
        assert!(sim.find("Connected \u{b7} 62%").is_ok());
    }

    // --- pairing: the verb on a nearby row -----------------------------------------

    #[test]
    fn pair_on_a_nearby_row_reaches_the_backend_and_says_pairing_until_it_answers() {
        let (mut m, backend) = answered(vec![device("Pixel 9", 3, false, false)]);
        let sent = pressing(page(&m, false), "Pair");
        assert!(matches!(&sent[..], [Message::PairPressed(a)] if *a == address(3)));
        let answers = outputs(m.update(Message::PairPressed(address(3))));
        assert_eq!(*backend.paired.lock().unwrap(), [address(3)]);
        assert!(says(page(&m, false), "Pairing\u{2026}"));
        assert_eq!(m.update(Message::PairPressed(address(3))).units(), 0, "a second press waits");
        assert!(matches!(answers[..], [Message::Paired(_, Ok(()))]));
    }

    #[test]
    fn a_stray_pair_for_a_device_that_is_paired_or_unnamed_reaches_nothing() {
        let (mut m, _backend) = answered(vec![device("Headset", 2, true, false), unnamed(9, false)]);
        assert_eq!(m.update(Message::PairPressed(address(2))).units(), 0);
        assert_eq!(m.update(Message::PairPressed(address(9))).units(), 0);
    }

    #[test]
    fn a_failed_pairing_says_couldnt_pair_on_the_row_and_a_cancel_by_the_person_says_nothing() {
        let (mut m, _backend) = answered(vec![device("Pixel 9", 3, false, false)]);
        let _ = m.update(Message::PairPressed(address(3)));
        let _ = m.update(Message::Paired(address(3), Err(refused("authentication failed"))));
        assert!(says(page(&m, false), "Couldn't pair") && !says(page(&m, false), "authentication failed"));
        assert!(!m.devices[0].paired);
        // The person cancelled the question: nothing is said.
        let (mut m, _backend) = answered(vec![device("Pixel 9", 3, false, false)]);
        let _ = m.update(Message::PairPressed(address(3)));
        let _ = m.update(Message::PairingPrompted(PairingPrompt::Confirm {
            device: address(3),
            name: "Pixel 9".to_string(),
            passkey: Passkey::new(42913),
        }));
        let _ = dismiss(&mut m);
        let _ = m.update(Message::Paired(address(3), Err(refused("canceled"))));
        assert!(!says(page(&m, false), "Couldn't pair"));
    }

    #[test]
    fn a_successful_pairing_updates_the_row_and_closes_its_dialog() {
        let (mut m, _backend) = answered(vec![device("Pixel 9", 3, false, false)]);
        let _ = m.update(Message::PairPressed(address(3)));
        let _ = m.update(Message::PairingPrompted(PairingPrompt::Confirm {
            device: address(3),
            name: "Pixel 9".to_string(),
            passkey: Passkey::new(555555),
        }));
        assert!(m.pairing.is_some());
        let _ = m.update(Message::Paired(address(3), Ok(())));
        assert!(m.devices[0].paired, "the row reads paired without waiting for the poll");
        assert!(m.pairing.is_none(), "a resolved pairing leaves no stale dialog");
    }

    #[test]
    fn dismissing_a_pairing_dialog_cancels_it_rather_than_abandoning_it() {
        let (mut m, _backend) = module();
        let _ = m.update(Message::PairingPrompted(PairingPrompt::Confirm {
            device: address(3),
            name: "Phone".to_string(),
            passkey: Passkey::new(4321),
        }));
        let task = dismiss(&mut m);
        assert!(m.pairing.is_none(), "the dialog closes at once");
        assert_ne!(task.units(), 0, "and BlueZ is told");
        assert_eq!(dismiss(&mut m).units(), 0, "with nothing open it is a no-op");
    }

    #[test]
    fn accepting_a_paired_devices_request_clears_it_without_cancelling() {
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairingPrompted(authorize(2, "WH-1000XM5")));
        assert_eq!(press(&mut m).units(), 0);
        assert!(m.pairing.is_none());
    }

    #[test]
    fn a_confirm_prompts_passkey_is_shown_zero_padded_to_six_digits() {
        assert_eq!(passkey_digits(&Passkey::new(1234)), "001234");
        assert_eq!(passkey_digits(&Passkey::new(0)), "000000");
    }

    #[test]
    fn a_display_prompt_offers_no_accept_action() {
        let display = PairingPrompt::Display { device: address(3), name: "Keyboard".to_string(), passkey: Passkey::new(42), entered: 0 };
        assert!(!pairing_offers_accept(&display));
        assert!(pairing_offers_accept(&PairingPrompt::Authorize { device: address(3), name: "Speaker".to_string() }));
    }

    #[test]
    fn the_page_builds_in_every_state_and_with_each_pairing_prompt_kind() {
        for which in [
            BluetoothFixture::Connected,
            BluetoothFixture::Off,
            BluetoothFixture::HardOff,
            BluetoothFixture::NotRunning,
            BluetoothFixture::NoAdapter,
            BluetoothFixture::NotAnswering,
            BluetoothFixture::Many,
        ] {
            let mut m = fixture(which);
            for names in [false, true] {
                let _ = m.bluetooth_page(FontScale::default(), names, Instant::now());
                let _ = m.device_page(FontScale::default(), names);
            }
            let _ = m.update(Message::PairingPrompted(PairingPrompt::Display {
                device: address(3),
                name: "Keyboard".to_string(),
                passkey: Passkey::new(7),
                entered: 3,
            }));
            let _ = m.view(FontScale::default());
        }
        let (m, _backend) = module();
        let _ = m.view(FontScale::default());
    }

    // --- pairing, in a dialog -------------------------------------------------------

    /// BlueZ asks to compare 482913 on `n`.
    fn compare(n: u8, name: &str) -> PairingPrompt {
        PairingPrompt::Confirm { device: address(n), name: name.to_string(), passkey: Passkey::new(482913) }
    }

    /// BlueZ shows 482913, to be typed on the device.
    fn type_on(n: u8, name: &str) -> PairingPrompt {
        PairingPrompt::Display { device: address(n), name: name.to_string(), passkey: Passkey::new(482913), entered: 0 }
    }

    /// A device with nothing to show asks to go ahead.
    fn authorize(n: u8, name: &str) -> PairingPrompt {
        PairingPrompt::Authorize { device: address(n), name: name.to_string() }
    }

    /// A page with Pixel 9 nearby, WH-1000XM5 paired and a Bluetooth page on screen.
    fn on_the_page() -> (BluetoothModule<MockBackend>, Arc<MockBackend>) {
        let backend = Arc::new(MockBackend::with_devices(vec![
            device("Pixel 9", 3, false, false),
            device("WH-1000XM5", 2, true, false),
        ]));
        let (mut m, _task) = BluetoothModule::new(Arc::clone(&backend));
        let devices = backend.devices.lock().unwrap().clone();
        let _ = m.update(poll(&m, loaded(status(AdapterState::On, false), devices)));
        let _ = m.update(Message::Shown(true));
        (m, backend)
    }

    /// The open dialog's card, drawn as the shell draws it.
    fn card(m: &BluetoothModule<MockBackend>, names: bool) -> Element<'_, Message> {
        m.dialog(FontScale::default(), names).expect("a dialog is open").card.view(1100.0, FontScale::default())
    }

    fn card_says(m: &BluetoothModule<MockBackend>, text: &str) -> bool {
        says(card(m, false), text)
    }

    fn pressing_in_card(m: &BluetoothModule<MockBackend>, text: &str) -> Vec<Message> {
        pressing(card(m, false), text)
    }

    #[test]
    fn pair_opens_nothing_until_bluez_asks_and_then_a_dialog_titled_pair_with_that_device() {
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairPressed(address(3)));
        assert!(!m.dialog_open() && m.dialog(FontScale::default(), false).is_none(), "pressing Pair asks the person nothing");
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        assert!(m.dialog_open());
        for text in ["Pair with Pixel 9", "482913", "Check that Pixel 9 shows the same code", "Cancel", "Pair"] {
            assert!(card_says(&m, text), "{text:?}");
        }
        assert!(!says(page(&m, false), "482913"), "the page under it never grows a card");
    }

    #[test]
    fn a_confirm_offers_pair_and_cancel_and_a_typed_code_offers_cancel_only() {
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairPressed(address(3)));
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        arm(&mut m);
        let confirm = m.dialog(FontScale::default(), false).unwrap().card.confirm_message();
        assert!(matches!(confirm, Some(Message::PairingAccepted(..))), "Enter does Pair");
        assert!(card_says(&m, "Pair") && card_says(&m, "Cancel"));
        // A keyboard that has its digits typed on it: nothing to answer.
        let _ = m.update(Message::PairingPrompted(type_on(1, "Keychron K3")));
        let confirm = m.dialog(FontScale::default(), false).unwrap().card.confirm_message();
        assert!(confirm.is_none(), "no verb, so Enter does nothing");
        assert!(card_says(&m, "Pair with Keychron K3"));
        assert!(card_says(&m, "Type this code on Keychron K3") && card_says(&m, "482913"));
        assert!(card_says(&m, "Cancel") && !card_says(&m, "Pair") && !card_says(&m, "Allow"), "Cancel alone");
    }

    #[test]
    fn the_code_is_drawn_large_and_its_hint_names_the_device() {
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        let mut sim = simulator(card(&m, false));
        let code = sim.find("482913").expect("the code").bounds();
        let hint = sim.find("Check that Pixel 9 shows the same code").expect("its hint").bounds();
        let title = sim.find("Pair with Pixel 9").expect("the title").bounds();
        // Measured, not assumed: six digits at 28 semibold are about 90 wide,
        // and at the body's 15 they are about half that.
        assert!(code.width > 70.0, "the digits are drawn large ({} wide)", code.width);
        assert!(code.height > title.height, "the digits are the biggest thing on the card ({} against {})", code.height, title.height);
        assert!(hint.y > code.y + code.height - 1.0, "the hint is under the code");
    }

    #[test]
    fn pair_answers_yes_and_cancel_escape_and_the_dim_layer_all_refuse_rather_than_abandon() {
        let mut probe = AnswerProbe::new();
        // Pair: yes, once, and the dialog says it is working until the result.
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairPressed(address(3)));
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        arm(&mut m);
        let sent = pressing_in_card(&m, "Pair");
        assert!(matches!(sent[..], [Message::PairingAccepted(..)]));
        assert_eq!(press(&mut m).units(), 0, "BlueZ is told, and nobody is asked a second thing");
        assert_eq!(probe.sent(), [(address(3), true)]);
        assert!(m.dialog_open() && card_says(&m, "Pairing\u{2026}") && !card_says(&m, "Pair"), "working, and not pressable");
        assert!(m.dialog(FontScale::default(), false).unwrap().card.confirm_message().is_none());
        assert_eq!(press(&mut m).units(), 0);
        assert!(probe.sent().is_empty(), "a second press answers nothing more");
        // Cancel, Escape and the dim layer: the same message, and it refuses.
        for how in ["the Cancel button", "Escape", "a press on the dim layer"] {
            let (mut m, backend) = on_the_page();
            let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
            let open = m.dialog(FontScale::default(), false).unwrap();
            let message = match how {
                "the Cancel button" => pressing_in_card(&m, "Cancel").pop().expect("Cancel sends"),
                "Escape" => open.escape.clone(),
                _ => open.card.cancel_message(),
            };
            drop(open);
            assert!(matches!(message, Message::PairingCancelled(..)), "{how}");
            let sent = outputs(m.update(message));
            assert!(!m.dialog_open(), "{how}");
            assert_eq!(probe.sent(), [(address(3), false)], "{how}: refused");
            assert!(matches!(sent[..], [Message::PairingCancelSet(Ok(()))]), "{how}: and BlueZ is told");
            assert_eq!(*backend.cancelled.lock().unwrap(), [address(3)], "{how}");
        }
    }

    #[test]
    fn a_device_already_paired_asking_is_worded_as_wanting_to_connect_with_allow_and_dont_allow() {
        let mut probe = AnswerProbe::new();
        let (mut m, backend) = on_the_page();
        let _ = m.update(Message::PairingPrompted(authorize(2, "WH-1000XM5")));
        for text in ["WH-1000XM5 wants to connect", "Don't allow", "Allow"] {
            assert!(card_says(&m, text), "{text:?}");
        }
        assert!(!card_says(&m, "Cancel") && !card_says(&m, "Pair with WH-1000XM5?"));
        // Allow answers yes and is done: nothing is coming to wait for, and
        // a device that asked on its own is not trusted behind the person's back.
        let task = press(&mut m);
        assert_eq!(task.units(), 0);
        assert_eq!(probe.sent(), [(address(2), true)]);
        assert!(!m.dialog_open());
        assert!(backend.trusted.lock().unwrap().is_empty());
        // Don't allow refuses it, and BlueZ is told.
        let _ = m.update(Message::PairingPrompted(authorize(2, "WH-1000XM5")));
        let sent = outputs(dismiss(&mut m));
        assert_eq!(probe.sent(), [(address(2), false)]);
        assert!(matches!(sent[..], [Message::PairingCancelSet(_)]));
    }

    #[test]
    fn a_device_this_page_is_pairing_that_asks_to_go_ahead_is_worded_pair_with_it_whatever_follows() {
        let mut probe = AnswerProbe::new();
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairPressed(address(3)));
        let _ = m.update(Message::PairingPrompted(authorize(3, "Pixel 9")));
        assert!(card_says(&m, "Pair with Pixel 9?") && card_says(&m, "Pair") && card_says(&m, "Cancel"));
        assert!(!card_says(&m, "wants to connect") && !card_says(&m, "Allow"));
        // The wording is the question's, not whatever `busy` says later: after
        // a failure the title is still what it was.
        let _ = press(&mut m);
        let _ = m.update(Message::Paired(address(3), Err(refused("authentication failed"))));
        assert!(card_says(&m, "Pair with Pixel 9?") && card_says(&m, "Couldn't pair with Pixel 9"));
        assert_eq!(probe.sent(), [(address(3), true)], "answered once, and not again by the failure");
    }

    #[test]
    fn pairing_also_lets_the_device_connect_without_asking() {
        let (mut m, backend) = on_the_page();
        let _ = m.update(Message::Shown(true));
        let answers = outputs(m.update(Message::PairPressed(address(3))));
        assert!(matches!(answers[..], [Message::Paired(_, Ok(()))]));
        let after = outputs(m.update(answers[0].clone()));
        assert_eq!(*backend.trusted.lock().unwrap(), [(address(3), true)], "trusted by the pairing this page started");
        assert!(after.iter().any(|a| matches!(a, Message::Trusted(a, true, Ok(())) if *a == address(3))));
        for message in after {
            let _ = m.update(message);
        }
        assert!(m.devices.iter().find(|d| d.address == address(3)).unwrap().trusted);
    }

    #[test]
    fn a_pairing_the_person_cancelled_that_finishes_anyway_is_not_trusted() {
        let (mut m, backend) = on_the_page();
        let _ = m.update(Message::PairPressed(address(3)));
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        let _ = dismiss(&mut m);
        // BlueZ had already finished: the pairing stands, and says nothing,
        // and nothing the person said no to is trusted.
        let after = outputs(m.update(Message::Paired(address(3), Ok(()))));
        assert!(backend.trusted.lock().unwrap().is_empty(), "never trusted");
        assert!(!after.iter().any(|a| matches!(a, Message::Trusted(..))));
        assert!(!says(page(&m, false), "Couldn't pair"));
        // The next pairing the person starts is theirs again.
        let _ = m.update(Message::PairPressed(address(3)));
        assert!(m.cancelled.is_empty());
    }

    #[test]
    fn a_refused_trust_is_said_on_the_devices_page_and_does_not_undo_the_pairing() {
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairPressed(address(3)));
        let _ = m.update(Message::Paired(address(3), Ok(())));
        let _ = m.update(Message::Trusted(address(3), true, Err(refused("not permitted"))));
        let d = m.devices.iter().find(|d| d.address == address(3)).unwrap();
        assert!(d.paired && !d.trusted, "paired, and the truth about trust");
        assert!(m.trust_refused.is_some(), "kept for the page that shows the switch");
        assert!(m.trusting.is_none(), "and the guard is released");
    }

    #[test]
    fn a_failed_pairing_says_couldnt_pair_in_the_open_dialog_and_on_the_row_when_none_was_open() {
        let mut probe = AnswerProbe::new();
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairPressed(address(3)));
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        let _ = m.update(Message::Paired(address(3), Err(refused("Authentication Failed"))));
        assert!(m.dialog_open(), "the dialog stays");
        assert!(card_says(&m, "Couldn't pair with Pixel 9") && card_says(&m, "Cancel"));
        assert!(!card_says(&m, "Pair") && !card_says(&m, "482913"), "Cancel alone, and no code for a pairing that is over");
        assert!(!card_says(&m, "Authentication Failed"), "the library's words are not on the dialog…");
        assert!(says(card(&m, true), "Authentication Failed"), "…except on the dim line while config names are shown");
        assert_eq!(probe.sent(), [(address(3), false)], "BlueZ stopped listening: the open question is refused once");
        // Cancel on it closes it and says nothing to BlueZ about a pairing that is over.
        assert_eq!(dismiss(&mut m).units(), 0);
        assert!(probe.sent().is_empty() && !m.dialog_open());
        assert!(says(page(&m, false), "Couldn't pair"), "and the row keeps the truth");
        // No question was ever asked: the row says it, and no dialog opens.
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairPressed(address(3)));
        let _ = m.update(Message::Paired(address(3), Err(refused("page timeout"))));
        assert!(!m.dialog_open() && says(page(&m, false), "Couldn't pair"));
    }

    #[test]
    fn a_cancel_by_the_person_says_nothing() {
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairPressed(address(3)));
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        let _ = dismiss(&mut m);
        let _ = m.update(Message::Paired(address(3), Err(refused("canceled"))));
        assert!(!m.dialog_open() && !says(page(&m, false), "Couldn't pair"));
    }

    #[test]
    fn a_second_prompt_replaces_the_first_and_refuses_only_what_the_relay_would_not() {
        let mut probe = AnswerProbe::new();
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        // Another question that wants an answer: the relay refuses the first
        // itself, and answering it here too would refuse the second.
        let _ = m.update(Message::PairingPrompted(compare(4, "Galaxy Buds")));
        assert!(card_says(&m, "Pair with Galaxy Buds") && !card_says(&m, "Pair with Pixel 9"));
        assert!(probe.sent().is_empty());
        // One that does not (a code to type) leaves the relay holding the
        // first, so it is refused here.
        let _ = m.update(Message::PairingPrompted(type_on(1, "Keychron K3")));
        assert_eq!(probe.sent(), [(address(4), false)]);
        assert!(card_says(&m, "Pair with Keychron K3"));
    }

    #[test]
    fn a_code_typed_on_the_keyboard_closes_its_dialog_by_itself() {
        let mut probe = AnswerProbe::new();
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairPressed(address(3)));
        let _ = m.update(Message::PairingPrompted(type_on(3, "Keychron K3")));
        assert!(m.dialog_open());
        let _ = m.update(Message::Paired(address(3), Ok(())));
        assert!(!m.dialog_open());
        assert!(probe.sent().is_empty(), "a code to type owes BlueZ no answer");
    }

    #[test]
    fn a_held_prompt_is_drawn_only_on_the_bluetooth_pages() {
        let mut probe = AnswerProbe::new();
        let (mut m, _backend) = module();
        // Asked while no Bluetooth page is on screen: it waits. Nothing is
        // refused, because the person has not been asked yet.
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        assert!(!m.dialog_open() && m.dialog(FontScale::default(), false).is_none());
        let _ = m.update(Message::Shown(false));
        assert!(probe.sent().is_empty() && m.pairing.is_some(), "still held");
        // The page opens: it is asked.
        let _ = m.update(Message::Shown(true));
        assert!(m.dialog_open() && card_says(&m, "Pair with Pixel 9"));
    }

    #[test]
    fn a_held_question_the_agent_has_given_up_on_is_dropped_not_shown() {
        let mut probe = AnswerProbe::new();
        let (mut m, _backend) = module();
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        let arrived = m.pairing.as_ref().unwrap().arrived;
        m.expire_held(arrived + ANSWER_TIMEOUT - Duration::from_secs(1));
        assert!(m.pairing.is_some(), "believed for as long as the agent waits");
        m.expire_held(arrived + ANSWER_TIMEOUT);
        assert!(m.pairing.is_none(), "and no longer: the agent refused it itself");
        let _ = m.update(Message::Shown(true));
        assert!(!m.dialog_open());
        assert!(probe.sent().is_empty(), "nothing is owed for a question the agent already refused");
    }

    // A yes belongs to the question the person saw.

    #[test]
    fn an_accept_for_a_replaced_question_answers_nothing() {
        let mut probe = AnswerProbe::new();
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        arm(&mut m);
        // The click was made on this question's dialog…
        let stale = Message::PairingAccepted(address(3), m.pairing.as_ref().unwrap().serial);
        // …and another replaced it before the click was handled.
        let _ = m.update(Message::PairingPrompted(compare(4, "Galaxy Buds")));
        arm(&mut m);
        let _ = m.update(stale);
        assert!(probe.sent().is_empty(), "no yes went to a device whose code was never on screen");
        assert!(m.dialog_open() && card_says(&m, "Pair with Galaxy Buds"));
        // The same for a re-prompt of the same device with a new code: a fresh press.
        let old = Message::PairingAccepted(address(4), m.pairing.as_ref().unwrap().serial);
        let _ = m.update(Message::PairingPrompted(PairingPrompt::Confirm {
            device: address(4),
            name: "Galaxy Buds".into(),
            passkey: Passkey::new(111111),
        }));
        arm(&mut m);
        let _ = m.update(old);
        assert!(probe.sent().is_empty(), "the old press does not answer the new code");
        let _ = press(&mut m);
        assert_eq!(probe.sent(), [(address(4), true)], "a press on the question that is there does");
        // A cancel made on a question that has since been replaced refuses nothing.
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        let stale = cancelled(&m);
        let _ = m.update(Message::PairingPrompted(compare(4, "Galaxy Buds")));
        assert_eq!(m.update(stale).units(), 0);
        assert!(m.dialog_open() && probe.sent().is_empty());
    }

    #[test]
    fn a_press_just_after_a_question_appears_or_replaces_another_answers_nothing_and_after_the_grace_answers_once() {
        let mut probe = AnswerProbe::new();
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        m.just_appeared();
        // Enter, and the button, in the first moment: the verb is drawn and cannot be pressed.
        let soon = m.pairing.as_ref().unwrap().drawn_at.unwrap() + Duration::from_millis(100);
        let open = m.dialog_at(FontScale::default(), false, soon).unwrap();
        assert!(open.card.confirm_message().is_none(), "Enter finds nothing to confirm");
        drop(open);
        assert!(pressing(m.dialog_at(FontScale::default(), false, soon).unwrap().card.view(1100.0, FontScale::default()), "Pair").is_empty());
        // And a yes that reaches the module in that moment is not taken.
        let early = Message::PairingAccepted(address(3), m.pairing.as_ref().unwrap().serial);
        let _ = m.update(early.clone());
        assert!(probe.sent().is_empty() && m.dialog_open());
        // A replacement starts the moment again.
        arm(&mut m);
        let _ = m.update(Message::PairingPrompted(compare(4, "Galaxy Buds")));
        m.just_appeared();
        let early = Message::PairingAccepted(address(4), m.pairing.as_ref().unwrap().serial);
        let _ = m.update(early);
        assert!(probe.sent().is_empty(), "a click aimed at the old question cannot land on the new");
        // After the grace the same press is a yes, once.
        arm(&mut m);
        let late = Message::PairingAccepted(address(4), m.pairing.as_ref().unwrap().serial);
        let _ = m.update(late.clone());
        let _ = m.update(late);
        assert_eq!(probe.sent(), [(address(4), true)]);
    }

    #[test]
    fn the_verb_redraws_when_the_grace_is_over() {
        let (mut m, _backend) = on_the_page();
        let task = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        assert_ne!(task.units(), 0, "a timer asks the page to draw again, or the verb would stay drawn inert");
        assert_eq!(m.update(Message::Armed).units(), 0);
    }

    #[test]
    fn a_device_neither_paired_nor_being_paired_here_asking_to_go_ahead_is_refused_unseen() {
        let mut probe = AnswerProbe::new();
        // Not listed at all; listed but not paired; and before any read answered.
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairingPrompted(authorize(9, "Stranger")));
        assert!(!m.dialog_open() && m.pairing.is_none() && m.held_question().is_none());
        assert_eq!(probe.sent(), [(address(9), false)], "a no, once");
        let _ = m.update(Message::PairingPrompted(authorize(3, "Pixel 9")));
        assert!(m.pairing.is_none());
        assert_eq!(probe.sent(), [(address(3), false)]);
        let (mut m, _backend) = module();
        let _ = m.update(Message::PairingPrompted(authorize(2, "WH-1000XM5")));
        assert!(m.pairing.is_none(), "an unanswered list does not say it is paired");
        assert_eq!(probe.sent(), [(address(2), false)]);
        // A paired device asking to connect is shown; so is the device this page is pairing.
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairingPrompted(authorize(2, "WH-1000XM5")));
        assert!(card_says(&m, "WH-1000XM5 wants to connect") && probe.sent().is_empty());
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairPressed(address(3)));
        let _ = m.update(Message::PairingPrompted(authorize(3, "Pixel 9")));
        assert!(card_says(&m, "Pair with Pixel 9?"));
        // The question it refused had pushed the open one out of the relay.
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        let _ = m.update(Message::PairingPrompted(authorize(9, "Stranger")));
        assert!(m.pairing.is_none(), "the relay refused the first when the second came");
        probe.sent();
    }

    #[test]
    fn a_name_is_made_safe_to_draw_wherever_it_is_drawn() {
        let long = "A".repeat(200);
        let cases = [
            ("Pixel\n9", "Pixel 9"),
            ("  two   spaces\t\there ", "two spaces here"),
            ("Pixel\u{202E}9", "Pixel9"),
            ("\u{2066}Pixel\u{2069} \u{200F}9\u{200B}", "Pixel 9"),
            ("bel\u{7}l", "bell"),
            ("", "Unnamed device"),
            ("   \n ", "Unnamed device"),
            ("00:00:00:00:00:07", "Unnamed device"),
            ("00-00-00-00-00-07", "Unnamed device"),
            ("Keychron K3", "Keychron K3"),
        ];
        for (raw, shown) in cases {
            assert_eq!(clean_name(raw), shown, "{raw:?}");
        }
        let cut = clean_name(&long);
        assert_eq!(cut.chars().count(), NAME_CAP + 1);
        assert!(cut.ends_with('\u{2026}') && cut.starts_with("AAAA"));
        // The dialog's title, the foot band and a list row all say the cleaned name.
        let spoof = "Pixel\n\u{202E}9";
        let mut hostile = device("x", 5, false, false);
        hostile.alias = spoof.to_string();
        let (mut m, _backend) = answered(vec![hostile.clone()]);
        let _ = m.update(Message::Shown(true));
        let _ = m.update(Message::PairingPrompted(PairingPrompt::Confirm {
            device: address(5),
            name: spoof.to_string(),
            passkey: Passkey::new(1),
        }));
        assert!(card_says(&m, "Pair with Pixel 9"), "the title");
        assert!(says(page(&m, false), "Pixel 9"), "the row");
        // A device the list does not have: the prompt's own name, cleaned.
        let _ = m.update(Message::PairingPrompted(compare(8, &long)));
        assert!(card_says(&m, &format!("Pair with {cut}")));
        let _ = m.update(Message::Shown(false));
        let _ = m.update(Message::PairingPrompted(compare(8, spoof)));
        assert_eq!(m.held_question().as_deref(), Some("Pixel 9 wants to pair"), "the band");
        // The device's page title and Home's connected list.
        let mut paired = hostile;
        paired.paired = true;
        paired.connected = true;
        let (mut m, _backend) = answered(vec![paired]);
        let _ = m.update(Message::OpenDevice(address(5)));
        assert_eq!(m.subject_name().as_deref(), Some("Pixel 9"));
        match m.reading() {
            crate::states::Reading::Ready(Some(facts)) => assert_eq!(facts.connected, ["Pixel 9"]),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_held_question_is_said_for_the_foot_band_until_it_is_answered_refused_or_expired() {
        let mut probe = AnswerProbe::new();
        let (mut m, _backend) = answered(vec![device("Pixel 9", 3, false, false), device("WH-1000XM5", 2, true, false)]);
        assert!(m.held_question().is_none());
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        assert_eq!(m.held_question().as_deref(), Some("Pixel 9 wants to pair"));
        let _ = m.update(Message::PairingPrompted(authorize(2, "WH-1000XM5")));
        assert_eq!(m.held_question().as_deref(), Some("WH-1000XM5 wants to connect"), "one band, the newest");
        m.expire_held_for_test();
        assert!(m.held_question().is_none(), "the agent gave up on it");
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        let _ = m.update(Message::Shown(true));
        assert!(m.held_question().is_none(), "on a Bluetooth page it is the dialog");
        let _ = m.update(Message::Shown(false));
        assert!(m.held_question().is_none(), "left with it drawn: refused");
        assert_eq!(probe.sent(), [(address(3), false)]);
    }

    /// Pairing trusts the new device at once (`conn-bt-trust-on-pair`); a
    /// trust the person has waiting for another device is left as it is.
    #[test]
    fn pairing_leaves_a_trust_waiting_for_another_device_as_it_is() {
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::TrustToggled(address(2), true));
        let _ = m.update(Message::PairPressed(address(3)));
        let _ = m.update(Message::Paired(address(3), Ok(())));
        assert_eq!(m.drafts[&address(2)].trusted, Some(true), "theirs is still waiting");
        assert!(!m.drafts.contains_key(&address(3)), "the pairing's own trust is not a draft");
    }

    #[test]
    fn a_question_held_unseen_is_inert_for_its_grace_from_when_it_is_first_drawn() {
        let mut probe = AnswerProbe::new();
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::Shown(false));
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        // Held while the person was elsewhere, for longer than the grace.
        std::thread::sleep(PRESS_GRACE + Duration::from_millis(100));
        let task = m.update(Message::Shown(true));
        assert_ne!(task.units(), 0, "the same timer redraws the verb when its moment is over");
        let serial = m.pairing.as_ref().unwrap().serial;
        // The dialog opens with its verb inert: a click already on its way, and Enter.
        let _ = m.update(Message::PairingAccepted(address(3), serial));
        assert!(probe.sent().is_empty() && m.dialog_open(), "a yes in the first moment answers nothing");
        assert!(m.dialog(FontScale::default(), false).unwrap().card.confirm_message().is_none(), "Enter finds nothing");
        // After the grace, counted from when it was drawn, both work.
        std::thread::sleep(PRESS_GRACE + Duration::from_millis(100));
        assert!(m.dialog(FontScale::default(), false).unwrap().card.confirm_message().is_some());
        let _ = m.update(Message::PairingAccepted(address(3), serial));
        assert_eq!(probe.sent(), [(address(3), true)]);
        // A question that arrives with a page open starts its moment at once.
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        assert!(m.pairing.as_ref().unwrap().drawn_at.is_some());
        // And one never drawn is never pressable.
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::Shown(false));
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        assert!(!m.pairing.as_ref().unwrap().armed(Instant::now() + Duration::from_secs(3600)));
    }

    #[test]
    fn a_name_of_nothing_visible_is_nobody_and_a_stack_of_marks_is_cut() {
        let tags: String = ('\u{E0041}'..='\u{E0050}').collect();
        assert_eq!(clean_name(&tags), "Unnamed device", "tag characters draw nothing");
        for filler in ['\u{034F}', '\u{115F}', '\u{1160}', '\u{3164}', '\u{FFA0}', '\u{2800}'] {
            assert_eq!(clean_name(&filler.to_string().repeat(6)), "Unnamed device", "{filler:?}");
        }
        assert_eq!(clean_name("Pix\u{3164}el"), "Pixel");
        let zalgo = format!("a{}b{}", "\u{0301}".repeat(39), "\u{0489}\u{20D0}\u{FE20}\u{1DC0}\u{05B0}");
        let cleaned = clean_name(&zalgo);
        let marks = |c: char| is_combining(c);
        assert_eq!(cleaned.chars().filter(|c| !marks(*c)).collect::<String>(), "ab", "the letters stay");
        assert_eq!(cleaned.chars().filter(|c| marks(*c)).count(), 4, "two marks after each");
        // A name of marks alone is no name.
        assert_eq!(clean_name(&"\u{0301}".repeat(5)).chars().filter(|c| marks(*c)).count(), 2);
    }

    #[test]
    fn a_late_question_for_a_cancelled_pairing_does_not_leave_the_dialog_it_pushed_out() {
        let mut probe = AnswerProbe::new();
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairPressed(address(3)));
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        let first = m.pairing.as_ref().unwrap().serial;
        let _ = m.update(Message::PairingCancelled(address(3), first));
        let _ = m.update(Message::PairingPrompted(compare(4, "Galaxy Buds")));
        probe.sent();
        // The late one wants an answer: the relay refuses the open one for it.
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        assert!(!m.dialog_open() && m.pairing.is_none(), "a dialog whose Pair reaches no one is gone");
        assert_eq!(probe.sent(), [(address(3), false)]);
    }

    // The close paths. Each answers the question once and never twice.

    #[test]
    fn leaving_the_page_with_a_question_open_refuses_it_once() {
        let mut probe = AnswerProbe::new();
        let (mut m, backend) = on_the_page();
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        let sent = outputs(m.update(Message::Shown(false)));
        assert!(!m.dialog_open() && m.pairing.is_none());
        assert_eq!(probe.sent(), [(address(3), false)]);
        assert!(matches!(sent[..], [Message::PairingCancelSet(Ok(()))]));
        assert_eq!(*backend.cancelled.lock().unwrap(), [address(3)]);
        assert_eq!(m.update(Message::Shown(false)).units(), 0, "said twice, done once");
        assert!(probe.sent().is_empty());
    }

    #[test]
    fn a_device_that_vanishes_closes_its_question_and_one_not_yet_listed_does_not() {
        let mut probe = AnswerProbe::new();
        let (mut m, _backend) = on_the_page();
        let on = |devices: Vec<Device>| loaded(status(AdapterState::On, true), devices);
        // Asked about a device no poll has listed yet: not gone, not arrived.
        let _ = m.update(Message::PairingPrompted(compare(4, "Galaxy Buds")));
        let _ = m.update(poll(&m, on(vec![device("Pixel 9", 3, false, false)])));
        assert!(m.dialog_open() && probe.sent().is_empty());
        // Listed, then not: out of range, or switched off.
        let _ = m.update(poll(&m, on(vec![device("Pixel 9", 3, false, false), device("Galaxy Buds", 4, false, false)])));
        assert!(m.dialog_open());
        let _ = m.update(poll(&m, on(vec![device("Pixel 9", 3, false, false)])));
        assert!(!m.dialog_open());
        assert_eq!(probe.sent(), [(address(4), false)]);
        // A read that failed is not "gone".
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        let _ = m.update(poll(&m, Loaded { status: Err(timed_out()), devices: Err(timed_out()) }));
        assert!(m.dialog_open());
    }

    #[test]
    fn bluez_going_away_closes_the_question_and_says_it_to_the_agent() {
        let mut probe = AnswerProbe::new();
        for (name, error) in [("not running", BluetoothError::Unavailable), ("no adapter", BluetoothError::NoAdapter)] {
            let (mut m, _backend) = on_the_page();
            let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
            let gone = || LoadError::from(match &error {
                BluetoothError::Unavailable => BluetoothError::Unavailable,
                _ => BluetoothError::NoAdapter,
            });
            let _ = m.update(poll(&m, Loaded { status: Err(gone()), devices: Err(gone()) }));
            assert!(!m.dialog_open(), "{name}");
            assert_eq!(probe.sent(), [(address(3), false)], "{name}");
        }
    }

    #[test]
    fn switching_bluetooth_off_closes_the_question_whoever_switched_it() {
        let mut probe = AnswerProbe::new();
        // The adapter reported off or blocked by a poll.
        for state in [AdapterState::Off, AdapterState::HardwareBlocked] {
            let (mut m, _backend) = on_the_page();
            let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
            let _ = m.update(poll(&m, loaded(status(state, false), vec![device("Pixel 9", 3, false, false)])));
            assert!(!m.dialog_open(), "{state:?}");
            assert_eq!(probe.sent(), [(address(3), false)], "{state:?}");
        }
        // This page's own switch answered.
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        let _ = m.update(Message::AdapterToggled(false));
        let _ = m.update(Message::AdapterSet(Ok(())));
        assert!(!m.dialog_open());
        assert_eq!(probe.sent(), [(address(3), false)]);
        // Changing is not off: it may be on its way up.
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        let _ = m.update(poll(&m, loaded(status(AdapterState::Changing, false), vec![device("Pixel 9", 3, false, false)])));
        assert!(m.dialog_open());
    }

    #[test]
    fn a_question_that_arrives_late_for_a_pairing_the_person_cancelled_is_refused_unseen() {
        let mut probe = AnswerProbe::new();
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairPressed(address(3)));
        let _ = m.update(Message::PairingPrompted(type_on(3, "Pixel 9")));
        let _ = dismiss(&mut m);
        probe.sent();
        // BlueZ's next update, and a question already on its way.
        let _ = m.update(Message::PairingPrompted(type_on(3, "Pixel 9")));
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        assert!(!m.dialog_open(), "nothing reopens what was cancelled");
        assert_eq!(probe.sent(), [(address(3), false)], "the one that wanted an answer got a no");
    }

    #[test]
    fn a_question_answered_yes_is_not_answered_again_by_a_cancel() {
        let mut probe = AnswerProbe::new();
        let (mut m, backend) = on_the_page();
        let _ = m.update(Message::PairPressed(address(3)));
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        let _ = press(&mut m);
        let sent = outputs(dismiss(&mut m));
        assert_eq!(probe.sent(), [(address(3), true)], "yes, once — the cancel adds no no");
        assert!(matches!(sent[..], [Message::PairingCancelSet(_)]), "but BlueZ is told to stop");
        assert_eq!(*backend.cancelled.lock().unwrap(), [address(3)]);
    }

    #[test]
    fn closing_the_dialog_outlines_the_device_it_was_about_and_no_other() {
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        assert!(!m.is_asked_outlined(&address(3)), "not while it is open");
        let _ = dismiss(&mut m);
        let _ = m.update(Message::Highlight(Row::Asked));
        assert!(m.is_asked_outlined(&address(3)));
        assert!(!m.is_asked_outlined(&address(2)));
        assert!(says(page(&m, false), "Pixel 9"));
    }

    #[test]
    fn pairing_never_raises_the_apply_bar_and_a_dialog_dump_names_no_code() {
        let (mut m, _backend) = on_the_page();
        let _ = m.update(Message::PairingPrompted(compare(3, "Pixel 9")));
        assert!(m.pending().is_none());
        assert!(!format!("{m:?}").contains("482913"), "the module's Debug carries no code");
    }

    // --- BlueZ going and coming, and a device's page through it ----------------------

    #[test]
    fn no_adapter_clears_a_stale_status_and_a_failed_load_leaves_home_silent() {
        use crate::states::Reading;
        let (mut m, _backend) = module();
        let _ = m.update(poll(&m, loaded(status(AdapterState::On, false), vec![device("K3", 1, true, true)])));
        assert!(matches!(m.reading(), Reading::Ready(Some(_))));

        let _ = m.update(poll(&m, Loaded { status: Err(timed_out()), devices: Ok(vec![]) }));
        assert_eq!(m.reading(), Reading::Silent, "no stale name, and the row stays");

        let none = || LoadError::from(BluetoothError::NoAdapter);
        let _ = m.update(poll(&m, Loaded { status: Err(none()), devices: Err(none()) }));
        assert_eq!(m.reading(), Reading::Ready(None), "BlueZ said there is no adapter");
        assert!(m.status.is_none() && m.devices.is_empty(), "nothing held from the adapter that went");
    }

    #[test]
    fn the_pairing_agent_is_not_subscribed_while_bluez_is_known_to_be_absent_and_is_again_when_it_is_back() {
        let (mut m, _backend) = module();
        assert_eq!(m.subscription().units(), 2, "the poll and the agent");
        let gone = || LoadError::from(BluetoothError::Unavailable);
        let _ = m.update(poll(&m, Loaded { status: Err(gone()), devices: Err(gone()) }));
        assert_eq!(m.subscription().units(), 1, "only the poll, which is what finds BlueZ again");
        let _ = m.update(poll(&m, loaded(status(AdapterState::On, false), vec![])));
        assert_eq!(m.subscription().units(), 2, "and the agent with it");
    }

    #[test]
    fn a_dongle_pulled_while_a_devices_page_is_open_takes_the_page_back() {
        let mut m = on_device(2);
        assert!(!m.subject_gone());
        let none = || LoadError::from(BluetoothError::NoAdapter);
        let _ = m.update(poll(&m, Loaded { status: Err(none()), devices: Err(none()) }));
        assert!(m.subject_gone(), "an answer that there is no adapter: its devices went with it");
        // A read that merely failed is still not that.
        let mut m = on_device(2);
        let _ = m.update(poll(&m, Loaded { status: Err(timed_out()), devices: Err(timed_out()) }));
        assert!(!m.subject_gone());
    }

    #[test]
    fn forgetting_while_a_read_has_failed_still_takes_the_page_back() {
        let mut m = on_device(2);
        let _ = m.update(poll(&m, Loaded { status: Err(timed_out()), devices: Err(timed_out()) }));
        assert!(m.silent && !m.subject_gone());
        let _ = m.update(Message::ForgetPressed(address(2)));
        let _ = m.update(Message::Forgotten(address(2), Ok(())));
        assert!(m.subject_gone(), "BlueZ answered the forget, whatever the reads since say");
        // Opening a device again (even this one, paired anew) is a fresh page.
        let _ = m.update(Message::OpenDevice(address(1)));
        assert!(!m.subject_gone());
    }

    #[test]
    fn with_the_adapter_off_or_blocked_the_device_page_offers_no_connect() {
        for state in [AdapterState::Off, AdapterState::HardwareBlocked] {
            let mut m = on_device(2);
            let _ = m.update(poll(&m, loaded(status(state, false), vec![device("WH-1000XM5", 2, true, false)])));
            assert!(device_says(&m, "Not connected"), "{state:?}");
            assert!(!device_says(&m, "Connect") && !device_says(&m, "Disconnect"), "{state:?}: it could only fail");
            assert!(device_says(&m, "Forget this device"), "{state:?}");
        }
        let mut m = on_device(1);
        assert!(device_says(&m, "Disconnect"), "with the adapter on it does");
        let _ = m.update(poll(&m, loaded(status(AdapterState::Off, false), vec![device("Keychron K3", 1, true, false)])));
        assert!(!device_says(&m, "Connect"));
    }

    #[test]
    fn an_address_in_either_form_is_never_a_name() {
        let mut colon = unnamed(7, true);
        colon.alias = "00:00:00:00:00:07".to_string();
        assert_eq!(shown_name(&colon), "Unnamed device", "the colon form BlueZ falls back to");
        assert_eq!(shown_name(&unnamed(7, true)), "Unnamed device", "and the dashed one");
        let (m, _backend) = answered(vec![colon]);
        assert!(!says(page(&m, false), "00:00:00:00:00:07"));
        assert!(says(page(&m, false), "Unnamed device"));
    }

    #[test]
    fn a_poll_still_saying_changing_after_the_call_returned_keeps_turning_on() {
        let (mut m, _backend) = module();
        let _ = m.update(poll(&m, loaded(status(AdapterState::Off, false), vec![])));
        let _ = m.update(Message::AdapterToggled(true));
        let _ = m.update(Message::AdapterSet(Ok(())));
        let _ = m.update(poll(&m, loaded(status(AdapterState::Changing, false), vec![])));
        assert!(says(page(&m, false), "Turning on\u{2026}"), "BlueZ lags the call");
        assert!(!says(page(&m, false), "Changing\u{2026}"));
        // Once it has arrived, nothing is said.
        let _ = m.update(poll(&m, loaded(status(AdapterState::On, false), vec![])));
        assert!(!says(page(&m, false), "Turning on\u{2026}"));
        // A change nobody here asked for is still "Changing…".
        let _ = m.update(poll(&m, loaded(status(AdapterState::Changing, false), vec![])));
        assert!(says(page(&m, false), "Changing\u{2026}"));
    }

    // --- the real backend's wrapper ---------------------------------------------------

    /// The lazy wrapper is what the app runs on, and a trait method it does not
    /// forward falls through to the trait's default — a refusal — which for a real
    /// machine is the only answer it would ever give.
    #[tokio::test]
    async fn the_lazy_bluez_backend_forwards_every_method_the_page_uses() {
        let behind = Arc::new(MockBackend::new());
        *behind.devices.lock().unwrap() = vec![device("Headset", 2, true, false), device("Pixel 9", 3, false, false)];
        behind.batteries.lock().unwrap().insert(address(2), 80);
        let lazy = LazyBlueZBackend::connected_to(behind.clone());

        assert_eq!(lazy.status().await.unwrap().state, AdapterState::On);
        assert_eq!(lazy.devices().await.unwrap().len(), 2);
        lazy.set_discovery(true).await.unwrap();
        assert_eq!(*behind.discovery_calls.lock().unwrap(), [true], "the default would have refused");
        lazy.set_powered(false).await.unwrap();
        assert_eq!(behind.status.lock().unwrap().as_ref().unwrap().state, AdapterState::Off);
        lazy.connect(&address(2)).await.unwrap();
        assert_eq!(*behind.connected.lock().unwrap(), [address(2)]);
        lazy.disconnect(&address(2)).await.unwrap();
        assert!(!behind.devices.lock().unwrap()[0].connected);
        lazy.set_trusted(&address(2), true).await.unwrap();
        assert_eq!(*behind.trusted.lock().unwrap(), [(address(2), true)]);
        lazy.pair(&address(3)).await.unwrap();
        assert_eq!(*behind.paired.lock().unwrap(), [address(3)]);
        lazy.cancel_pairing(&address(3)).await.unwrap();
        assert_eq!(*behind.cancelled.lock().unwrap(), [address(3)]);
        assert_eq!(lazy.battery(&address(2)).await.unwrap(), Some(80), "the default would have refused");
        lazy.forget(&address(2)).await.unwrap();
        assert_eq!(*behind.forgotten.lock().unwrap(), [address(2)]);
    }

    // --- the pairing relay ------------------------------------------------

    /// A stand-in for `PairingRequest`, recording how it was answered.
    struct FakeRequest {
        prompt: PairingPrompt,
        answered: tokio::sync::oneshot::Sender<bool>,
    }

    impl Pending for FakeRequest {
        fn prompt(&self) -> &PairingPrompt {
            &self.prompt
        }
        fn accept(self) {
            let _ = self.answered.send(true);
        }
        fn reject(self) {
            let _ = self.answered.send(false);
        }
    }

    fn fake(prompt: PairingPrompt) -> (FakeRequest, tokio::sync::oneshot::Receiver<bool>) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        (FakeRequest { prompt, answered: tx }, rx)
    }

    fn confirm(addr: &str) -> PairingPrompt {
        PairingPrompt::Confirm {
            device: Address::new(addr),
            name: "Phone".into(),
            passkey: Passkey::new(1),
        }
    }

    struct Rig {
        prompts: tokio::sync::mpsc::UnboundedSender<FakeRequest>,
        answers: tokio::sync::mpsc::UnboundedSender<(Address, bool)>,
        shown: iced::futures::channel::mpsc::Receiver<Message>,
    }

    fn rig() -> Rig {
        let (prompts, mut prompts_rx) = tokio::sync::mpsc::unbounded_channel();
        let (answers, mut answers_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut out, shown) = iced::futures::channel::mpsc::channel(16);
        tokio::spawn(async move {
            let _ = relay(&mut prompts_rx, &mut answers_rx, &mut out).await;
        });
        Rig { prompts, answers, shown }
    }

    async fn next_shown(rig: &mut Rig) -> Option<PairingPrompt> {
        use iced::futures::StreamExt;
        match tokio::time::timeout(Duration::from_secs(2), rig.shown.next()).await {
            Ok(Some(Message::PairingPrompted(p))) => Some(p),
            _ => None,
        }
    }

    /// A keyboard's "type these digits" prompt has no answer. Waiting for
    /// one stalled the relay, so every later prompt queued unseen and was
    /// rejected by the agent's timeout two minutes on.
    #[tokio::test]
    async fn a_display_prompt_does_not_hold_up_the_next_one() {
        let mut rig = rig();
        let (display, _) = fake(PairingPrompt::Display {
            device: Address::new("AA:00:00:00:00:01"),
            name: "Keyboard".into(),
            passkey: Passkey::new(7),
            entered: 0,
        });
        rig.prompts.send(display).unwrap();
        assert!(next_shown(&mut rig).await.is_some());

        let (next, answered) = fake(confirm("AA:00:00:00:00:02"));
        rig.prompts.send(next).unwrap();
        assert!(next_shown(&mut rig).await.is_some(), "the next prompt must be shown");
        rig.answers.send((Address::new("AA:00:00:00:00:02"), true)).unwrap();
        assert_eq!(answered.await, Ok(true));
    }

    /// A prompt whose pairing ended without an answer — BlueZ cancelled
    /// it, it failed — must not keep the relay waiting. The next prompt
    /// supersedes it, and the abandoned one is refused, never accepted.
    #[tokio::test]
    async fn an_unanswered_prompt_is_refused_when_the_next_one_arrives() {
        let mut rig = rig();
        let (first, first_answered) = fake(confirm("AA:00:00:00:00:03"));
        rig.prompts.send(first).unwrap();
        assert!(next_shown(&mut rig).await.is_some());

        let (second, second_answered) = fake(confirm("AA:00:00:00:00:04"));
        rig.prompts.send(second).unwrap();
        assert!(next_shown(&mut rig).await.is_some(), "the second prompt must be shown");
        assert_eq!(first_answered.await, Ok(false), "the abandoned one is refused");

        rig.answers.send((Address::new("AA:00:00:00:00:04"), true)).unwrap();
        assert_eq!(second_answered.await, Ok(true));
    }

    /// An answer names its device, so a click meant for a dialog that has
    /// gone can never answer a different device's pairing.
    #[tokio::test]
    async fn an_answer_for_another_device_answers_nothing() {
        let mut rig = rig();
        let (request, mut answered) = fake(confirm("AA:00:00:00:00:05"));
        rig.prompts.send(request).unwrap();
        assert!(next_shown(&mut rig).await.is_some());

        rig.answers.send((Address::new("AA:00:00:00:00:99"), true)).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(answered.try_recv().is_err(), "nothing may answer it yet");
        rig.answers.send((Address::new("AA:00:00:00:00:05"), false)).unwrap();
        assert_eq!(answered.await, Ok(false));
    }

    /// A relay that restarted (bluetoothd went away and came back) must
    /// receive the screen's answers. The slot used to be set once, so the
    /// second relay's channel had no sender and refused everything.
    #[test]
    fn answers_reach_the_most_recently_registered_relay() {
        let _slot = ANSWER_SLOT.lock().unwrap_or_else(|e| e.into_inner());
        let addr = Address::new("AA:00:00:00:00:06");
        let (first, _first_rx) = tokio::sync::mpsc::unbounded_channel();
        install_answers(first);
        let (second, mut second_rx) = tokio::sync::mpsc::unbounded_channel();
        install_answers(second);

        answer_pairing(&addr, true);
        let got = std::iter::from_fn(|| second_rx.try_recv().ok()).find(|(a, _)| *a == addr);
        assert_eq!(got, Some((addr, true)));
    }

    /// A pairing that ends while its prompt is open answers it — with a
    /// no — rather than just closing the dialog and leaving the relay
    /// waiting on a question nobody can see.
    #[test]
    fn a_pairing_that_ends_with_its_prompt_open_answers_it_no() {
        let _slot = ANSWER_SLOT.lock().unwrap_or_else(|e| e.into_inner());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        install_answers(tx);
        let (mut m, _backend) = module();
        for (addr, result) in [
            ("AA:00:00:00:00:07", Ok(())),
            ("AA:00:00:00:00:08", Err(LoadError::from(BluetoothError::Refused("no".into())))),
        ] {
            let addr = Address::new(addr);
            let _ = m.update(Message::PairingPrompted(PairingPrompt::Confirm {
                device: addr.clone(),
                name: "Phone".into(),
                passkey: Passkey::new(2),
            }));
            let _ = m.update(Message::Paired(addr.clone(), result));
            let got = std::iter::from_fn(|| rx.try_recv().ok()).find(|(a, _)| *a == addr);
            assert_eq!(got, Some((addr, false)), "the open prompt must be answered, and never yes");
        }
    }
}
