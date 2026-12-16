mod account;
mod dialog;
mod ipc;
mod look;
mod module;
mod modules;
mod placement;
mod places;
mod prefs;
mod search;
mod setup_cli;
mod singleton;
mod staged;
mod states;

use hyprforge_ui::density;
use hyprforge_ui::theme::{app_theme, spacing, surface, text, text_dim, FontScale};
use hyprforge_ui::widgets::{
    config_line, countdown_ring, hint_text, page_heading, pending_bar, primary_button, undo_bar, scaled_text, search_field, secondary_button,
    breadcrumb_trail, section_label, setting_list, setting_row, status_dot, toggle, Crumb, LinkRow, SettingRow, Tint,
};
use crate::module::{bar_for, Applied, Bar, Pending, SearchEntry, SettingsModule};
use crate::states::{Facts, Row, Tone};
use crate::places::{
    groups_among, place_from_cli, Group, Page, Place, SidebarRow, Sign,
};
use iced::keyboard::{self, key, Key};
use iced::widget::{column, container, operation, row, Id, Space};
use iced::{window, Background, Element, Length, Size, Subscription, Task, Theme};
use modules::appearance::AppearanceModule;
use modules::bluetooth::{BluetoothModule, LazyBlueZBackend};
use modules::desktop::DesktopModule;
use modules::session::SessionModule;
use modules::system::SystemModule;
use modules::displays::DisplaysModule;
use modules::input::InputModule;
use modules::network::{LazyNetworkManagerBackend, NetworkModule};
use modules::power::{
    LazyPowerProfilesDaemonBackend, LazyUPowerBackend, PowerModule,
};
use modules::shortcuts::ShortcutsModule;
use modules::default_apps::DefaultAppsModule;
use modules::setup::SetupModule;
use modules::app_keys::AppKeysModule;
use modules::tray::TrayModule;
use modules::window_rules::WindowRulesModule;

/// Opens the app somewhere: `hyprforge-settings --screen network`.
///
/// Deep-linking, the way `gnome-control-center wifi` does it, so a
/// desktop entry or a notification can point at the page it is about
/// rather than at the front door. The names are [`places::place_from_cli`]'s:
/// every name the app has ever answered to, every page's own, `home` and
/// `group:<name>`.
///
/// It is also what makes a screen reviewable. Proving a page *looks*
/// right means opening it and taking a picture, and without this there
/// is no way to reach one from outside the app. A screenshot is how the
/// `web-colors` bug was found; this is what makes taking one repeatable.
///
/// The same validity check `show-screen` uses, wrapped as a plain `fn(&str)
/// -> bool` so `ipc::handle_line` can validate a request without knowing
/// what a `Place` is — one source of truth for "which names are
/// screens" shared between the command line and the control socket.
pub(crate) fn screen_name_is_known(name: &str) -> bool {
    place_from_cli(name).is_some()
}

/// Every name [`place_from_cli`] accepts that is worth a line of help. The
/// aliases are deliberately left out: one canonical name per page is what
/// a help text is for.
const SCREEN_NAMES: &[&str] = &[
    "general",
    "group:connections",
    "group:devices",
    "group:power",
    "group:desktop",
    "group:apps",
    "group:people-and-privacy",
    "group:system",
    "setup",
    "displays",
    "saved-layouts",
    "power",
    "keyboard-mouse",
    "more-keyboard-and-mouse",
    "default-apps",
    "network",
    "saved-networks",
    "bluetooth",
    "windows",
    "keybinds",
    "animations",
    "window-rules",
    "sleep",
    "idle",
    "more-sleep-settings",
    "session",
    "startup",
    "environment",
    "gestures",
    "privacy",
    "advanced",
    "updates",
    "firmware",
    "storage",
    "date-time",
    "about",
    "appearance",
    "wallpaper",
    "night-light",
    "screen-sharing",
    "tray",
    "app-shortcuts",
];

/// The sidebar's width. Settings' own: procman passes its own to the same
/// widget.
const SIDEBAR_WIDTH: f32 = 232.0;

/// Where the window is wide enough to hold the sidebar beside a page.
const WIDE: f32 = 920.0;
/// Where it is too narrow even for the rail.
const NARROW: f32 = 640.0;

/// What the sidebar is drawn as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// The groups' names (232 wide).
    Full,
    /// The groups' marks alone (56 wide).
    Rail,
    /// Nothing: the toggle, at the left of the crumb line, opens the full
    /// sidebar over the page.
    Hidden,
}

/// The sidebar's shape for a window `window_width` wide. From 920 it is the
/// person's choice; between 640 and 919 it is the rail on its own, and the
/// choice comes back when the window widens; under 640 it is hidden.
fn sidebar_shape(window_width: f32, collapsed_pref: bool) -> Shape {
    if window_width >= WIDE {
        if collapsed_pref { Shape::Rail } else { Shape::Full }
    } else if window_width >= NARROW {
        Shape::Rail
    } else {
        Shape::Hidden
    }
}

/// The longest Home waits for the services that decide which rows exist.
/// Each is bounded inside its own library, so this is normally not what
/// ends the wait — a service that answers, or fails, does. It is what ends
/// it for one that is slow: drawing Home late is better than drawing it
/// wrong, and drawing it at all beats drawing it never.
const HOME_SETTLES_BY: std::time::Duration = std::time::Duration::from_millis(1500);

/// The most settings the results list: enough to find what you meant; past
/// this the query wants another letter rather than the page a scrollbar.
/// Pages are never cut: there are few, and a page is what was meant.
const RESULT_ROWS: usize = 20;

/// What a query found, in the order Enter would take it.
struct Results {
    pages: Vec<Page>,
    settings: Vec<(Page, SearchEntry<Message>)>,
    keys: Vec<(Page, SearchEntry<Message>)>,
}

impl Results {
    /// What Enter does: the first page, else the first setting, else the
    /// first key — the same order the results are drawn in, so the first
    /// row is always the one that gets taken.
    fn first(&self) -> Option<Message> {
        if let Some(page) = self.pages.first() {
            return Some(Message::Go(Place::Page(*page)));
        }
        self.settings
            .first()
            .or(self.keys.first())
            .map(|(page, entry)| Message::Reveal(*page, entry.reveal.clone()))
    }
}

/// The title over a list of results.
fn results_title(query: &str) -> String {
    format!("Results for \"{}\"", query.trim())
}

/// The one row a query that finds nothing gets.
fn nothing_matches(query: &str) -> String {
    format!("Nothing matches \"{}\"", query.trim())
}

/// Where a result lives, outermost first: a page by what it sits under, a
/// setting by the page it is on, that page included.
fn result_places(page: Page, is_setting: bool) -> Vec<Place> {
    let mut places = Place::Page(page).crumbs();
    if is_setting {
        places.push(Place::Page(page));
    }
    places
}

/// Places as a breadcrumb that is only text: a result is opened by its
/// row, so no crumb in it is a link of its own.
fn plain_crumbs(places: Vec<Place>, title: impl Fn(Place) -> String) -> Vec<Crumb<Message>> {
    places.into_iter().map(|p| Crumb { label: title(p), on_press: None }).collect()
}

/// What is said when the sidebar's choice cannot be saved: what failed, and
/// why, with no file path in it.
const SIDEBAR_NOT_SAVED: &str = "Couldn't save your sidebar choice. Your Settings preferences file can't be changed.";

/// Where the "sidebar choice not saved" line stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Notice {
    /// Nothing to say: the last save worked, or none has failed.
    None,
    /// Drawn in the band at the foot of the pane.
    Shown,
    /// Dismissed for this run. Still remembered as told, so the next
    /// failing toggle does not bring it back; a save that works forgets.
    Dismissed,
}

/// The collapsed rail's squares at 100%: its toggle, its magnifier and its
/// marks (s11).
const RAIL_SQUARE: f32 = 40.0;

/// A row's mark's box at 100%, in the sidebar.
const NAV_MARK_BASE: f32 = 20.0;
/// And on Home and a group's page, where the mark leads a larger row.
const ROW_MARK_BASE: f32 = 22.0;

/// A page's content in the pane: the library's column, centred, with at
/// least 32 either side. Left-aligning a capped column in a very wide
/// window dumps all the slack on one side, which reads as a broken layout;
/// splitting it evenly reads as deliberate margin.
///
/// The cap is for the *hairlines* — the content column proper. The list's
/// "changes waiting" dot hangs one gutter to its left, and the title and
/// crumbs start at the hairline, so the box is one gutter wider than the
/// column and that extra hangs out on the left. It is centred in what is
/// left after the same gutter is taken from the right, which is what puts
/// the column itself in the middle.
fn centred(content: Element<'_, Message>, scale: FontScale) -> Element<'_, Message> {
    let gutter = density::row_gutter(scale);
    let capped = container(content).max_width(density::content_column_max(scale) + gutter).width(Length::Fill);
    container(capped)
        .width(Length::Fill)
        .center_x(Length::Fill)
        .padding(iced::Padding { top: scale.apply(32.0), right: scale.apply(32.0) + gutter, bottom: scale.apply(32.0), left: scale.apply(32.0) })
        .into()
}

/// A bar's content held to the page's column. The library's bar fills the
/// pane edge to edge with its content 4 in from the pane, which is right
/// where the pane is wider than the column and puts the buttons against the
/// window's edge where it is not. Inset by the column's own side margins
/// (32 and the gutter the dot hangs in), the same card colour and the same
/// top line behind it so the band still runs to both edges — nothing but
/// where the content stops changes, and at widths with room it stops where
/// it did.
fn inset_bar(bar: Element<'_, Message>, scale: FontScale) -> Element<'_, Message> {
    let side = scale.apply(32.0) + density::row_gutter(scale);
    let backing = column![
        container(Space::new().width(Length::Fill).height(Length::Fixed(1.0))).style(|_t: &Theme| container::Style {
            background: Some(Background::Color(surface::card_border())),
            ..container::Style::default()
        }),
        container(Space::new().width(Length::Fill).height(Length::Fill)).height(Length::Fill).style(|_t: &Theme| {
            container::Style { background: Some(Background::Color(surface::card())), ..container::Style::default() }
        }),
    ]
    .width(Length::Fill);
    // The bar is the base layer, which gives the stack its height; the
    // backing goes under it and takes that height.
    iced::widget::Stack::new()
        .push(container(bar).padding(iced::Padding { left: side, right: side, ..iced::Padding::ZERO }).width(Length::Fill))
        .push_under(backing)
        .width(Length::Fill)
        .into()
}

/// The band at the foot of the pane that says the sidebar choice was not
/// saved: the sentence on the left and "Dismiss" on the right, on the same
/// card surface and under the same top line as the Apply bar, and held to
/// the same column. No warning dot: that 6px dot means changes are waiting,
/// and nothing else.
///
/// At least [`NOTICE_BAND_HEIGHT`] tall and no more than the sentence needs:
/// in a narrow window or at a large font scale the sentence wraps beside the
/// button and the band grows to hold it, rather than cutting it.
fn notice_band(scale: FontScale) -> Element<'static, Message> {
    foot_band(SIDEBAR_NOT_SAVED.to_string(), "Dismiss", Message::DismissSidebarNotice, scale)
}

/// One line at the foot of the pane and the one button that answers it: the
/// shape the sidebar notice and a pairing question held while the person is
/// elsewhere share. Neither draws a dot or the warning colour; a band never
/// does what its button offers on its own.
fn foot_band(sentence: String, button: &'static str, on_press: Message, scale: FontScale) -> Element<'static, Message> {
    let vertical = scale.apply(NOTICE_BAND_PADDING);
    // The floor, as `SettingRow` makes one: a strut the least height less
    // the padding, which a taller sentence outgrows. One pixel wide: a
    // zero-width strut is not laid out.
    let strut = Space::new()
        .width(Length::Fixed(1.0))
        .height(Length::Fixed(scale.apply(NOTICE_BAND_HEIGHT) - 2.0 * vertical));
    // The strut shares a row with the sentence and no gap: it is part of
    // where the sentence starts.
    let sentence = row![
        strut,
        scaled_text(sentence, density::ROW_TEXT_BASE, scale).color(text()).width(Length::Fill),
    ]
    .align_y(iced::Alignment::Center);
    let content = row![sentence.width(Length::Fill), secondary_button(button).on_press(on_press)]
    .spacing(spacing::MS)
    .align_y(iced::Alignment::Center);
    let held = container(content)
        .padding(iced::Padding {
            top: vertical,
            bottom: vertical,
            left: scale.apply(4.0),
            right: scale.apply(4.0),
        })
        .width(Length::Fill)
        .max_width(density::content_column_max(scale));
    inset_bar(container(held).width(Length::Fill).center_x(Length::Fill).into(), scale)
}

/// The band's least height at 100%: the Apply bar's, so the two read as one kind.
const NOTICE_BAND_HEIGHT: f32 = 64.0;
/// Above and below the sentence, at 100%.
const NOTICE_BAND_PADDING: f32 = 12.0;

/// This window's application id (X11 `WM_CLASS` / Wayland `app_id`).
/// Without setting `platform_specific.application_id` explicitly, iced's
/// default is an empty string (see `iced_core::window::settings::linux`),
/// which leaves nothing for Hyprland to select this window by — and
/// `focus_self` below needs exactly that to bring an already-running
/// window to the front for a second invocation that handed its request
/// off instead of opening its own. Matches the `.desktop` file's own
/// basename, per iced's own suggested convention.
const APP_ID: &str = "hyprforge-settings";

/// Set once from `--screen` before iced starts. A static because
/// `iced::daemon` builds the app from a function taking no arguments.
static INITIAL_PLACE: std::sync::OnceLock<Place> = std::sync::OnceLock::new();

/// Set from `--search`: text to open the window with in the search
/// field, its results showing.
///
/// For the same reason `--screen` exists — making a state reviewable by
/// screenshot. The results only exist while there is a query, and
/// without this there is no way to raise it from outside the app on a
/// machine with no input injector. It only applies to a window this
/// process opens; a second invocation hands its `--screen` to the
/// running one and says nothing about a search.
static INITIAL_SEARCH: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn main() -> iced::Result {
    // Keep awake's holder: this binary run only to hold the inhibit, so
    // it outlives the window that turned it on — see
    // `hyprforge_power::keep_awake`. First, before the single-instance
    // lock, which would otherwise hand the holder off to a running
    // Settings window and exit.
    if std::env::args().nth(1).as_deref() == Some(hyprforge_power::keep_awake::HOLDER_ARG) {
        let held = tokio::runtime::Runtime::new()
            .map_err(|e| e.to_string())
            .and_then(|rt| rt.block_on(hyprforge_power::keep_awake::hold()).map_err(|e| e.to_string()));
        if let Err(e) = held {
            eprintln!("hyprforge-settings: keep awake could not take hold: {e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    // `--setup`: the Set up page without a window, for a terminal and for
    // the installer — see `setup_cli`. Before the theme and the window,
    // neither of which it needs, and before the singleton handoff below,
    // which it makes for itself and only for the modes that write.
    if std::env::args().nth(1).as_deref() == Some("--setup") {
        let rest: Vec<String> = std::env::args().skip(2).collect();
        let mode = match setup_cli::parse(&rest) {
            Ok(mode) => mode,
            Err(message) => {
                eprintln!("hyprforge-settings: {message}");
                eprintln!("{}", setup_cli::USAGE);
                std::process::exit(2);
            }
        };
        let stdin = std::io::stdin();
        let status = setup_cli::run(
            &mode,
            &hyprforge_setup::Env::from_environment(),
            &hyprforge_setup::RealSystem,
            &singleton::lock_path(),
            &|| ipc::request_show_screen("setup").map_err(|e| e.to_string()),
            setup_cli::Io {
                input: &mut stdin.lock(),
                out: &mut std::io::stdout(),
                err: &mut std::io::stderr(),
            },
        );
        std::process::exit(status);
    }
    // `from_default_env()` alone defaults to ERROR, and these crates emit
    // no `error!` at all — so with RUST_LOG unset, which is how a GUI
    // launched from a menu always runs, every `warn!` in the app went
    // nowhere. That included the one saying the greeter's theme could
    // not be exported, which was itself the fix for a bug whose whole
    // symptom was silence. `hyprforge-displayd` already got this right;
    // this makes the GUI agree. RUST_LOG still overrides.
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();

    // Resolve the shared look before the first frame. This is the one
    // place that joins the two halves: hyprforge-appearance knows what
    // the user set, hyprforge-ui knows how to draw it, and neither
    // depends on the other — the app they are both part of does the
    // introduction.
    hyprforge_ui::theme::init(hyprforge_appearance::look::resolve());
    // The density too, before iced builds anything. `App::new` says it
    // again for the paths that never reach here; the first call wins.
    density::init(density::Density::Comfortable);
    // And bring the lock screen's and the greeter's copies of it up to date,
    // off the thread that is about to draw: it may scale a wallpaper. See
    // `look::republish_if_stale`.
    let _ = std::thread::Builder::new().name("republish-look".into()).spawn(look::republish_if_stale);

    // `daemon` rather than `application` because the revert countdown needs
    // its own window: a change that blanks a screen may well leave the
    // settings window itself invisible, so the prompt to undo it can't live
    // inside that window.
    // Hand-rolled rather than clap: one optional flag does not justify
    // pulling an argument parser into a GUI's dependency graph, and the
    // whole surface is visible here.
    let mut args = std::env::args().skip(1);
    // The raw string, not the parsed `Screen` — this is what travels over
    // the control socket if another instance turns out to already be
    // running (see below). The running instance validates it again
    // independently through the same `place_from_cli`, so there is one
    // source of truth either way; this process validating it too, up
    // front, is what lets a typo be reported here even when nothing is
    // running yet to hand it off to.
    let mut requested_screen: Option<String> = None;
    while let Some(arg) = args.next() {
        if arg == "--search" {
            let Some(query) = args.next() else {
                eprintln!("usage: hyprforge-settings [--screen <name>] [--search <text>]");
                std::process::exit(2);
            };
            INITIAL_SEARCH.set(query).ok().unwrap_or(());
            continue;
        }
        let value = match arg.as_str() {
            "--screen" => args.next(),
            other => other.strip_prefix("--screen=").map(str::to_string),
        };
        let Some(value) = value else {
            eprintln!(
                "usage: hyprforge-settings [--screen <{}>] [--search <text>]",
                SCREEN_NAMES.join("|")
            );
            std::process::exit(2);
        };
        match place_from_cli(&value) {
            Some(place) => {
                INITIAL_PLACE.set(place).ok().unwrap_or(());
                requested_screen = Some(value);
            }
            None => {
                // Naming a screen that does not exist is a typo worth
                // reporting, not a silent fall back to Home.
                eprintln!("hyprforge-settings: no screen called {value:?}");
                eprintln!("  known screens: {}", SCREEN_NAMES.join(", "));
                std::process::exit(2);
            }
        }
    }

    // One Settings window, ever: a second invocation (the tray spawns
    // `hyprforge-settings --screen <name>` fresh on every click) must
    // hand its request off to whichever instance is already running
    // rather than opening a second window somewhere else. See
    // `singleton.rs` for why this is an `flock`, not a PID file or a
    // `pgrep` on a name over 15 characters.
    //
    // Kept alive for as long as this `main` runs (nothing here ever drops
    // it early) — the lock covers the process's entire lifetime, not just
    // this check.
    let _singleton_lock = match singleton::acquire(&singleton::lock_path()) {
        Ok(Some(lock)) => Some(lock),
        Ok(None) => {
            // Another hyprforge-settings is already running. Handing this
            // off and exiting quietly and successfully is the whole
            // point — a tray click finding Settings already open is not
            // an error, and opening a second window here is exactly the
            // bug this exists to fix.
            let result = match &requested_screen {
                Some(name) => ipc::request_show_screen(name),
                None => ipc::request_focus(),
            };
            if let Err(e) = result {
                // Nothing to do about it from here: the request just
                // silently doesn't reach the running window this time.
                // Never printed as an alarming failure — this process is
                // still exiting 0, because a menu click is not an error.
                tracing::debug!(
                    error = %e,
                    "could not hand off to the already-running hyprforge-settings"
                );
            }
            return Ok(());
        }
        Err(e) => {
            // A broken lock (an unwritable runtime directory, say) must
            // never lock the app out entirely — start normally, same as
            // if this were the only instance.
            tracing::warn!(
                error = %e,
                "could not check whether hyprforge-settings is already running; starting normally"
            );
            None
        }
    };

    iced::daemon(App::new, App::update, App::view)
        .title(App::title)
        .theme(App::theme)
        .subscription(App::subscription)
        .run()
}

/// Settings for the main window, opened on boot.
fn main_window_settings() -> window::Settings {
    window::Settings {
        size: Size::new(1000.0, 700.0),
        min_size: Some(Size::new(760.0, 520.0)),
        position: window::Position::Centered,
        // A close request is asked about, not obeyed: with changes waiting it
        // opens a question (`App::close_requested`), and the window goes only
        // when the answer is to close it. The revert prompt keeps the default,
        // so it still closes as it always has.
        exit_on_close_request: false,
        // See `APP_ID`'s doc: without this, Hyprland has nothing to
        // select this window by, and `focus_self` (used when a second
        // invocation hands its `--screen` off instead of opening its
        // own window) has nothing to target.
        platform_specific: window::settings::PlatformSpecific {
            application_id: APP_ID.to_string(),
            ..window::settings::PlatformSpecific::default()
        },
        ..window::Settings::default()
    }
}

/// The revert prompt's window title.
///
/// Also the handle Hyprland's dispatchers use to find it (see
/// [`pin_revert_popup`]), so it must stay stable, unique, and free of regex
/// metacharacters. The window is undecorated, so this is an identifier
/// rather than a visible caption.
const REVERT_POPUP_TITLE: &str = "Hyprforge Keep Display Settings";

/// The countdown ring's side at 100%.
const REVERT_RING_BASE: f32 = 56.0;

/// What the countdown prompt says under its question.
///
/// "Automatically" and "if you can't see this" are the point: the prompt
/// exists because the change may have blanked the screen it is on, and
/// someone who can read it needs to know that doing nothing is safe.
fn revert_sentence(left: u32) -> String {
    match left {
        1 => "Reverting automatically in 1 second if you can't see this.".into(),
        n => format!("Reverting automatically in {n} seconds if you can't see this."),
    }
}

/// How many of the change's lines the prompt shows before "and N more":
/// it has to fit a fixed window that may be all that's legible.
const REVERT_LINES: usize = 3;

/// The change's lines as the prompt shows them.
fn revert_lines(changes: &[String]) -> Vec<String> {
    let mut lines: Vec<String> = changes.iter().take(REVERT_LINES).cloned().collect();
    if changes.len() > REVERT_LINES {
        lines.push(format!("and {} more", changes.len() - REVERT_LINES));
    }
    lines
}

fn revert_popup_settings() -> window::Settings {
    window::Settings {
        // Tall enough for the change's lines under the question; the
        // window is fixed-size and opens before the daemon has said what
        // changed.
        size: Size::new(460.0, 260.0),
        position: window::Position::Centered,
        resizable: false,
        decorations: false,
        // Honoured on X11/Windows/macOS. Wayland has no always-on-top
        // protocol, so this is a no-op there and `pin_revert_popup` does
        // the real work — it's set anyway so the intent survives a port.
        level: window::Level::AlwaysOnTop,
        ..window::Settings::default()
    }
}

/// Floats and pins the popup via Hyprland's IPC.
///
/// A Wayland client cannot ask to be kept above other windows — there's no
/// protocol for it — so `window::Level::AlwaysOnTop` does nothing here.
/// Hyprland can do it on our behalf: `float` lifts it out of the tiling
/// layout, and `pin` keeps it visible on every workspace. Without this the
/// prompt can end up tiled behind, or on a workspace the user isn't looking
/// at, which defeats the entire point of a countdown you must answer.
///
/// Best-effort by design: if the dispatch fails the prompt is still a real
/// window the user can reach, and the daemon reverts on its own regardless.
async fn pin_revert_popup() {
    // Give the compositor a moment to map the window before addressing it.
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;

    // Lua long-bracket strings pass their contents through verbatim, with no
    // escape processing, so a selector can never break the dispatch's own
    // parse — the same reason the window-rules codegen quotes regexes this
    // way. (A `\?` inside a normal Lua "..." literal is a hard parse error.)
    let selector = format!("[[title:^{REVERT_POPUP_TITLE}$]]");
    for dispatcher in ["float", "pin"] {
        let call =
            format!("hl.dsp.window.{dispatcher}({{ action = \"set\", window = {selector} }})");
        let dispatched = tokio::time::timeout(
            hyprforge_core::command::TIMEOUT,
            tokio::process::Command::new("hyprctl").arg("dispatch").arg(&call).output(),
        )
        .await;
        match dispatched.unwrap_or_else(|_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "hyprctl did not answer",
            ))
        }) {
            Ok(out) => {
                // hyprctl exits 0 even when the Lua call itself errored, so
                // the response body is what actually reports success.
                let body = String::from_utf8_lossy(&out.stdout);
                if !body.trim().eq_ignore_ascii_case("ok") {
                    tracing::warn!(
                        dispatcher,
                        response = %body.trim(),
                        "hyprctl rejected the dispatch; revert prompt may not stay on top"
                    );
                }
            }
            Err(e) => {
                // Not running Hyprland, or hyprctl isn't installed. The
                // prompt is still a real window the user can reach, and the
                // daemon reverts on its own either way.
                tracing::debug!(error = %e, "could not run hyprctl to pin the revert prompt");
                return;
            }
        }
    }
}

/// Focus is `hl.dsp.focus({ window = selector })`, and the verb was
/// checked against the running compositor rather than inferred from the
/// `float`/`pin` calls above it. The obvious guess —
/// `hl.dsp.window.focuswindow`, matching the shorthand `pin_revert_popup`
/// uses and Hyprland's own dispatcher name — does not exist here: the
/// compositor answers "attempt to call a nil value (field
/// 'focuswindow')". `hyprforge-shortcuts`'s catalogue agrees, carrying
/// this one as a bare `focus`.
///
/// A selector matching nothing comes back as "hl.focus: window not
/// found", which is what distinguishes "the right name" from "a name
/// that parses" — and is how this one was confirmed. A wrong verb would
/// cost only a logged warning, never a broken screen switch, which is
/// exactly why it was worth checking rather than trusting.
async fn focus_self() {
    let selector = format!("[[class:^{APP_ID}$]]");
    // `hl.dsp.focus`, top level — not `hl.dsp.window.focuswindow`, which
    // does not exist: the compositor answers "attempt to call a nil
    // value (field 'focuswindow')". Checked against the running
    // compositor rather than guessed, the way CLAUDE.md says every claim
    // about somebody else's interface has to be, and it agrees with
    // `hyprforge-shortcuts`'s catalogue, which also has this dispatcher
    // as a bare `focus`. A selector that matches nothing comes back as
    // "hl.focus: window not found", which is how this was confirmed to
    // be the right name rather than merely a name that parses.
    let call = format!("hl.dsp.focus({{ window = {selector} }})");
    let dispatched = tokio::time::timeout(
        hyprforge_core::command::TIMEOUT,
        tokio::process::Command::new("hyprctl").arg("dispatch").arg(&call).output(),
    )
    .await;
    match dispatched.unwrap_or_else(|_| {
        Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "hyprctl did not answer"))
    }) {
        Ok(out) => {
            let body = String::from_utf8_lossy(&out.stdout);
            if !body.trim().eq_ignore_ascii_case("ok") {
                tracing::warn!(
                    response = %body.trim(),
                    "hyprctl rejected the focus dispatch; the settings window may not have been raised"
                );
            }
        }
        Err(e) => {
            tracing::debug!(error = %e, "could not run hyprctl to focus the settings window");
        }
    }
}

/// One of the old screens: *what draws a page's body*.
///
/// Not the same thing as a module: Appearance's three tabs and Desktop's
/// four are pages of their own, each backed by the one module that holds
/// their state — see [`Screen::host`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    DefaultApps,
    WindowsWorkspaces,
    Shortcuts,
    Animations,
    WindowRules,
    Idle,
    Startup,
    Environment,
    Permissions,
    System,
    Appearance,
    Wallpaper,
    NightLight,
    Tray,
    AppShortcuts,
    Setup,
}

impl Screen {
    /// Every screen, for tests that walk them. Kept honest by an
    /// exhaustive `match` in `every_old_screen_is_drawn_by_exactly_one_page`.
    #[cfg(test)]
    const ALL: [Screen; 16] = [
        Screen::DefaultApps,
        Screen::WindowsWorkspaces,
        Screen::Shortcuts,
        Screen::Animations,
        Screen::WindowRules,
        Screen::Idle,
        Screen::Startup,
        Screen::Environment,
        Screen::Permissions,
        Screen::System,
        Screen::Appearance,
        Screen::Wallpaper,
        Screen::NightLight,
        Screen::Tray,
        Screen::AppShortcuts,
        Screen::Setup,
    ];

    /// The module that holds this page's state and draws its body.
    fn host(self) -> Host {
        match self {
            Screen::DefaultApps => Host::DefaultApps,
            Screen::Shortcuts => Host::Shortcuts,
            Screen::WindowRules => Host::WindowRules,
            Screen::Startup | Screen::Environment | Screen::Permissions => Host::Session,
            Screen::System => Host::System,
            Screen::Tray => Host::Tray,
            Screen::AppShortcuts => Host::AppKeys,
            Screen::Setup => Host::Setup,
            Screen::Appearance | Screen::WindowsWorkspaces | Screen::Animations => Host::Appearance,
            Screen::Wallpaper | Screen::NightLight | Screen::Idle => Host::Desktop,
        }
    }

    /// Which of Appearance's tabs this page is, if it is one.
    fn appearance_tab(self) -> Option<modules::appearance::Tab> {
        use modules::appearance::Tab;
        match self {
            Screen::Appearance => Some(Tab::Theme),
            Screen::WindowsWorkspaces => Some(Tab::Windows),
            Screen::Animations => Some(Tab::Animations),
            _ => None,
        }
    }

    /// Which of Session's lists this page is, if it is one. Touchpad gestures is
    /// the fourth, and a composed page (`Composed::TouchpadGestures`).
    fn session_tab(self) -> Option<modules::session::Tab> {
        use modules::session::Tab;
        match self {
            Screen::Startup => Some(Tab::Autostart),
            Screen::Environment => Some(Tab::Environment),
            Screen::Permissions => Some(Tab::Permissions),
            _ => None,
        }
    }

    /// Which of Desktop's tabs this page is, if it is one.
    fn desktop_tab(self) -> Option<modules::desktop::Tab> {
        use modules::desktop::Tab;
        match self {
            Screen::Wallpaper => Some(Tab::Wallpaper),
            Screen::NightLight => Some(Tab::NightLight),
            Screen::Idle => Some(Tab::Idle),
            _ => None,
        }
    }
}

/// One of the modules the app hosts. Every per-module dispatch in the
/// shell matches on this rather than on [`Screen`], so a page added over
/// an existing module's tab needs no new arm anywhere but [`Screen`]'s
/// own methods.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Host {
    Displays,
    WindowRules,
    Shortcuts,
    Input,
    Network,
    Bluetooth,
    Power,
    Tray,
    AppKeys,
    Appearance,
    Desktop,
    DefaultApps,
    Session,
    System,
    Setup,
}

/// What draws a page's body. A page keeps its body until it is redesigned;
/// a redesigned page that the shell assembles from a module's pieces has a
/// second kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Body {
    Old(Screen),
    /// Drawn by the shell from a module's own rows, in one list with the
    /// links under them, instead of the module's whole view.
    Composed(Composed),
    /// A page General links to that is not built yet: one line saying so,
    /// and nothing that could be mistaken for a setting.
    NotBuilt,
}

/// A page the shell assembles. Each says which module its rows come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Composed {
    SleepAndHibernate,
    BatteryAndPower,
    /// The Wi-Fi switch, the network in use and what is in range.
    Network,
    /// The network in use: its addresses, Disconnect, Forget.
    NetworkDetails,
    SavedNetworks,
    /// The Bluetooth switch, the devices paired here and those nearby.
    Bluetooth,
    /// A paired device: Disconnect or Connect, trust, Forget.
    BluetoothDevice,
    /// Screen sharing: the two everyday choices, then the frame rate, the
    /// picker and the slower capture path, and what restarting it costs.
    Sharing,
    /// The layout, the pointer's speed and the touchpad's few switches, and
    /// the way to the rest.
    KeyboardAndMouse,
    /// Everything else about typing and pointing, by device: generated from
    /// the catalogue. The long tail is Advanced's.
    MoreKeyboardAndMouse,
    /// The three-finger switch, the other gestures, and Add a gesture: drawn
    /// from Session's own rows, with its dialog.
    TouchpadGestures,
    /// The links to Saved layouts and Night light, the arrangement and a
    /// screen's rows: drawn from the Displays module's own pieces.
    Displays,
    /// The layouts this computer remembers, and what to do with another
    /// screen that is plugged in.
    SavedLayouts,
}

impl Body {
    /// The old screen drawing this body, if it is one.
    fn screen(self) -> Option<Screen> {
        match self {
            Body::Old(screen) => Some(screen),
            Body::Composed(_) | Body::NotBuilt => None,
        }
    }

    /// The module whose state this body draws and refreshes: none for a
    /// page not built yet, so it borrows no module's buttons, bar or title.
    fn host(self) -> Option<Host> {
        Some(match self {
            Body::Old(screen) => screen.host(),
            Body::Composed(Composed::SleepAndHibernate | Composed::BatteryAndPower) => Host::Power,
            Body::Composed(Composed::Network | Composed::NetworkDetails | Composed::SavedNetworks) => Host::Network,
            Body::Composed(Composed::Bluetooth | Composed::BluetoothDevice) => Host::Bluetooth,
            Body::Composed(Composed::Sharing) => Host::Desktop,
            Body::Composed(Composed::KeyboardAndMouse | Composed::MoreKeyboardAndMouse) => Host::Input,
            Body::Composed(Composed::TouchpadGestures) => Host::Session,
            Body::Composed(Composed::Displays | Composed::SavedLayouts) => Host::Displays,
            Body::NotBuilt => return None,
        })
    }
}

/// What draws `page`. Every old screen is drawn by exactly one page —
/// nothing from before the regroup is lost, and nothing is drawn twice.
fn body(page: Page) -> Body {
    match page {
        Page::Network => Body::Composed(Composed::Network),
        Page::NetworkDetails => Body::Composed(Composed::NetworkDetails),
        Page::SavedNetworks => Body::Composed(Composed::SavedNetworks),
        Page::Bluetooth => Body::Composed(Composed::Bluetooth),
        Page::BluetoothDevice => Body::Composed(Composed::BluetoothDevice),
        Page::Sharing => Body::Composed(Composed::Sharing),
        Page::Displays => Body::Composed(Composed::Displays),
        Page::SavedLayouts => Body::Composed(Composed::SavedLayouts),
        Page::NightLight => Body::Old(Screen::NightLight),
        Page::KeyboardAndMouse => Body::Composed(Composed::KeyboardAndMouse),
        Page::MoreKeyboardAndMouse => Body::Composed(Composed::MoreKeyboardAndMouse),
        Page::TouchpadGestures => Body::Composed(Composed::TouchpadGestures),
        Page::BatteryAndPower => Body::Composed(Composed::BatteryAndPower),
        Page::SleepAndHibernate => Body::Composed(Composed::SleepAndHibernate),
        Page::MoreSleepSettings => Body::Old(Screen::Idle),
        Page::Appearance => Body::Old(Screen::Appearance),
        Page::Animations => Body::Old(Screen::Animations),
        Page::Wallpaper => Body::Old(Screen::Wallpaper),
        Page::WindowsAndTiling => Body::Old(Screen::WindowsWorkspaces),
        Page::WindowRules => Body::Old(Screen::WindowRules),
        Page::KeyboardShortcuts => Body::Old(Screen::Shortcuts),
        Page::AppShortcuts => Body::Old(Screen::AppShortcuts),
        Page::Tray => Body::Old(Screen::Tray),
        Page::DefaultApps => Body::Old(Screen::DefaultApps),
        Page::Startup => Body::Old(Screen::Startup),
        Page::EnvironmentVariables => Body::Old(Screen::Environment),
        Page::Privacy => Body::Old(Screen::Permissions),
        Page::SetUp => Body::Old(Screen::Setup),
        Page::Advanced => Body::Old(Screen::System),
        Page::SystemUpdates | Page::FirmwareUpdates | Page::Storage | Page::DateAndTime | Page::About => Body::NotBuilt,
    }
}

#[derive(Debug, Clone)]
enum Message {
    /// Open a place: Home, a group's page or a page.
    Go(Place),
    /// One level up — see [`Place::up`]. Alt+Left, Backspace outside a
    /// field, and the mouse's back button.
    Back,
    SearchChanged(String),
    /// A letter typed while no field had the focus, in this window: it
    /// starts a search. Read from the press's `text`, never its `key`, so
    /// Shift+j is `J`.
    SearchLetter(window::Id, String),
    /// Escape, when the search field itself took it: clears a query and
    /// does nothing else. See [`window_event`].
    ClearSearch,
    /// Enter in the search field: take the first result.
    SearchSubmit,
    /// A setting picked in the results: go to its page, then send the
    /// page what it needs to bring that setting into view.
    Reveal(Page, Vec<Message>),
    FocusSearch,
    ClearOrCancel,
    /// A key an open dialog answers: Escape cancels it, Enter does its verb
    /// when the verb can be pressed. See [`window_event`].
    DialogKey(hyprforge_ui::widgets::DialogKey),
    /// The test dialog's own messages (see `dialog::stub`).
    #[cfg(test)]
    Stub(dialog::stub::StubMessage),
    RefreshActive,
    Displays(modules::displays::Message),
    WindowRules(modules::window_rules::Message),
    Shortcuts(modules::shortcuts::Message),
    Input(modules::input::Message),
    Network(modules::network::Message),
    Bluetooth(modules::bluetooth::Message),
    Power(modules::power::Message),
    Tray(modules::tray::Message),
    AppKeys(modules::app_keys::Message),
    Appearance(modules::appearance::Message),
    Desktop(modules::desktop::Message),
    DefaultApps(modules::default_apps::Message),
    Session(modules::session::Message),
    System(modules::catalog_screen::Message),
    Setup(modules::setup::Message),
    WindowOpened(window::Id),
    /// The window manager (or the window's own button) asked for this window
    /// to close. See [`App::close_requested`].
    CloseRequested(window::Id),
    /// "Keep editing" on the question closing asks, and Escape and the dim
    /// layer with it.
    CloseKeep,
    /// "Discard and close": the changes waiting go with the window.
    CloseDiscard,
    WindowClosed(window::Id),
    RevertPopupOpened(window::Id),
    /// Something arrived on the control socket — see `ipc.rs`. A second
    /// `hyprforge-settings` invocation found this one already running and
    /// handed its request off instead of opening its own window.
    ExternalRequest(ipc::Signal),
    /// The Advanced page's "Show config names" switch — see `prefs`.
    ShowConfigNames(bool),
    /// The sidebar's button: the full sidebar, or its icons alone.
    ToggleSidebar,
    /// The rail's magnifier: bring the sidebar back, with the cursor in its
    /// search field.
    SearchFromRail,
    /// "Dismiss" on the line saying the sidebar choice was not saved.
    DismissSidebarNotice,
    /// A press beside the overlaid sidebar: it goes away, and nothing else
    /// happens.
    CloseSidebar,
    /// The main window changed size.
    WindowResized(window::Id, Size),
    Noop,
    /// Who is signed in, asked once at start (`account::read`).
    AccountRead(account::Account),
    /// Sharing's Apply: its rows belong to more than one module, and each
    /// writes only its own rows on the page.
    ApplySharing,
    /// Sharing's Discard, the same way.
    DiscardSharing,
    /// Advanced's Apply: its own rows and Keyboard and mouse's long tail,
    /// each module writing only what it draws there.
    ApplyAdvanced,
    /// Advanced's Discard, the same way.
    DiscardAdvanced,
}

struct App {
    place: Place,
    /// Who is signed in, for the top of the sidebar. `None` until asked:
    /// the sidebar draws nothing there rather than a placeholder name.
    account: Option<account::Account>,
    displays: DisplaysModule,
    window_rules: WindowRulesModule,
    shortcuts: ShortcutsModule,
    input: InputModule,
    network: NetworkModule<LazyNetworkManagerBackend>,
    bluetooth: BluetoothModule<LazyBlueZBackend>,
    power: PowerModule<hyprforge_power::DetachedBackend, LazyUPowerBackend, LazyPowerProfilesDaemonBackend>,
    tray: TrayModule,
    app_keys: AppKeysModule,
    appearance: AppearanceModule,
    desktop: DesktopModule,
    default_apps: DefaultAppsModule,
    session: SessionModule,
    system: SystemModule,
    setup: SetupModule,
    /// When the app started: Home holds its list back until the services
    /// that decide its rows have answered, or [`HOME_SETTLES_BY`] has passed.
    started: std::time::Instant,
    search_query: String,
    search_id: Id,
    /// The shell's one scroll area, so a search result can bring its row into view.
    scroll_id: Id,
    font_scale: FontScale,
    /// The app's own preferences; [`prefs`] holds the copy rows read.
    prefs: prefs::Prefs,
    /// Why the last change to `prefs` could not be saved, under the
    /// switch that made it.
    prefs_error: Option<String>,
    /// Whether the sidebar choice could not be saved, and whether that has
    /// been said and dismissed. Drawn at the foot of every place.
    sidebar_notice: Notice,
    main_window: Option<window::Id>,
    /// The main window's width, from `window::resize_events()`: what
    /// decides the sidebar's shape.
    window_width: f32,
    /// The full sidebar is drawn over the page, because the window is too
    /// narrow to hold it beside one.
    sidebar_overlay: bool,
    /// The pinned countdown prompt, while a display change is provisional.
    revert_popup: Option<window::Id>,
    /// The window was asked to close while pages had changes waiting, and
    /// the person has not answered yet. A dialog over everything, whatever
    /// page is open.
    close_asked: bool,
    /// A page with a dialog of its own, for the tests of what the shell does
    /// around one: no module has a real dialog yet.
    #[cfg(test)]
    stub_dialog: dialog::stub::StubDialog,
}

/// What each module that does something only while its page is open is told
/// about where the person is. The one place that decides it: `sync_viewing`
/// sends it whenever the place changes, and `App::new_at` sends it for the
/// place the app opens on — two copies of this drifted once, and a window
/// opened straight onto Bluetooth never looked for devices.
struct ViewingMessages {
    power: modules::power::Message,
    network: modules::network::Message,
    /// The Bluetooth page itself: looking for devices is for the list, and
    /// stops the moment it is left.
    bluetooth: modules::bluetooth::Message,
    /// Either Bluetooth page: the pairing dialog is drawn over both, and a
    /// question already drawn is refused when neither is on screen.
    bluetooth_pages: modules::bluetooth::Message,
    /// Either of the keyboard and mouse pages: what is plugged in is read
    /// each time one opens.
    input: modules::input::Message,
    /// Touchpad gestures: its dialog belongs to the page it opened on.
    session: modules::session::Message,
    /// Displays and Saved layouts: the layouts are read each time one opens,
    /// and a layout's dialog belongs to Saved layouts alone.
    displays: modules::displays::Message,
}

fn viewing_messages(place: Place) -> ViewingMessages {
    ViewingMessages {
        power: modules::power::Message::Viewing(place == Place::Page(Page::BatteryAndPower)),
        // Network is the page itself, not what it opens: leaving for its
        // network's page or Saved networks drops what was typed toward a
        // password.
        network: modules::network::Message::Viewing(place == Place::Page(Page::Network)),
        bluetooth: modules::bluetooth::Message::Viewing(place == Place::Page(Page::Bluetooth)),
        bluetooth_pages: modules::bluetooth::Message::Shown(matches!(
            place,
            Place::Page(Page::Bluetooth | Page::BluetoothDevice)
        )),
        input: modules::input::Message::Viewing(matches!(
            place,
            Place::Page(Page::KeyboardAndMouse | Page::MoreKeyboardAndMouse)
        )),
        session: modules::session::Message::Viewing(place == Place::Page(Page::TouchpadGestures)),
        displays: modules::displays::Message::Viewing(match place {
            Place::Page(page @ (Page::Displays | Page::SavedLayouts)) => Some(page),
            _ => None,
        }),
    }
}

impl App {
    fn new() -> (Self, Task<Message>) {
        Self::new_at(INITIAL_PLACE.get().copied().unwrap_or(Place::Home))
    }

    /// The app opened on `place`: `--screen`, or Home.
    fn new_at(place: Place) -> (Self, Task<Message>) {
        // Settings draws at the generous sizes. Chosen here, the first
        // thing `new` does, rather than only in `main`, so a test or the
        // offscreen render that builds an `App` gets the same density a
        // window does: there is no other way for them to ask for it.
        // `init` keeps the first choice, so a second `App::new` is
        // harmless.
        density::init(density::Density::Comfortable);
        let (mut displays, displays_task) = DisplaysModule::new();
        let (window_rules, window_rules_task) = WindowRulesModule::new();
        let (shortcuts, shortcuts_task) = ShortcutsModule::new();
        let (mut input, input_task) = InputModule::new();
        let (mut network, network_task) =
            NetworkModule::new(std::sync::Arc::new(LazyNetworkManagerBackend::new()));
        let (mut bluetooth, bluetooth_task) =
            BluetoothModule::new(std::sync::Arc::new(LazyBlueZBackend::new()));
        let (mut power, power_task) = PowerModule::new(
            // Keep awake is held by a process of its own, so closing this
            // window no longer turns it off — `hyprforge_power::keep_awake`.
            std::sync::Arc::new(hyprforge_power::DetachedBackend::this_binary().unwrap_or_else(|_| {
                hyprforge_power::DetachedBackend::new("hyprforge-settings".into())
            })),
            std::sync::Arc::new(LazyUPowerBackend::new()),
            std::sync::Arc::new(LazyPowerProfilesDaemonBackend::new()),
        );
        let (tray, tray_task) = TrayModule::new();
        let (app_keys, app_keys_task) = AppKeysModule::new();
        // Home, unless `--screen` named somewhere: a first launch no longer
        // moves the window to Set up — Home's first row says so while
        // steps are left.
        let screen = App::screen_of(place);
        // Opened on a page that does something while it is open
        // (`--screen power|network|bluetooth`): told exactly what `sync_viewing`
        // tells them, from the one function that says it, and their tasks run.
        let viewing = viewing_messages(place);
        let viewing_tasks = Task::batch([
            power.update(viewing.power).map(Message::Power),
            network.update(viewing.network).map(Message::Network),
            bluetooth.update(viewing.bluetooth).map(Message::Bluetooth),
            bluetooth.update(viewing.bluetooth_pages).map(Message::Bluetooth),
            input.update(viewing.input).map(Message::Input),
            displays.update(viewing.displays).map(Message::Displays),
        ]);
        let (mut appearance, appearance_task) = AppearanceModule::new();
        let (mut desktop, desktop_task) = DesktopModule::new();
        // The same as `open_tabs`, before there is an `App` to call it on.
        if let Some(tab) = screen.and_then(Screen::appearance_tab) {
            let _ = appearance.update(modules::appearance::Message::TabSelected(tab));
        }
        if let Some(tab) = screen.and_then(Screen::desktop_tab) {
            let _ = desktop.update(modules::desktop::Message::TabSelected(tab));
        }
        let (default_apps, default_apps_task) = DefaultAppsModule::new();
        let (mut session, session_task) = SessionModule::new();
        if let Some(tab) = screen.and_then(Screen::session_tab) {
            let _ = session.update(modules::session::Message::TabSelected(tab));
        }
        if place == Place::Page(Page::TouchpadGestures) {
            let _ = session.update(modules::session::Message::TabSelected(modules::session::Tab::Gestures));
        }
        let _ = session.update(viewing.session);
        let (system, system_task) = SystemModule::new();
        // The first check runs on the blocking pool and the window opens
        // without it; Home's first row appears when it arrives.
        let (setup, setup_task) = SetupModule::new();
        (
            App {
                place,
                displays,
                window_rules,
                shortcuts,
                input,
                network,
                bluetooth,
                power,
                tray,
                app_keys,
                appearance,
                desktop,
                default_apps,
                session,
                system,
                setup,
                started: std::time::Instant::now(),
                search_query: INITIAL_SEARCH.get().cloned().unwrap_or_default(),
                search_id: Id::unique(),
                scroll_id: Id::unique(),
                font_scale: FontScale(hyprforge_ui::theme::active().font_scale),
                prefs: prefs::load(),
                prefs_error: None,
                sidebar_notice: Notice::None,
                main_window: None,
                window_width: main_window_settings().size.width,
                sidebar_overlay: false,
                revert_popup: None,
                close_asked: false,
                account: None,
                #[cfg(test)]
                stub_dialog: dialog::stub::StubDialog::default(),
            },
            Task::batch([
                window::open(main_window_settings()).1.map(Message::WindowOpened),
                displays_task.map(Message::Displays),
                window_rules_task.map(Message::WindowRules),
                shortcuts_task.map(Message::Shortcuts),
                input_task.map(Message::Input),
                network_task.map(Message::Network),
                bluetooth_task.map(Message::Bluetooth),
                viewing_tasks,
                power_task.map(Message::Power),
                tray_task.map(Message::Tray),
                app_keys_task.map(Message::AppKeys),
                appearance_task.map(Message::Appearance),
                desktop_task.map(Message::Desktop),
                default_apps_task.map(Message::DefaultApps),
                session_task.map(Message::Session),
                system_task.map(Message::System),
                setup_task.map(Message::Setup),
                Task::perform(
                    async { tokio::task::spawn_blocking(account::read).await.unwrap_or_default() },
                    Message::AccountRead,
                ),
            ]),
        )
    }

    fn theme(&self, _window: window::Id) -> Theme {
        app_theme()
    }

    fn title(&self, window: window::Id) -> String {
        if Some(window) == self.revert_popup {
            REVERT_POPUP_TITLE.to_string()
        } else {
            "Hyprforge Settings".to_string()
        }
    }

    /// Opens or closes the countdown prompt to match the module's state.
    ///
    /// Driven from the module rather than duplicated: `revert_seconds_left`
    /// is set by the daemon's `RevertPending` signal and cleared by
    /// `RevertResolved`, so the window's lifetime tracks the daemon's own
    /// notion of "a change is provisional" instead of a second timer that
    /// could drift out of sync with it.
    fn sync_revert_popup(&mut self) -> Task<Message> {
        match (self.displays.revert_seconds_left(), self.revert_popup) {
            (Some(_), None) => {
                // Record the id now, not on `RevertPopupOpened`. `window::open`
                // hands it back before the window exists, and this runs on
                // every message from the module — including the `RevertTick`
                // that arrives every second while a countdown is live. Waiting
                // for the open to round-trip leaves those ticks looking at a
                // popup that is still `None`, so each one opens another window,
                // and every window whose id isn't the one recorded here falls
                // through `view` to the full settings UI, drawn at the prompt's
                // 420x190.
                let (id, open) = window::open(revert_popup_settings());
                self.revert_popup = Some(id);
                open.map(Message::RevertPopupOpened)
            }
            (None, Some(id)) => {
                self.revert_popup = None;
                window::close(id)
            }
            _ => Task::none(),
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let (before, reveals) = (self.place, matches!(message, Message::Reveal(..)));
        let task = self.update_dialog_aware(message);
        // The one scroll area is the shell's, whatever page is in it, and a
        // search result that scrolled it to the foot of a long page would leave
        // the next page opened there too. Every change of place starts at the
        // top. A reveal decides its own offset (`Message::Reveal`).
        if !reveals && self.place != before {
            Task::batch([task, self.scroll_to(0.0)])
        } else {
            task
        }
    }

    /// Scrolls the shell's scroll area to a fraction of the way down it.
    fn scroll_to(&self, y: f32) -> Task<Message> {
        operation::snap_to(self.scroll_id.clone(), iced::widget::scrollable::RelativeOffset { x: 0.0, y })
    }

    fn update_dialog_aware(&mut self, message: Message) -> Task<Message> {
        // A dialog that this message closes leaves the row it came from
        // outlined, the way a search result's row is: iced cannot give focus
        // back to a row, and the outline is how a person sees where they are.
        if !self.dialog_open() {
            return self.apply(message);
        }
        let reveal = dialog::reveal_after(&message);
        let task = self.apply(message);
        match reveal {
            Some(row) if !self.dialog_open() => Task::batch([task, self.apply(row)]),
            _ => task,
        }
    }

    fn apply(&mut self, message: Message) -> Task<Message> {
        // While a dialog is open it is the only thing keys and the pointer
        // mean anything to. The listeners are swapped when one opens, but iced
        // recomputes subscriptions only after `update`, so a key in the same
        // batch as the press that opened it still reaches the old ones — and
        // an Escape would cancel a draft behind the dialog, and a letter would
        // start a search with the first character of a Wi-Fi password. So the
        // messages those listeners send are answered here, whatever sent them.
        if self.dialog_open() {
            match message {
                // Escape: the dialog is answered first, exactly as its own.
                Message::ClearOrCancel | Message::ClearSearch => {
                    return self.update(Message::DialogKey(hyprforge_ui::widgets::DialogKey::Cancel));
                }
                // Type-anywhere search, the search shortcuts, Back, the place
                // jumps (Ctrl+1..3, a result) and Refresh: nothing, for the
                // page is not there to receive them.
                Message::SearchLetter(..)
                | Message::SearchChanged(_)
                | Message::SearchSubmit
                | Message::FocusSearch
                | Message::SearchFromRail
                | Message::Back
                | Message::Go(_)
                | Message::Reveal(..)
                | Message::RefreshActive => return Task::none(),
                _ => {}
            }
        }
        match message {
            #[cfg(test)]
            Message::Stub(message) => {
                self.stub_dialog.update(message);
                Task::none()
            }
            Message::DialogKey(key) => {
                // The messages are taken first: the open dialog borrows the
                // app, and what its keys send changes it.
                let sent = self.open_dialog().map(|open| match key {
                    hyprforge_ui::widgets::DialogKey::Cancel => Some(open.escape),
                    hyprforge_ui::widgets::DialogKey::Confirm => open.confirm,
                });
                match sent.flatten() {
                    Some(message) => self.update(message),
                    None => Task::none(),
                }
            }
            Message::Go(place) => {
                self.place = place;
                self.sidebar_overlay = false;
                self.open_tabs();
                // Going somewhere closes the search, whether it was a
                // result that sent you or the sidebar.
                self.search_query.clear();
                self.sync_viewing()
            }
            // One level up, and nowhere from Home or a group's page — which
            // have no level above them.
            Message::Back => match self.place.up() {
                Some(place) => self.update(Message::Go(place)),
                None => Task::none(),
            },
            Message::SearchSubmit => match self.results().first() {
                Some(pick) => self.update(pick),
                None => Task::none(),
            },
            Message::Reveal(page, messages) => {
                self.place = Place::Page(page);
                self.sidebar_overlay = false;
                self.open_tabs();
                self.search_query.clear();
                let mut tasks = Vec::with_capacity(messages.len() + 2);
                tasks.push(self.sync_viewing());
                // A long page does not show a row that is far down it: scroll
                // to where it is. Pages that are short do not ask.
                // The row's own place, or the top: never the offset the last page left.
                tasks.push(self.scroll_to(reveal_scroll(page, &messages, &self.input.plugged).unwrap_or(0.0)));
                for message in messages {
                    tasks.push(self.update(message));
                }
                Task::batch(tasks)
            }
            Message::SearchChanged(query) => {
                self.search_query = query;
                Task::none()
            }
            // Only the query: the field took the Escape, so `ClearOrCancel`
            // never saw it, and what it would cancel (a draft, a dialog) is
            // not what this press was for. Nothing to clear, nothing done.
            Message::ClearSearch => {
                if self.searching() {
                    self.search_query.clear();
                } else {
                    self.sidebar_overlay = false;
                }
                Task::none()
            }
            Message::SearchLetter(window, letter) => {
                // Only the main window's keys: the revert countdown is a
                // window of its own, and what is typed there is not a search.
                if Some(window) != self.main_window {
                    return Task::none();
                }
                self.expand_sidebar();
                self.search_query.push_str(&letter);
                operation::focus(self.search_id.clone())
            }
            Message::FocusSearch => operation::focus(self.search_id.clone()),
            Message::ClearOrCancel => {
                if !self.search_query.is_empty() {
                    self.search_query.clear();
                    Task::none()
                } else if self.sidebar_overlay {
                    self.sidebar_overlay = false;
                    Task::none()
                } else {
                    // Harmless no-ops when nothing's open: RenameCancelled
                    // clears a rename that may not be in progress,
                    // DraftCancel/CancelSetup close forms/dialogs that may
                    // already be closed. Cheaper and more robust than
                    // tracking "is anything open" at the App level.
                    Task::batch([
                        self.displays
                            .update(modules::displays::Message::ImportClose)
                            .map(Message::Displays),
                        self.window_rules
                            .update(modules::window_rules::Message::DraftCancel)
                            .map(Message::WindowRules),
                        self.window_rules
                            .update(modules::window_rules::Message::ImportCancel)
                            .map(Message::WindowRules),
                        self.shortcuts
                            .update(modules::shortcuts::Message::DraftCancel)
                            .map(Message::Shortcuts),
                        self.shortcuts
                            .update(modules::shortcuts::Message::ImportCancel)
                            .map(Message::Shortcuts),
                    ])
                }
            }
            Message::RefreshActive => match self.host() {
                None => Task::none(),
                Some(host) => match host {
                Host::Displays => self
                    .displays
                    .update(modules::displays::Message::Refresh)
                    .map(Message::Displays),
                // Window Rules and Shortcuts have no external state to
                // refresh — each is the sole writer of its own TOML, so
                // it's always already current.
                Host::WindowRules => Task::none(),
                Host::Shortcuts => Task::none(),
                Host::Input => Task::none(),
                Host::Network => self
                    .network
                    .update(modules::network::Message::Refresh)
                    .map(Message::Network),
                Host::Bluetooth => self
                    .bluetooth
                    .update(modules::bluetooth::Message::Refresh)
                    .map(Message::Bluetooth),
                Host::Power => {
                    self.power.update(modules::power::Message::Refresh).map(Message::Power)
                }
                Host::Tray => {
                    self.tray.update(modules::tray::Message::Refresh).map(Message::Tray)
                }
                // An app may have been installed, or its file edited by
                // hand, since the page last asked.
                Host::AppKeys => {
                    self.app_keys.update(modules::app_keys::Message::Refresh).map(Message::AppKeys)
                }
                // An application may have been installed since this
                // screen was last looked at.
                Host::DefaultApps => self
                    .default_apps
                    .update(modules::default_apps::Message::Refresh)
                    .map(Message::DefaultApps),
                Host::Appearance => Task::none(),
                Host::Desktop => Task::none(),
                Host::Session => Task::none(),
                Host::System => Task::none(),
                Host::Setup => {
                    self.setup.update(modules::setup::Message::Check).map(Message::Setup)
                }
                },
            },
            Message::Displays(msg) => {
                let opens = modules::displays::opens(&msg);
                let task = self.displays.update(msg).map(Message::Displays);
                let opened = match opens {
                    Some(page) => self.update(Message::Go(Place::Page(page))),
                    None => Task::none(),
                };
                Task::batch([task, opened, self.sync_revert_popup()])
            }
            Message::Input(msg) => {
                let opens = modules::catalog_screen::opens(&msg);
                let task = self.input.update(msg).map(Message::Input);
                match opens {
                    Some(page) => Task::batch([task, self.update(Message::Go(Place::Page(page)))]),
                    None => task,
                }
            }
            Message::Network(msg) => {
                let opens = modules::network::opens(&msg);
                let task = self.network.update(msg).map(Message::Network);
                let opened = match opens {
                    Some(page) => self.update(Message::Go(Place::Page(page))),
                    None => Task::none(),
                };
                let left = self.leave_vanished_subject();
                Task::batch([task, opened, left])
            }
            Message::Bluetooth(msg) => {
                let opens = modules::bluetooth::opens(&msg);
                let task = self.bluetooth.update(msg).map(Message::Bluetooth);
                let opened = match opens {
                    Some(page) => self.update(Message::Go(Place::Page(page))),
                    None => Task::none(),
                };
                let left = self.leave_vanished_subject();
                Task::batch([task, opened, left])
            }
            Message::Power(msg) => self.power.update(msg).map(Message::Power),
            Message::Tray(msg) => self.tray.update(msg).map(Message::Tray),
            Message::AppKeys(msg) => self.app_keys.update(msg).map(Message::AppKeys),
            Message::DefaultApps(msg) => {
                self.default_apps.update(msg).map(Message::DefaultApps)
            }
            Message::Appearance(msg) => self.appearance.update(msg).map(Message::Appearance),
            Message::Desktop(msg) => self.desktop.update(msg).map(Message::Desktop),
            Message::Session(msg) => self.session.update(msg).map(Message::Session),
            Message::System(msg) => self.system.update(msg).map(Message::System),
            Message::Setup(msg) => self.setup_message(msg),
            Message::WindowOpened(id) => {
                if self.main_window.is_none() {
                    self.main_window = Some(id);
                }
                Task::none()
            }
            Message::RevertPopupOpened(id) => {
                self.revert_popup = Some(id);
                // Ask Hyprland to float + pin it; see `pin_revert_popup`.
                Task::perform(pin_revert_popup(), |()| Message::Noop)
            }
            Message::CloseRequested(id) => self.close_requested(id),
            Message::CloseKeep => {
                self.close_asked = false;
                Task::none()
            }
            Message::CloseDiscard => self.close_discarding(),
            Message::WindowClosed(id) => {
                if Some(id) == self.revert_popup {
                    self.revert_popup = None;
                    // Closing the prompt is not an answer. The daemon keeps
                    // its own countdown and still reverts, so the change
                    // can't be silently kept by dismissing the window.
                    return Task::none();
                }
                if Some(id) == self.main_window {
                    // Looking for devices is stopped first, and only then does
                    // the process end: a discovery left running drains the
                    // battery of both ends.
                    let stop = self.bluetooth.update(modules::bluetooth::Message::Viewing(false)).map(Message::Bluetooth);
                    // And a question left open is refused, so the device is
                    // not left waiting on a window that is gone.
                    let refuse = self.bluetooth.update(modules::bluetooth::Message::Shown(false)).map(Message::Bluetooth);
                    return Task::batch([stop, refuse]).chain(iced::exit());
                }
                Task::none()
            }
            Message::ExternalRequest(signal) => {
                if let ipc::Signal::ShowScreen(name) = signal {
                    // Validated once already by the socket server (see
                    // `ipc.rs`'s `handle_line`) against the same
                    // `screen_name_is_known` this resolves through, so
                    // `None` here should not happen in practice — but a
                    // request that somehow named nothing real still just
                    // falls through to "focus only" rather than panicking
                    // or navigating nowhere.
                    if let Some(place) = place_from_cli(&name) {
                        self.place = place;
                        self.sidebar_overlay = false;
                        self.open_tabs();
                        // Going somewhere closes the search, as `Go` does:
                        // results left on screen would hide the place just
                        // asked for.
                        self.search_query.clear();
                    }
                }
                Task::batch([self.sync_viewing(), Task::perform(focus_self(), |()| Message::Noop)])
            }
            Message::ShowConfigNames(on) => {
                self.prefs.show_config_names = on;
                self.prefs_error = prefs::save(&self.prefs).err().map(|e| format!("Couldn't save this: {e}"));
                Task::none()
            }
            Message::DismissSidebarNotice => {
                if self.sidebar_notice == Notice::Shown {
                    self.sidebar_notice = Notice::Dismissed;
                }
                Task::none()
            }
            Message::SearchFromRail => {
                self.expand_sidebar();
                operation::focus(self.search_id.clone())
            }
            Message::CloseSidebar => {
                self.sidebar_overlay = false;
                Task::none()
            }
            Message::WindowResized(id, size) => {
                if Some(id) != self.revert_popup {
                    self.window_width = size.width;
                    // Wide enough to hold the sidebar again: nothing left to
                    // be laid over the page.
                    if size.width >= WIDE {
                        self.sidebar_overlay = false;
                    }
                }
                Task::none()
            }
            // Too narrow to hold the sidebar beside a page: the toggle lays
            // it over the page and takes it away, and the person's own
            // choice is not touched.
            Message::ToggleSidebar if self.window_width < WIDE => {
                self.sidebar_overlay = !self.sidebar_overlay;
                Task::none()
            }
            Message::ToggleSidebar => {
                self.prefs.sidebar_collapsed = !self.prefs.sidebar_collapsed;
                // Collapsed for this session even if it can't be kept.
                self.save_sidebar_choice();
                Task::none()
            }
            Message::Noop => Task::none(),
            Message::AccountRead(account) => {
                self.account = Some(account);
                Task::none()
            }
            Message::ApplySharing => {
                let mut tasks = Vec::new();
                if self.window_rules.hidden_change_count() > 0 {
                    tasks.push(self.window_rules.update(modules::window_rules::Message::ApplyHidden).map(Message::WindowRules));
                }
                if self.desktop.sharing_change_count() > 0 {
                    tasks.push(self.desktop.update(modules::desktop::Message::Commit).map(Message::Desktop));
                }
                if self.system.changes_in(modules::system::ON_SHARING) > 0 {
                    let keys = modules::catalog_screen::Message::ApplyKeys(modules::system::ON_SHARING);
                    tasks.push(self.system.update(keys).map(Message::System));
                }
                Task::batch(tasks)
            }
            Message::DiscardSharing => {
                let _ = self.desktop.update(modules::desktop::Message::DiscardSharing);
                let _ = self.window_rules.update(modules::window_rules::Message::DiscardHidden);
                let keys = modules::catalog_screen::Message::DiscardKeys(modules::system::ON_SHARING);
                self.system.update(keys).map(Message::System)
            }
            Message::ApplyAdvanced => {
                let mut tasks = Vec::new();
                if self.pending_of(Host::System).is_some() {
                    tasks.push(self.system.update(modules::catalog_screen::Message::ApplyDrafts).map(Message::System));
                }
                if self.input.changes_in(&placement::ON_ADVANCED) > 0 {
                    let keys = modules::catalog_screen::Message::ApplyKeys(placement::ON_ADVANCED.as_slice());
                    tasks.push(self.input.update(keys).map(Message::Input));
                }
                Task::batch(tasks)
            }
            Message::DiscardAdvanced => {
                let _ = self.system.update(modules::catalog_screen::Message::DiscardDrafts);
                let keys = modules::catalog_screen::Message::DiscardKeys(placement::ON_ADVANCED.as_slice());
                self.input.update(keys).map(Message::Input)
            }
            Message::WindowRules(msg) => self.window_rules.update(msg).map(Message::WindowRules),
            Message::Shortcuts(msg) => self.shortcuts.update(msg).map(Message::Shortcuts),
        }
    }

    fn view(&self, window: window::Id) -> Element<'_, Message> {
        if Some(window) == self.revert_popup {
            return self.revert_popup_view();
        }
        self.settings_view()
    }

    /// The countdown prompt. Deliberately tiny and self-contained: it may
    /// be the only thing legible on a screen that a bad mode change just
    /// scrambled, so it states what happened, how long is left, and the two
    /// ways out — nothing else.
    fn revert_popup_view(&self) -> Element<'_, Message> {
        let scale = self.font_scale;
        let left = self.displays.revert_seconds_left().unwrap_or(0);
        let total = self.displays.revert_seconds_total().unwrap_or(left);
        // The mockup's 1f: the countdown as a ring beside the question,
        // so how much time is left reads at a glance and not only as a
        // number, then the two ways out on their own row.
        let question = column![
            scaled_text("Keep these display settings?", 16.0, scale)
                .font(iced::Font { weight: iced::font::Weight::Semibold, ..iced::Font::DEFAULT })
                .color(text()),
            scaled_text(revert_sentence(left), density::META_TEXT_BASE, scale).color(text_dim()),
        ]
        .spacing(spacing::XS);
        // What it is asking about, under the question: the daemon's lines,
        // in the mono a config value is shown in.
        let changes = revert_lines(self.displays.revert_changes())
            .into_iter()
            .fold(column![].spacing(2.0), |col, line| {
                col.push(scaled_text(line, density::META_TEXT_BASE, scale).font(hyprforge_ui::theme::mono_font()).color(text_dim()))
            });
        container(
            column![
                row![countdown_ring(left, total, scale.apply(REVERT_RING_BASE)), question]
                    .spacing(spacing::MD)
                    .align_y(iced::Alignment::Center),
                changes,
                row![
                    Space::new().width(Length::Fill),
                    secondary_button("Revert")
                        .on_press(Message::Displays(modules::displays::Message::RevertLayoutNow)),
                    primary_button("Keep changes")
                        .on_press(Message::Displays(modules::displays::Message::KeepLayout)),
                ]
                .spacing(spacing::SM),
            ]
            .spacing(spacing::LG)
            .padding(spacing::LG),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .center(Length::Fill)
        .style(|_theme: &Theme| container::Style {
            background: Some(Background::Color(surface::card())),
            border: iced::Border {
                radius: density::outer_radius().into(),
                width: 1.0,
                color: surface::card_border(),
            },
            ..container::Style::default()
        })
        .into()
    }

    /// What draws the body of the page on screen, if one is: Home and a
    /// group's page are the shell's own and have no module behind them.
    fn screen_of(place: Place) -> Option<Screen> {
        match place {
            Place::Page(page) => body(page).screen(),
            Place::Home | Place::Group(_) => None,
        }
    }

    /// The page's body, if the place is a page.
    fn body_of(place: Place) -> Option<Body> {
        match place {
            Place::Page(page) => Some(body(page)),
            Place::Home | Place::Group(_) => None,
        }
    }

    fn screen(&self) -> Option<Screen> {
        App::screen_of(self.place)
    }

    fn host(&self) -> Option<Host> {
        App::body_of(self.place).and_then(Body::host)
    }

    /// This page's mono subtitle, from its module.
    fn subtitle_for(&self, host: Host) -> Option<String> {
        match host {
            Host::Displays => self.displays.subtitle(),
            Host::WindowRules => self.window_rules.subtitle(),
            Host::Shortcuts => self.shortcuts.subtitle(),
            Host::Input => self.input.subtitle(),
            Host::Network => self.network.subtitle(),
            Host::Bluetooth => self.bluetooth.subtitle(),
            Host::Power => self.power.subtitle(),
            Host::Tray => self.tray.subtitle(),
            Host::AppKeys => self.app_keys.subtitle(),
            Host::DefaultApps => self.default_apps.subtitle(),
            Host::Appearance => self.appearance.subtitle(),
            Host::Desktop => self.desktop.subtitle(),
            Host::Session => self.session.subtitle(),
            Host::System => self.system.subtitle(),
            Host::Setup => self.setup.subtitle(),
        }
    }

    /// The active page's whole-page buttons, mapped into the app's messages.
    fn header_actions(&self, scale: FontScale) -> Option<Element<'_, Message>> {
        // A composed page has no module buttons: its rows are the page, and
        // the module still refreshes itself on a timer.
        if matches!(App::body_of(self.place), Some(Body::Composed(_))) {
            return None;
        }
        match self.host()? {
            Host::Displays => self.displays.header_actions(scale).map(|e| e.map(Message::Displays)),
            Host::WindowRules => {
                self.window_rules.header_actions(scale).map(|e| e.map(Message::WindowRules))
            }
            Host::Shortcuts => self.shortcuts.header_actions(scale).map(|e| e.map(Message::Shortcuts)),
            Host::Input => self.input.header_actions(scale).map(|e| e.map(Message::Input)),
            Host::Network => self.network.header_actions(scale).map(|e| e.map(Message::Network)),
            Host::Bluetooth => self.bluetooth.header_actions(scale).map(|e| e.map(Message::Bluetooth)),
            Host::Power => self.power.header_actions(scale).map(|e| e.map(Message::Power)),
            Host::Tray => self.tray.header_actions(scale).map(|e| e.map(Message::Tray)),
            Host::AppKeys => self.app_keys.header_actions(scale).map(|e| e.map(Message::AppKeys)),
            Host::DefaultApps => {
                self.default_apps.header_actions(scale).map(|e| e.map(Message::DefaultApps))
            }
            Host::Appearance => self.appearance.header_actions(scale).map(|e| e.map(Message::Appearance)),
            Host::Desktop => self.desktop.header_actions(scale).map(|e| e.map(Message::Desktop)),
            Host::Session => self.session.header_actions(scale).map(|e| e.map(Message::Session)),
            Host::System => self.system.header_actions(scale).map(|e| e.map(Message::System)),
            Host::Setup => self.setup.header_actions(scale).map(|e| e.map(Message::Setup)),
        }
    }

    /// The active page's unapplied changes, mapped into the app's messages.
    fn pending(&self) -> Option<Pending<Message>> {
        if self.place == Place::Page(Page::Sharing) {
            return self.sharing_bar();
        }
        if self.place == Place::Page(Page::Advanced) {
            return self.advanced_bar();
        }
        self.pending_of(self.host()?)
    }

    /// Advanced's one bar over its own rows and the input rows it draws
    /// (Focus follows the pointer, and what was More keyboard and mouse
    /// settings' Fine-tuning). System's own bar, preview and all, when
    /// nothing of Keyboard and mouse's waits there.
    fn advanced_bar(&self) -> Option<Pending<Message>> {
        let input = self.input.changes_in(&placement::ON_ADVANCED);
        if input == 0 {
            return self.pending_of(Host::System);
        }
        let own = self.system.own_change_count();
        Some(Pending {
            summary: hyprforge_ui::widgets::pending_label(own + input),
            preview: None,
            apply: Message::ApplyAdvanced,
            discard: Some(Message::DiscardAdvanced),
        })
    }

    /// Sharing's one bar over rows from three modules: Desktop's screen
    /// sharing settings, Window rules' apps hidden when sharing and
    /// Advanced's 8-bit capture. Counted together, applied and discarded
    /// together — each module writing only its own rows on this page, so a
    /// change waiting on Advanced is not applied from here. Desktop's own
    /// bar, preview and all, when it is alone.
    fn sharing_bar(&self) -> Option<Pending<Message>> {
        let own = self.desktop.sharing_change_count();
        let others = self.system.changes_in(modules::system::ON_SHARING) + self.window_rules.hidden_change_count();
        if others == 0 {
            return self.pending_of(Host::Desktop);
        }
        Some(Pending {
            summary: hyprforge_ui::widgets::pending_label(own + others),
            preview: None,
            apply: Message::ApplySharing,
            discard: Some(Message::DiscardSharing),
        })
    }

    /// What the active page has just saved, mapped into the app's messages.
    fn applied(&self) -> Option<Applied<Message>> {
        self.applied_of(self.host()?)
    }

    /// Only the pages that stage say anything: every other module answers
    /// the trait's default, `None`.
    fn applied_of(&self, host: Host) -> Option<Applied<Message>> {
        match host {
            Host::Displays => self.displays.applied().map(|a| a.map(Message::Displays)),
            Host::WindowRules => self.window_rules.applied().map(|a| a.map(Message::WindowRules)),
            Host::Shortcuts => self.shortcuts.applied().map(|a| a.map(Message::Shortcuts)),
            Host::Input => self.input.applied().map(|a| a.map(Message::Input)),
            Host::Network => self.network.applied().map(|a| a.map(Message::Network)),
            Host::Bluetooth => self.bluetooth.applied().map(|a| a.map(Message::Bluetooth)),
            Host::Power => self.power.applied().map(|a| a.map(Message::Power)),
            Host::Tray => self.tray.applied().map(|a| a.map(Message::Tray)),
            Host::AppKeys => self.app_keys.applied().map(|a| a.map(Message::AppKeys)),
            Host::DefaultApps => self.default_apps.applied().map(|a| a.map(Message::DefaultApps)),
            Host::Appearance => self.appearance.applied().map(|a| a.map(Message::Appearance)),
            Host::Desktop => self.desktop.applied().map(|a| a.map(Message::Desktop)),
            Host::Session => self.session.applied().map(|a| a.map(Message::Session)),
            Host::System => self.system.applied().map(|a| a.map(Message::System)),
            Host::Setup => self.setup.applied().map(|a| a.map(Message::Setup)),
        }
    }

    fn pending_of(&self, host: Host) -> Option<Pending<Message>> {
        match host {
            Host::Displays => self.displays.pending().map(|p| p.map(Message::Displays)),
            Host::WindowRules => self.window_rules.pending().map(|p| p.map(Message::WindowRules)),
            Host::Shortcuts => self.shortcuts.pending().map(|p| p.map(Message::Shortcuts)),
            Host::Input => self.input.pending().map(|p| p.map(Message::Input)),
            Host::Network => self.network.pending().map(|p| p.map(Message::Network)),
            Host::Bluetooth => self.bluetooth.pending().map(|p| p.map(Message::Bluetooth)),
            Host::Power => self.power.pending().map(|p| p.map(Message::Power)),
            Host::Tray => self.tray.pending().map(|p| p.map(Message::Tray)),
            Host::AppKeys => self.app_keys.pending().map(|p| p.map(Message::AppKeys)),
            Host::DefaultApps => self.default_apps.pending().map(|p| p.map(Message::DefaultApps)),
            Host::Appearance => self.appearance.pending().map(|p| p.map(Message::Appearance)),
            Host::Desktop => self.desktop.pending().map(|p| p.map(Message::Desktop)),
            Host::Session => self.session.pending().map(|p| p.map(Message::Session)),
            Host::System => self.system.pending().map(|p| p.map(Message::System)),
            Host::Setup => self.setup.pending().map(|p| p.map(Message::Setup)),
        }
    }

    /// A Set up message, with what has to happen around it.
    ///
    /// What only the shell can do: a finished job may have changed a file
    /// another page holds a copy of, and that page is reloaded *before*
    /// anything else runs — its next save writes the whole file from
    /// memory and would drop what setup added (see `modules::setup`'s
    /// module doc). And the first check decides, once,
    /// whether a first launch moves the window here.
    fn setup_message(&mut self, msg: modules::setup::Message) -> Task<Message> {
        let reloads = modules::setup::reloads(&msg);
        let mut tasks = Vec::new();
        if reloads.shortcuts {
            self.shortcuts.reload_store();
        }
        if reloads.window_rules {
            self.window_rules.reload_store();
        }
        if reloads.idle {
            self.desktop.reload_idle();
        }
        if reloads.session {
            self.session.reload_store();
        }
        if reloads.system {
            self.system.reload_store();
        }
        if reloads.default_apps {
            // Already a reload: it re-reads the database off the UI thread.
            tasks.push(
                self.default_apps
                    .update(modules::default_apps::Message::Refresh)
                    .map(Message::DefaultApps),
            );
        }
        tasks.push(self.setup.update(msg).map(Message::Setup));
        Task::batch(tasks)
    }

    /// A page about one thing goes back to the page it was opened from when
    /// the thing is gone — the network in use stopped being in use, the
    /// last saved network was forgotten, or a device stopped being paired.
    /// Only on an *answer*: a read that failed leaves the page where it is.
    fn leave_vanished_subject(&mut self) -> Task<Message> {
        let back_to = match self.place {
            Place::Page(Page::NetworkDetails) if self.network.subject_gone() => Page::Network,
            Place::Page(Page::SavedNetworks) if self.network.saved_gone() => Page::Network,
            Place::Page(Page::BluetoothDevice) if self.bluetooth.subject_gone() => Page::Bluetooth,
            _ => return Task::none(),
        };
        self.place = Place::Page(back_to);
        // Back on the parent: it is the page on screen again, and says so.
        self.sync_viewing()
    }

    /// Tells each module that does something only while its page is open
    /// whether that page is the one on screen: for Power, its health and day
    /// of history are read only while Battery and power is, and at once when
    /// it opens. Called wherever the place changes.
    fn sync_viewing(&mut self) -> Task<Message> {
        let viewing = viewing_messages(self.place);
        Task::batch([
            self.power.update(viewing.power).map(Message::Power),
            self.network.update(viewing.network).map(Message::Network),
            self.bluetooth.update(viewing.bluetooth).map(Message::Bluetooth),
            self.bluetooth.update(viewing.bluetooth_pages).map(Message::Bluetooth),
            self.input.update(viewing.input).map(Message::Input),
            self.session.update(viewing.session).map(Message::Session),
            self.displays.update(viewing.displays).map(Message::Displays),
        ])
    }

    /// Points Appearance, Desktop and Session at the tab the current page is.
    ///
    /// Called wherever the page changes. Their tabs are pages of their
    /// own now, and the module still draws whichever tab it was last
    /// told — so a page that forgot to say which would show its sibling.
    fn open_tabs(&mut self) {
        // Through the modules' own `TabSelected`, which only sets the tab
        // and returns no task — the same message their tab rows sent
        // before the tabs became pages.
        // Sharing is the shell's own page, not an old screen's, but Import
        // (which reads the tab it was told) is still Desktop's.
        // Sharing's "Apps hidden when sharing" dialog belongs to Sharing: anywhere else, it is
        // closed, so it never comes back over a later visit.
        if self.place != Place::Page(Page::Sharing) {
            let _ = self.window_rules.update(modules::window_rules::Message::HideCancel);
        }
        if self.place == Place::Page(Page::Sharing) {
            let _ = self.desktop.update(modules::desktop::Message::TabSelected(modules::desktop::Tab::ScreenSharing));
        }
        // Touchpad gestures is composed, but the bar and the dialog are the Session
        // module's, and it answers for the list it was last told.
        if self.place == Place::Page(Page::TouchpadGestures) {
            let _ = self.session.update(modules::session::Message::TabSelected(modules::session::Tab::Gestures));
        }
        let Some(screen) = self.screen() else { return };
        if let Some(tab) = screen.appearance_tab() {
            let _ = self.appearance.update(modules::appearance::Message::TabSelected(tab));
        }
        if let Some(tab) = screen.desktop_tab() {
            let _ = self.desktop.update(modules::desktop::Message::TabSelected(tab));
        }
        if let Some(tab) = screen.session_tab() {
            let _ = self.session.update(modules::session::Message::TabSelected(tab));
        }
    }

    /// Every setting any page offers the search, tagged with its page.
    fn search_entries(&self) -> Vec<(Page, SearchEntry<Message>)> {
        let tag = |page: Page| move |e: SearchEntry<Message>| (page, e);
        let mut all: Vec<(Page, SearchEntry<Message>)> = Vec::new();
        // Each input setting is found on the page that draws it: the first
        // view's few and the More page's rest are told apart by the tables.
        all.extend(self.input.placed_search_entries().into_iter().map(|(page, e)| {
            let mut e = e.map(Message::Input);
            // On Advanced a row is brought into view as its own are: by
            // narrowing the filter to its key, which narrows these rows too.
            if page == Page::Advanced {
                e.reveal.insert(0, Message::System(modules::catalog_screen::Message::FilterChanged(e.key.to_string())));
            }
            (page, e)
        }));
        // Displays' four rows and the policy, each on the page that draws it.
        all.extend(self.displays.placed_search_entries().into_iter().map(|(page, e)| (page, e.map(Message::Displays))));
        all.extend(
            self.appearance
                .search_entries()
                .into_iter()
                .map(|e| e.map(Message::Appearance))
                .map(tag(Page::WindowsAndTiling)),
        );
        all.extend(
            self.power
                .search_entries()
                .into_iter()
                .map(|e| e.map(Message::Power))
                .map(tag(Page::SleepAndHibernate)),
        );
        all.extend(
            self.power
                .battery_search_entries()
                .into_iter()
                .map(|e| e.map(Message::Power))
                .map(tag(Page::BatteryAndPower)),
        );
        all.extend(
            self.network
                .search_entries()
                .into_iter()
                .map(|e| e.map(Message::Network))
                .map(tag(Page::Network)),
        );
        all.extend(
            self.bluetooth
                .search_entries()
                .into_iter()
                .map(|e| e.map(Message::Bluetooth))
                .map(tag(Page::Bluetooth)),
        );
        all.extend(
            self.desktop
                .sharing_search_entries()
                .into_iter()
                .map(|e| e.map(Message::Desktop))
                .map(tag(Page::Sharing)),
        );
        all.extend(
            self.session
                .gesture_search_entries(&self.input.plugged)
                .into_iter()
                .map(|e| e.map(Message::Session))
                .map(tag(Page::TouchpadGestures)),
        );
        all.extend(
            self.system.search_entries().into_iter().map(|e| e.map(Message::System)).map(tag(Page::Advanced)),
        );
        // Advanced's keys drawn on Sharing are found there.
        all.extend(
            self.system
                .entries_for(
                    hyprforge_system::catalog::CATALOG.settings.iter().filter(|s| modules::system::ON_SHARING.contains(&s.key)),
                    |_| Vec::new(),
                )
                .into_iter()
                .map(|e| e.map(Message::System))
                .map(tag(Page::Sharing)),
        );
        all.extend(
            self.setup.search_entries().into_iter().map(|e| e.map(Message::Setup)).map(tag(Page::SetUp)),
        );
        all
    }

    /// Whether the search field holds anything: the pane shows results
    /// then, in place of the place.
    fn searching(&self) -> bool {
        !self.search_query.trim().is_empty()
    }

    /// What the current query finds.
    fn results(&self) -> Results {
        let query = &self.search_query;
        let entries = self.search_entries();
        let mut settings: Vec<(Page, SearchEntry<Message>)> =
            search::best(query, entries.iter(), |(_, e)| e.label, RESULT_ROWS).into_iter().cloned().collect();
        let mut keys: Vec<(Page, SearchEntry<Message>)> =
            search::best(query, entries.iter(), |(_, e)| e.key, RESULT_ROWS).into_iter().cloned().collect();
        // A config name still finds its setting with names hidden —
        // someone pasting `gaps_in` from a guide should land on "Gaps
        // between windows" — but as the setting, by its name, not as a
        // key = value line.
        if !self.prefs.show_config_names {
            for found in keys.drain(..) {
                if settings.len() < RESULT_ROWS && !settings.iter().any(|(_, e)| e.key == found.1.key) {
                    settings.push(found);
                }
            }
        }
        // With names shown a setting found by its label is already a row;
        // listing it again as a key would draw it twice.
        keys.retain(|(_, k)| !settings.iter().any(|(_, e)| e.key == k.key));
        // A page about one thing is not a result either: it has no name to
        // search for until someone has opened it from its row.
        let findable: Vec<Page> = Page::ALL.iter().copied().filter(|p| !p.has_subject()).collect();
        Results { pages: places::find(query, &findable), settings, keys }
    }

    /// The results, as link rows: pages first, then settings, then (with
    /// config names shown) the settings found by their key. Each names
    /// where it lives as a breadcrumb that is only text, says what it is
    /// now on the right, and opens on a click or Enter.
    fn results_view(&self, scale: FontScale) -> Element<'_, Message> {
        let results = self.results();
        let names = self.prefs.show_config_names;
        let mut rows: Vec<Element<'_, Message>> = Vec::new();
        for page in results.pages {
            rows.push(
                LinkRow::new(self.place_title_of(Place::Page(page)), Message::Go(Place::Page(page)), scale)
                    .hint(breadcrumb_trail(plain_crumbs(result_places(page, false), |p| self.place_title_of(p)), scale))
                    // The first row is the one Enter opens: held as if hovered.
                    .selected(rows.is_empty())
                    .into(),
            );
        }
        for (page, entry) in results.settings.into_iter().chain(results.keys) {
            let mut hint: Element<'_, Message> = breadcrumb_trail(plain_crumbs(result_places(page, true), |p| self.place_title_of(p)), scale);
            // A setting with no config key (Keep awake is logind's, not
            // Hyprland's) has no line to show.
            if names && !entry.key.is_empty() {
                // The stored literal is config: said only while config
                // names are shown, as the mono line it is everywhere.
                let line = match &entry.value {
                    Some(v) => format!("{} = {v}", entry.key),
                    None => format!("{} (not set here)", entry.key),
                };
                hint = column![hint, config_line(line, scale)].into();
            }
            let mut row = LinkRow::new(entry.label, Message::Reveal(page, entry.reveal), scale)
                .hint(hint)
                .selected(rows.is_empty());
            if let Some(shown) = entry.shown {
                row = row.value(shown);
            }
            rows.push(row.into());
        }
        if rows.is_empty() {
            return setting_list([SettingRow::new(nothing_matches(&self.search_query), scale).into()]).into();
        }
        setting_list(rows).into()
    }

    /// Which sidebar row is selected: the one holding what is on screen,
    /// and none at all while results are.
    fn sidebar_selection(&self) -> Option<SidebarRow> {
        (!self.searching()).then(|| self.place.sidebar_selection())
    }

    /// How the sidebar is drawn now.
    fn shape(&self) -> Shape {
        sidebar_shape(self.window_width, self.prefs.sidebar_collapsed)
    }

    /// How far in from the window's left the content pane starts: beside the
    /// sidebar or the rail, or at the edge when the sidebar is not beside it.
    fn pane_left(&self) -> f32 {
        match self.shape() {
            Shape::Full => SIDEBAR_WIDTH,
            Shape::Rail => hyprforge_ui::widgets::NAV_RAIL_WIDTH,
            Shape::Hidden => 0.0,
        }
    }

    /// Whether a dialog is open. Cheap — it is read by every key press —
    /// so it asks each module's own flag and builds nothing.
    ///
    /// Only the module whose page is on screen is asked: a dialog belongs to
    /// the page it opened on, and a page the person has left has none.
    fn dialog_open(&self) -> bool {
        // The question about closing is over every page, and over a page's own
        // dialog if one is open.
        if self.close_asked {
            return true;
        }
        let Place::Page(page) = self.place else { return false };
        #[cfg(test)]
        if self.stub_dialog.open && self.stub_dialog.page == Some(page) {
            return true;
        }
        // Network and Bluetooth open dialogs. Leaving Network drops what was
        // typed (`Viewing(false)`), so its dialog never survives onto a
        // sub-page; Bluetooth's is drawn over its list and a device's page
        // alike, and refused the moment neither is on screen (`Shown`).
        match page {
            Page::Network => self.network.dialog_open(),
            Page::Bluetooth | Page::BluetoothDevice => self.bluetooth.dialog_open(),
            Page::KeyboardAndMouse | Page::MoreKeyboardAndMouse => self.input.dialog_open(),
            // A gesture's dialog: Add a gesture, or a gesture's own.
            Page::TouchpadGestures => self.session.dialog_open(),
            // A saved layout's dialog: Rename, and Forget at its foot.
            Page::SavedLayouts => self.displays.dialog_open(),
            // The apps hidden when sharing.
            Page::Sharing => self.window_rules.hide_dialog_open(),
            _ => false,
        }
    }

    /// The open dialog, drawn for this window, with what its keys send.
    ///
    /// Asks **only the module whose page is open**, through that module's
    /// own `dialog` — a module with no dialog has no method, and the match
    /// names every body so a page added later cannot forget the question.
    fn open_dialog(&self) -> Option<dialog::Opened<'_>> {
        let scale = self.font_scale;
        let pane = (self.window_width - self.pane_left()).max(0.0);
        if self.close_asked {
            return Some(self.close_dialog(pane, scale));
        }
        let Place::Page(page) = self.place else { return None };
        let from_module: Option<dialog::Opened<'_>> = match body(page) {
            Body::NotBuilt => None,
            Body::Composed(Composed::SleepAndHibernate | Composed::BatteryAndPower) => None,
            Body::Composed(Composed::NetworkDetails | Composed::SavedNetworks) => None,
            // The apps hidden when sharing: a list and a picker, so a card.
            Body::Composed(Composed::Sharing) => {
                self.window_rules.hide_dialog(scale).map(|open| open.into_shell(pane, scale, Message::WindowRules))
            }
            // Add a layout is a picker: more than a switch or a dropdown, so a card
            // over the page. Only More keyboard and mouse settings opens it, and
            // leaving the pages drops it.
            Body::Composed(Composed::KeyboardAndMouse | Composed::MoreKeyboardAndMouse) => self
                .input
                .dialog(scale, self.prefs.show_config_names)
                .map(|open| open.into_shell(pane, scale, Message::Input)),
            // Adding or editing a gesture is more than a switch or a dropdown: a
            // card over the page, whose verb puts it in the page's draft.
            Body::Composed(Composed::TouchpadGestures) => self
                .session
                .dialog(scale, self.prefs.show_config_names)
                .map(|open| open.into_shell(pane, scale, Message::Session)),
            // A saved layout's own card: Name, and Forget at the foot's left.
            Body::Composed(Composed::SavedLayouts) => self
                .displays
                .dialog(scale, self.prefs.show_config_names)
                .map(|open| open.into_shell(pane, scale, Message::Displays)),
            Body::Composed(Composed::Displays) => None,
            Body::Composed(Composed::Network) => self
                .network
                .dialog(scale, self.prefs.show_config_names)
                .map(|open| open.into_shell(pane, scale, Message::Network)),
            Body::Composed(Composed::Bluetooth | Composed::BluetoothDevice) => self
                .bluetooth
                .dialog(scale, self.prefs.show_config_names)
                .map(|open| open.into_shell(pane, scale, Message::Bluetooth)),
            Body::Old(screen) => match screen.host() {
                Host::Displays
                | Host::WindowRules
                | Host::Shortcuts
                | Host::Input
                | Host::Network
                | Host::Bluetooth
                | Host::Power
                | Host::Tray
                | Host::AppKeys
                | Host::Appearance
                | Host::Desktop
                | Host::DefaultApps
                | Host::Session
                | Host::System
                | Host::Setup => None,
            },
        };
        #[cfg(test)]
        if from_module.is_none() && self.stub_dialog.page == Some(page) {
            return self.stub_dialog.dialog(scale).map(|open| open.into_shell(pane, scale, Message::Stub));
        }
        from_module
    }

    /// Every page with changes waiting, in the order the sidebar lists them.
    ///
    /// A sub-page that shares its parent's draft is not named beside it: one
    /// draft is one thing waiting, and "Keyboard and mouse and More keyboard
    /// and mouse settings have changes" says it twice.
    fn waiting_pages(&self) -> Vec<Page> {
        let waiting: Vec<Page> = Page::ALL.iter().copied().filter(|p| self.has_pending(*p)).collect();
        waiting
            .iter()
            .copied()
            .filter(|p| !(shares_its_parents_draft(*p) && matches!(p.parent(), crate::places::Parent::Page(parent) if waiting.contains(&parent))))
            .collect()
    }

    /// The main window was asked to close. With nothing waiting it closes, as
    /// it always did. With changes waiting it asks first — and there is no
    /// "Apply all and close": an Apply can be refused, and the refusal is read
    /// on its page, which closing at once would take away.
    fn close_requested(&mut self, id: window::Id) -> Task<Message> {
        // Only the main window asks. (The revert prompt keeps the default and
        // closes without a request.)
        if self.main_window.is_some() && Some(id) != self.main_window {
            return Task::none();
        }
        if self.close_asked {
            // Asked a second time with the question still up: the compositor
            // repeating itself, the title-bar button pressed again, a session
            // ending. The person has asked twice, and a window that refuses to
            // close for as long as drafts exist is worse than losing them.
            self.close_discarding()
        } else if close_needs_asking(&self.waiting_pages()) {
            self.close_asked = true;
            Task::none()
        } else {
            window::close(id)
        }
    }

    /// The window closes and what was waiting goes with it.
    fn close_discarding(&mut self) -> Task<Message> {
        self.close_asked = false;
        match self.main_window {
            // The window's own close event ends the process, after the
            // clean-up in `WindowClosed`.
            Some(id) => window::close(id),
            None => iced::exit(),
        }
    }

    /// The question closing asks while pages have changes waiting.
    ///
    /// The safe answer is the prominent one: "Keep editing" is the dialog's
    /// own Cancel, and Enter, Escape and the dim layer all keep. "Discard and
    /// close" is the foot's left-hand Remove, where it is never where a
    /// habitual Enter or the verb's usual place leads.
    fn close_dialog(&self, pane: f32, scale: FontScale) -> dialog::Opened<'_> {
        let titles: Vec<&str> = self.waiting_pages().into_iter().map(Page::title).collect();
        let card = hyprforge_ui::widgets::FormDialog::new("Close without applying?", Message::CloseKeep)
            .body(scaled_text(close_sentence(&titles), density::ROW_TEXT_BASE, scale).color(text()))
            .without_verb()
            .remove("Discard and close", Message::CloseDiscard)
            .cancel_label("Keep editing");
        dialog::Opened {
            card: card.view(pane, scale),
            dismiss: Message::CloseKeep,
            escape: Message::CloseKeep,
            confirm: Some(Message::CloseKeep),
        }
    }

    /// Brings the sidebar, which has the search field, into reach: beside
    /// the page where the window holds it, over the page where it does not.
    fn expand_sidebar(&mut self) {
        if self.window_width < WIDE {
            self.sidebar_overlay = true;
        } else if self.prefs.sidebar_collapsed {
            self.prefs.sidebar_collapsed = false;
            self.save_sidebar_choice();
        }
    }

    /// Saves the preferences after the sidebar was collapsed or expanded.
    /// The choice has already taken effect for this session either way.
    ///
    /// A save that fails is told to the person in a band at the foot of the
    /// pane, on every place, with a plain sentence that names no file path
    /// (`SIDEBAR_NOT_SAVED`): the person toggling the sidebar is not on the
    /// Advanced page, where the other switch's error sits beside its
    /// control. Once, not on every click: a failure while it is shown or
    /// dismissed changes nothing, and a save that works forgets both.
    fn save_sidebar_choice(&mut self) {
        match prefs::save(&self.prefs) {
            Ok(()) => self.sidebar_notice = Notice::None,
            Err(e) => {
                tracing::warn!(error = %e, "couldn't save whether the sidebar is collapsed");
                if self.sidebar_notice == Notice::None {
                    self.sidebar_notice = Notice::Shown;
                }
            }
        }
    }

    /// What `place` is called: its own title, except that Battery and power
    /// is "Power mode" on a machine with no battery — as its row is on Home
    /// and on the group's page. Every place that names a page goes through
    /// this: the heading, the crumbs, search results and a result's trail.
    fn place_title_of(&self, place: Place) -> String {
        use crate::states::Reading;
        match place {
            Place::Page(Page::BatteryAndPower) if matches!(self.power.battery_reading(), Reading::Ready(None)) => {
                "Power mode".to_string()
            }
            // A page about one network is called by it.
            Place::Page(Page::NetworkDetails) => {
                self.network.connected_name().unwrap_or_else(|| Page::NetworkDetails.title().to_string())
            }
            // A page about one device is called by it.
            Place::Page(Page::BluetoothDevice) => {
                self.bluetooth.subject_name().unwrap_or_else(|| Page::BluetoothDevice.title().to_string())
            }
            place => place.title().to_string(),
        }
    }

    /// The main window: a sidebar of Home and seven groups, and a pane
    /// holding one place — Home, a group's page, or a page — under its
    /// breadcrumb and title. The pane is one scroll area; the Apply bar is
    /// pinned under it.
    fn settings_view(&self) -> Element<'_, Message> {
        let scale = self.font_scale;

        let bar = bar_for(self.pending(), self.applied());
        let shape = self.shape();

        // Results replace the place while the search field has text: the
        // place is untouched underneath, so Escape puts it back.
        let searching = self.searching();
        // The crumb line is there on every place, empty on Home and on a
        // group's page (and on results), so a title sits at the same
        // height on all of them.
        let crumbs: Vec<Crumb<Message>> = if searching {
            Vec::new()
        } else {
            self.place
                .crumbs()
                .into_iter()
                .map(|above| Crumb { label: self.place_title_of(above), on_press: Some(Message::Go(above)) })
                .collect()
        };
        let title = if searching { results_title(&self.search_query) } else { self.place_title_of(self.place) };
        let mut title_row = row![page_heading(crumbs, title, scale)].align_y(iced::Alignment::End);
        // Whatever acts on the whole page — Refresh, Scan — ends on the
        // column's right edge, level with the title.
        if let Some(actions) = self.header_actions(scale).filter(|_| !searching) {
            title_row = title_row.push(Space::new().width(Length::Fill)).push(actions);
        }
        let mut top = column![title_row].spacing(spacing::XS).width(Length::Fill);
        // The program a page talks to is for someone who asked to see
        // config names, as one dim mono line under the title.
        if let Some(names) = self.program_line().filter(|_| !searching) {
            top = top.push(container(config_line(names, scale)).padding(iced::Padding {
                left: density::row_gutter(scale),
                ..iced::Padding::ZERO
            }));
        }

        let content: Element<'_, Message> = match self.place {
            _ if searching => self.results_view(scale),
            Place::Home => self.home_view(scale),
            Place::Group(group) => self.group_view(group, scale),
            Place::Page(page) => self.page_view(page, scale),
        };

        // The scrollable has to be the *outermost* of these, so its
        // scrollbar tracks the edge of the content pane. Nesting it inside
        // the centring containers instead pins the bar to the right edge
        // of the centred column, which on a wide window reads as a
        // scrollbar floating in the middle of the screen.
        //
        // And it is the only one. Five pages used to wrap themselves in a
        // scrollable of their own inside this one, so a long page scrolled
        // twice, with two scrollbars, depending on where the pointer was.
        let body = iced::widget::scrollable(centred(
            column![top, Space::new().height(Length::Fixed(scale.apply(24.0))), content].width(Length::Fill).into(),
            scale,
        ))
        .id(self.scroll_id.clone())
        .width(Length::Fill)
        .height(Length::Fill);

        let mut page = column![body].width(Length::Fill);
        // Pinned under the scroll area rather than inside it: changes
        // waiting to be written are the one thing on a page that must
        // never be scrolled out of sight.
        // The sidebar choice that could not be kept, directly above the
        // Apply bar when there is one: two bands, neither hiding the other.
        if self.sidebar_notice == Notice::Shown {
            page = page.push(notice_band(scale));
        }
        // A device asking to pair or connect while no Bluetooth page is open
        // (`conn-request-elsewhere`): said here, wherever the person is, with
        // one button that goes to where it is answered. One band, whatever
        // replaces what.
        if let Some(sentence) = self.bluetooth.held_question() {
            page = page.push(foot_band(sentence, "Show", Message::Bluetooth(modules::bluetooth::Message::ShowPairing), scale));
        }
        match bar {
            Bar::Pending(p) => {
                page = page.push(inset_bar(pending_bar(p.summary, p.preview, p.discard, p.apply, scale), scale));
            }
            // After an Apply, while Undo is on offer: the same frame, so the
            // two read as one bar changing state.
            Bar::Undo(a) => {
                page = page.push(inset_bar(undo_bar(a.summary, a.undo, a.why_not, scale), scale));
            }
            Bar::Nothing => {}
        }

        // The sidebar's shape is the window's: beside the page as the full
        // sidebar or the rail, or not there at all, with its toggle at the
        // left of the crumb line. Whatever is not beside the page can be
        // laid over it, opaque, by the toggle (or the magnifier, or typing).
        let page: Element<'_, Message> = if shape == Shape::Hidden {
            // The dot has nowhere else to be: the sidebar that carries it
            // is away, so it hangs on the toggle that brings it back.
            let mut toggle: Element<'_, Message> =
                hyprforge_ui::widgets::sidebar_toggle(self.sidebar_overlay, Message::ToggleSidebar, scale);
            if !self.waiting_groups().is_empty() {
                toggle = iced::widget::stack![
                    toggle,
                    container(status_dot(Tint::Warning, scale)).align_right(Length::Fill).align_top(Length::Fill),
                ]
                .into();
            }
            // Over the page's top-left corner, left of where the crumb line
            // starts (the column is padded 32 and its crumbs one gutter
            // more), so it takes no height from the page.
            let corner = container(toggle).padding(iced::Padding { top: 8.0, left: 4.0, ..iced::Padding::ZERO });
            iced::widget::stack![page, corner].width(Length::Fill).into()
        } else {
            page.into()
        };
        let beside: Element<'_, Message> = match shape {
            Shape::Full => row![self.sidebar(scale, false), page].height(Length::Fill).into(),
            Shape::Rail => row![self.sidebar(scale, true), page].height(Length::Fill).into(),
            Shape::Hidden => page,
        };
        let layers: Element<'_, Message> = if self.sidebar_overlay && shape != Shape::Full {
            // Three layers: the page; the dim — the theme's own scrim, over
            // all of it, which closes the sidebar when pressed and keeps the
            // pointer from the page (hover and scroll too, not only
            // presses); and the sidebar, which keeps the pointer over its
            // whole box, blank space included. Without them a click on the
            // empty part of the sidebar fell through to whatever the page
            // had under it. The scrim's own content is nothing: the
            // sidebar is not centred, so it is its own layer.
            let dim = hyprforge_ui::widgets::scrim(Space::new(), Some(Message::CloseSidebar));
            iced::widget::stack![beside, dim, iced::widget::opaque(self.sidebar(scale, false))].into()
        } else {
            beside
        };
        let window: Element<'_, Message> = container(layers)
            .style(|_theme: &Theme| container::Style {
                background: Some(Background::Color(surface::root())),
                ..container::Style::default()
            })
            .into();
        // Always through `dialog_host`, open or not: the window is the first
        // layer of one stack either way, so opening a dialog does not reset
        // the page's scroll offsets and field state.
        let open = self.open_dialog().map(|open| (open.card, open.dismiss));
        hyprforge_ui::widgets::dialog_host(window, open, self.pane_left())
    }

    /// The program a page talks to, under its title — only while **Show
    /// config names** is on. Plain words are the rule otherwise: a page
    /// is not headed by the name of a daemon.
    fn program_line(&self) -> Option<String> {
        if !self.prefs.show_config_names || matches!(App::body_of(self.place), Some(Body::Composed(_))) {
            return None;
        }
        self.subtitle_for(self.host()?)
    }

    /// Whether `page` has changes not applied, for its dot. Per page where
    /// a module's drafts say which page they belong to (the four Session
    /// lists, the four Desktop pages, the Hyprland settings on Windows and
    /// tiling), and the module's own say otherwise.
    fn has_pending(&self, page: Page) -> bool {
        let screen = match body(page) {
            Body::Old(screen) => screen,
            // Nothing on it to change.
            Body::NotBuilt => return false,
            // Each composed page says which module's drafts it shows, by
            // name: asking its host would hand a page the drafts of a
            // sibling that shares the module (a Sharing page would
            // show the dot for a Wallpaper draft).
            Body::Composed(Composed::SleepAndHibernate | Composed::BatteryAndPower) => {
                return self.power.pending().is_some();
            }
            // Joining and every verb act at once: nothing here waits.
            Body::Composed(Composed::Network | Composed::NetworkDetails | Composed::SavedNetworks) => {
                return self.network.pending().is_some();
            }
            Body::Composed(Composed::Bluetooth | Composed::BluetoothDevice) => {
                return self.bluetooth.pending().is_some();
            }
            // Sharing's own drafts, by field: Desktop holds the Wallpaper and
            // Night light drafts in the same map, and they are not these.
            Body::Composed(Composed::Sharing) => {
                return self.desktop.sharing_pending()
                    || self.system.changes_in(modules::system::ON_SHARING) > 0
                    || self.window_rules.hidden_change_count() > 0;
            }
            // One draft under both pages, one Apply for both: a change on
            // either lights both (the first page's link to the second says
            // so too).
            Body::Composed(Composed::KeyboardAndMouse | Composed::MoreKeyboardAndMouse) => {
                return self.input.pending().is_some();
            }
            // Its own draft, apart from Startup's and the others' typed fields.
            Body::Composed(Composed::TouchpadGestures) => {
                return self.session.has_pending(modules::session::Tab::Gestures);
            }
            // One draft of the layout in use under both pages, one Apply: the
            // policy on Saved layouts is edited with the rest of it.
            Body::Composed(Composed::Displays | Composed::SavedLayouts) => return self.displays.has_pending(),
        };
        // Advanced draws Keyboard and mouse's long tail among its own rows.
        if page == Page::Advanced && self.input.changes_in(&placement::ON_ADVANCED) > 0 {
            return true;
        }
        if let Some(tab) = screen.session_tab() {
            return self.session.has_pending(tab);
        }
        if let Some(tab) = screen.desktop_tab() {
            return self.desktop.has_pending(tab);
        }
        match screen {
            Screen::WindowsWorkspaces => self.appearance.has_pending_drafts(),
            Screen::Appearance | Screen::Animations => false,
            other => self.pending_of(other.host()).is_some(),
        }
    }

    /// The groups holding a page with changes not applied.
    fn waiting_groups(&self) -> Vec<Group> {
        let mut groups = Vec::new();
        for page in Page::ALL.iter().filter(|p| self.has_pending(**p)) {
            if !groups.contains(&page.group()) {
                groups.push(page.group());
            }
        }
        groups
    }

    /// Whether the settings file behind `page` exists and would not parse.
    fn page_unreadable(&self, page: Page) -> bool {
        let screen = match body(page) {
            Body::Old(screen) => screen,
            // Reads nothing.
            Body::NotBuilt => return false,
            // The two Power pages read no settings file of their own: the
            // services they ask answering badly is `Silent`, not
            // "unreadable". Each composed page decides for itself, so one
            // that does read a file cannot be missed by falling through.
            Body::Composed(Composed::SleepAndHibernate | Composed::BatteryAndPower) => return false,
            // NetworkManager is asked, not read from a file.
            Body::Composed(Composed::Network | Composed::NetworkDetails | Composed::SavedNetworks) => return false,
            // BlueZ is asked, not read from a file.
            Body::Composed(Composed::Bluetooth | Composed::BluetoothDevice) => return false,
            // The file Sharing reads is `screen-sharing.toml`: when it will
            // not parse, the page says so and the group page and Home say so
            // too. Left to the generic arm below this was `false` for every
            // composed page, and Sharing went quiet about it.
            Body::Composed(Composed::Sharing) => {
                return self.desktop.unreadable_in(modules::desktop::Tab::ScreenSharing);
            }
            // `input.toml`, which both pages read: when it will not parse
            // each is one row saying so, and the group page and Home say so.
            Body::Composed(Composed::KeyboardAndMouse | Composed::MoreKeyboardAndMouse) => {
                return self.input.store_unreadable.is_some();
            }
            // `session.toml`, which holds the gestures with the other three lists.
            Body::Composed(Composed::TouchpadGestures) => {
                return self.session.unreadable_in(modules::session::Tab::Gestures);
            }
            // displayd is asked, not read from a file of this app's: a store
            // that answers badly is `Unreadable` on the page, not a file here.
            Body::Composed(Composed::Displays | Composed::SavedLayouts) => return false,
        };
        if let Some(tab) = screen.desktop_tab() {
            return self.desktop.unreadable_in(tab);
        }
        match screen.host() {
            Host::Appearance => self.appearance.settings_unreadable(),
            Host::System => self.system.store_unreadable.is_some(),
            Host::Session => self.session.settings_unreadable(),
            Host::WindowRules => self.window_rules.settings_unreadable(),
            Host::Shortcuts => self.shortcuts.settings_unreadable(),
            _ => false,
        }
    }

    /// Everything Home and the group pages say, read from what the modules
    /// already hold. Asks nothing and starts nothing.
    fn facts(&self) -> Facts {
        let mut facts = Facts {
            steps_left: self.setup.steps_left_count(),
            network: self.network.reading(),
            bluetooth: self.bluetooth.reading(),
            screens: self.displays.reading(),
            battery: self.power.battery_reading(),
            profiles: self.power.profile_reading(),
            keep_awake: self.power.keep_awake_held(),
            color_scheme: self.appearance.color_scheme().map(str::to_string),
            wallpaper: self.desktop.wallpaper_kind(),
            shortcuts: self.shortcuts.shortcut_count(),
            default_browser: self.default_apps.default_browser(),
            keyboard_layouts: self.input.keyboard_layout_names(),
            unreadable: Page::ALL.iter().copied().filter(|p| self.page_unreadable(*p)).collect(),
            waiting: Page::ALL.iter().copied().filter(|p| self.has_pending(*p)).collect(),
            settled: false,
        };
        facts.settled = facts.answered() || self.started.elapsed() >= HOME_SETTLES_BY;
        facts
    }

    /// The rows of Home.
    fn home_rows(&self) -> Vec<Row> {
        states::home_rows(&self.facts())
    }

    /// A row of Home or of a group's page: mark, name, what it says and a
    /// chevron; the dot in the gutter while its page has changes waiting.
    fn state_row(&self, row: Row, scale: FontScale) -> Element<'_, Message> {
        let mut link = LinkRow::new(row.label, Message::Go(Place::Page(row.opens)), scale)
            .mark(places::sign_view(row.sign, scale.apply(ROW_MARK_BASE), text()))
            .waiting(row.waiting);
        if let Some(state) = row.state {
            link = link.value(state.text);
            if state.tone == Tone::Warning {
                link = link.value_tone(Tint::Warning);
            }
        }
        link.into()
    }

    /// Home: a link to each place most people come for, and nothing else —
    /// no switch, no slider, no button. A row opens the page itself, and
    /// says what that page is now.
    ///
    /// Nothing is drawn until the services that decide which rows exist
    /// have answered (see [`states::home_rows`]): a row that arrived late
    /// would push every row below it down under the pointer.
    fn home_view(&self, scale: FontScale) -> Element<'_, Message> {
        let rows = self.home_rows().into_iter().map(|row| self.state_row(row, scale));
        let system: Vec<Element<'_, Message>> =
            states::general_system_rows(&self.facts()).into_iter().map(|row| self.state_row(row, scale)).collect();
        if system.is_empty() {
            return setting_list(rows).into();
        }
        // Two lists with the gap between them a page's sections have: the
        // everyday places, then the computer itself.
        column![setting_list(rows), setting_list(system)].spacing(scale.apply(24.0)).into()
    }

    /// A group's page: its pages as link rows, each saying what it is now.
    /// Sub-pages are not here — their own page links them.
    fn group_view(&self, group: Group, scale: FontScale) -> Element<'_, Message> {
        let facts = self.facts();
        let rows = states::group_rows(&facts, &group.pages()).into_iter().map(|row| self.state_row(row, scale));
        let list: Element<'_, Message> = setting_list(rows).into();
        match group {
            // The owner's call, 2026-12-14: what is connected now, above the
            // pages, in one card.
            Group::Connections => column![self.connections_overview(scale), list].spacing(scale.apply(24.0)).into(),
            _ => list,
        }
    }

    /// Connections' overview: one card. At its top the connection that
    /// carries this computer to the internet — its name large, whether the
    /// internet is reachable under it (NetworkManager's own check), its band,
    /// link speed and signal at the right, and how much it has moved since it
    /// came up. Under a hairline, everything else connected: other wired
    /// ports with their speed, and each Bluetooth device as what it is, with
    /// its battery. Facts only where they are known; nothing is guessed.
    fn connections_overview(&self, scale: FontScale) -> Element<'_, Message> {
        use crate::modules::network::NetworkOverview;
        use hyprforge_network::Connectivity;
        use hyprforge_ui::glyph::{self, Mark};
        let network: NetworkOverview = self.network.overview();
        let dim_line = |words: String, base: f32| scaled_text(words, base, scale).color(text_dim());

        // The headline: Wi-Fi if it is joined, else the first wired port.
        let wired_first = network.wifi.is_none() && !network.wired.is_empty();
        let (sign, name, facts, bars, traffic) = match (&network.wifi, network.wired.first()) {
            (Some(wifi), _) => {
                let facts = [wifi.band.map(str::to_string), wifi.mbps.map(link_speed)].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                (Sign::Mark(Mark::Wifi), wifi.name.clone(), facts, wifi.strength, wifi.traffic)
            }
            (None, Some(wired)) => (Page::Network.sign(), wired.name.clone(), wired.mbps.map(link_speed).unwrap_or_default(), None, wired.traffic),
            (None, None) => (Sign::Mark(Mark::Wifi), "Not connected".to_string(), String::new(), None, None),
        };
        let connected = network.wifi.is_some() || !network.wired.is_empty();
        let (status, warn) = match network.internet {
            Some(Connectivity::Full) if connected => (Some("Connected to the internet"), false),
            Some(Connectivity::Limited) if connected => (Some("Connected, no internet"), true),
            Some(Connectivity::Portal) if connected => (Some("Sign in to this network"), true),
            Some(Connectivity::None) | Some(Connectivity::Limited) | Some(Connectivity::Portal) => (Some("No internet"), true),
            _ => (None, false),
        };
        let mut words = column![scaled_text(name, 20.0, scale)
            .font(iced::Font { weight: iced::font::Weight::Semibold, ..iced::Font::DEFAULT })
            .color(text())]
        .spacing(scale.apply(2.0));
        if let Some(status) = status {
            let color = if warn { hyprforge_ui::theme::warning() } else { text_dim() };
            words = words.push(scaled_text(status, density::VALUE_TEXT_BASE, scale).color(color));
        }
        let mut right = column![].spacing(scale.apply(4.0)).align_x(iced::Alignment::End);
        let mut top = row![].spacing(scale.apply(12.0)).align_y(iced::Alignment::Center);
        if !facts.is_empty() {
            top = top.push(dim_line(facts, density::VALUE_TEXT_BASE));
        }
        if let Some(strength) = bars {
            top = top.push(glyph::signal(strength, scale.apply(16.0), text(), text_dim()));
        }
        right = right.push(top);
        if let Some((down, up)) = traffic {
            right = right.push(dim_line(format!("{} down · {} up since startup", byte_size(down), byte_size(up)), density::META_TEXT_BASE));
        }
        let headline = row![
            container(places::sign_view(sign, scale.apply(28.0), text())).center(Length::Fixed(scale.apply(40.0))),
            words.width(Length::Fill),
            right,
        ]
        .spacing(scale.apply(16.0))
        .align_y(iced::Alignment::Center);

        // Everything else connected, a line each.
        let line = |sign: Sign, name: String, value: Option<String>, trailing: Option<Element<'static, Message>>| -> Element<'_, Message> {
            let mut end = row![].spacing(scale.apply(12.0)).align_y(iced::Alignment::Center);
            if let Some(value) = value {
                end = end.push(dim_line(value, density::VALUE_TEXT_BASE));
            }
            if let Some(trailing) = trailing {
                end = end.push(trailing);
            }
            let start = row![
                container(places::sign_view(sign, scale.apply(ROW_MARK_BASE), text())).center(Length::Fixed(scale.apply(40.0))),
                hyprforge_ui::widgets::clamped_text(name, 1).size(scale.apply(density::ROW_TEXT_BASE)).color(text()),
            ]
            .spacing(scale.apply(16.0))
            .align_y(iced::Alignment::Center)
            .width(Length::Fill);
            container(row![start, end].align_y(iced::Alignment::Center)).center_y(Length::Fixed(scale.apply(44.0))).into()
        };
        let mut others: Vec<Element<'_, Message>> = Vec::new();
        for wired in network.wired.iter().skip(usize::from(wired_first)) {
            others.push(line(Page::Network.sign(), wired.name.clone(), wired.mbps.map(link_speed), None));
        }
        for (name, kind, battery) in self.bluetooth.connected() {
            let glyph = battery.map(|b| glyph::battery(f32::from(b) / 100.0, scale.apply(11.0), text(), text()));
            others.push(line(places::device_sign(kind), name, battery.map(|b| format!("{b}%")), glyph));
        }

        let mut card = column![container(headline).padding([scale.apply(8.0), 0.0])].spacing(scale.apply(8.0));
        if !others.is_empty() {
            card = card.push(hyprforge_ui::widgets::divider());
            card = card.push(iced::widget::Column::with_children(others));
        }
        // In by the list's gutter (where a row's change dot sits), so the
        // card's left edge meets the rows' hairlines under it.
        container(hyprforge_ui::widgets::section_card(card))
            .padding(iced::Padding { left: density::row_gutter(scale), ..iced::Padding::ZERO })
            .into()
    }

    /// Sharing: Desktop's screen sharing rows, with Advanced's 8-bit
    /// capture in the list of fixes under the slower capture path — two
    /// modules' rows, one page, lists a gap apart.
    fn sharing_view(&self, scale: FontScale) -> Element<'_, Message> {
        const SHARING_SEEN: &str = "What others see";
        const SHARING_ASKING: &str = "When an app asks to share";
        const SHARING_FIXES: &str = "If sharing doesn't work right";
        let names = self.prefs.show_config_names;
        let parts = self.desktop.sharing_parts(scale, names, std::time::Instant::now());
        fn desktop<'a>(rows: Vec<Element<'a, modules::desktop::Message>>) -> Vec<Element<'a, Message>> {
            rows.into_iter().map(|row| row.map(Message::Desktop)).collect()
        }
        let mut blocks: Vec<Element<'_, Message>> = desktop(parts.head);
        let mut fixes = desktop(parts.fixes);
        if !fixes.is_empty() {
            for (i, key) in modules::system::ON_SHARING.iter().enumerate() {
                if let Some(setting) = hyprforge_system::catalog::CATALOG.get(key) {
                    fixes.push(self.system.setting_row(setting, i + 1, scale).map(Message::System));
                }
            }
        }
        // Three lists in the order a person thinks about sharing: what the
        // people watching see (privacy first: the apps hidden from them,
        // Window rules' row), then the moment an app asks, then the fixes
        // most never need. Each under a label, since a gap alone does not
        // say why rows are together. The hidden apps are not drawn over a
        // portal file that will not read, where nothing else is either.
        let readable = !parts.seen.is_empty();
        let mut seen = Vec::new();
        if readable {
            seen.push(self.window_rules.hidden_row(scale).map(Message::WindowRules));
        }
        seen.extend(desktop(parts.seen));
        for (label, list) in [
            (SHARING_SEEN, seen),
            (SHARING_ASKING, desktop(parts.asking)),
            (SHARING_FIXES, fixes),
        ] {
            if list.is_empty() {
                continue;
            }
            blocks.push(
                column![
                    // In by the list's gutter, at the page's edge with the
                    // title, as on every other page's labels.
                    container(hyprforge_ui::widgets::section_label(label, scale))
                        .padding(iced::Padding { left: density::row_gutter(scale), ..iced::Padding::ZERO }),
                    setting_list(list),
                ]
                .spacing(scale.apply(8.0))
                .into(),
            );
        }
        blocks.extend(desktop(parts.tail));
        column(blocks).spacing(scale.apply(24.0)).width(Length::Fill).into()
    }

    /// The links at the foot of `page`, one per sub-page, and whether each
    /// has changes waiting: the dot that carries a person from the group's
    /// row, through the parent's, to the sub-page the changes are on.
    fn foot_links(&self, page: Page) -> Vec<(Page, bool)> {
        let facts = self.facts();
        // A page about one thing (a network, a device) is reached from a row
        // that names it, never from a link at a page's foot.
        page.children()
            .into_iter()
            .filter(|child| !child.has_subject())
            .map(|child| (child, states::waiting_under(&facts, child)))
            .collect()
    }

    /// A page: its body, and under it one link row for each sub-page.
    fn page_view(&self, page: Page, scale: FontScale) -> Element<'_, Message> {
        let children = self.foot_links(page);
        let links = |children: Vec<(Page, bool)>| -> Vec<Element<'_, Message>> {
            children
                .into_iter()
                .map(|(child, waiting)| {
                    LinkRow::new(child.title(), Message::Go(Place::Page(child)), scale).waiting(waiting).into()
                })
                .collect()
        };
        let body = match body(page) {
            Body::NotBuilt => return hyprforge_ui::widgets::state_line(None, "This page isn't here yet.", None, scale),
            // The module's rows and the links are one list, the way the
            // approved picture draws them: no gap, one hairline between.
            Body::Composed(Composed::SleepAndHibernate) => {
                let mut rows: Vec<Element<'_, Message>> = self
                    .power
                    .sleep_rows(scale, std::time::Instant::now())
                    .into_iter()
                    .map(|row| row.map(Message::Power))
                    .collect();
                rows.extend(links(children));
                return setting_list(rows).into();
            }
            // The state line and Power mode, drawn from the module's own
            // pieces: no padding of its own to take back.
            Body::Composed(Composed::BatteryAndPower) => {
                return self.power.battery_page(scale, std::time::Instant::now()).map(Message::Power);
            }
            // The module draws the rows, the gap and the link under them.
            Body::Composed(Composed::Network) => {
                return self
                    .network
                    .network_page(scale, self.prefs.show_config_names, std::time::Instant::now())
                    .map(Message::Network);
            }
            Body::Composed(Composed::NetworkDetails) => {
                return self.network.details_page(scale, self.prefs.show_config_names).map(Message::Network);
            }
            Body::Composed(Composed::SavedNetworks) => {
                return self.network.saved_page(scale, self.prefs.show_config_names).map(Message::Network);
            }
            Body::Composed(Composed::Bluetooth) => {
                return self
                    .bluetooth
                    .bluetooth_page(scale, self.prefs.show_config_names, std::time::Instant::now())
                    .map(Message::Bluetooth);
            }
            Body::Composed(Composed::BluetoothDevice) => {
                return self.bluetooth.device_page(scale, self.prefs.show_config_names).map(Message::Bluetooth);
            }
            Body::Composed(Composed::Sharing) => return self.sharing_view(scale),
            // The module draws the links at the top, the gap and the rows.
            Body::Composed(Composed::KeyboardAndMouse) => {
                return self
                    .input
                    .keyboard_and_mouse_page(
                        scale,
                        self.session.gesture_count(),
                        self.has_pending(Page::TouchpadGestures),
                        std::time::Instant::now(),
                    )
                    .map(Message::Input);
            }
            Body::Composed(Composed::MoreKeyboardAndMouse) => {
                return self.input.more_page(scale, std::time::Instant::now()).map(Message::Input);
            }
            // The module draws the switch, the gestures and Add a gesture, or the
            // one row there is when there is nothing to show.
            Body::Composed(Composed::TouchpadGestures) => {
                return self
                    .session
                    .gestures_page(scale, &self.input.plugged, std::time::Instant::now())
                    .map(Message::Session);
            }
            // The module draws the links at the top, the arrangement and the rows.
            Body::Composed(Composed::Displays) => {
                return self
                    .displays
                    .displays_page(scale, self.prefs.show_config_names, self.has_pending(Page::NightLight), std::time::Instant::now())
                    .map(Message::Displays);
            }
            Body::Composed(Composed::SavedLayouts) => {
                return self
                    .displays
                    .saved_layouts_page(scale, self.prefs.show_config_names, std::time::Instant::now())
                    .map(Message::Displays);
            }
            Body::Old(screen) => flush(self.screen_body(screen, scale), scale),
        };
        // The one section label this page's old body has: the design's name
        // for hand-written idle steps.
        let body = if page == Page::MoreSleepSettings {
            // At the body's own edge, not indented like `section_heading`,
            // and a gap clear of the first of the body's labels under it.
            let label = container(section_label(YOUR_OWN_STEPS, scale))
                .padding(iced::Padding { left: density::row_gutter(scale), ..iced::Padding::ZERO });
            column![label, body].spacing(spacing::LG).into()
        } else {
            body
        };
        if children.is_empty() {
            return body;
        }
        column![body, container(setting_list(links(children))).padding(iced::Padding { top: scale.apply(24.0), ..iced::Padding::ZERO })]
            .width(Length::Fill)
            .into()
    }

    /// One old screen's body, from its module.
    fn screen_body(&self, screen: Screen, scale: FontScale) -> Element<'_, Message> {
        match screen.host() {
            Host::Displays => self.displays.view(scale).map(Message::Displays),
            Host::WindowRules => self.window_rules.view(scale).map(Message::WindowRules),
            Host::Shortcuts => self.shortcuts.view(scale).map(Message::Shortcuts),
            Host::Input => self.input.view(scale).map(Message::Input),
            Host::Network => self.network.view(scale).map(Message::Network),
            Host::Bluetooth => self.bluetooth.view(scale).map(Message::Bluetooth),
            Host::Power => self.power.view(scale).map(Message::Power),
            Host::Tray => self.tray.view(scale).map(Message::Tray),
            Host::AppKeys => self.app_keys.view(scale).map(Message::AppKeys),
            Host::DefaultApps => self.default_apps.view(scale).map(Message::DefaultApps),
            Host::Appearance => self.appearance.view(scale).map(Message::Appearance),
            Host::Desktop => self.desktop.view(scale).map(Message::Desktop),
            Host::Session => self.session.view(scale).map(Message::Session),
            // The app's own switch first, above Hyprland's options: it is
            // about this window, not the compositor.
            // Padded as the page under it pads itself, so the two line up.
            Host::System => column![
                container(self.app_prefs_view(scale)).padding(iced::Padding {
                    top: spacing::LG,
                    left: spacing::LG,
                    right: spacing::LG,
                    bottom: 0.0,
                }),
                self.advanced_view(scale),
            ]
            .into(),
            Host::Setup => self.setup.view(scale).map(Message::Setup),
        }
    }

    /// Advanced's settings: System's, with Keyboard and mouse's Focus follows
    /// the pointer among its Behaviour rows — beside the other focus
    /// settings — and the rest of Keyboard and mouse's long tail in a group
    /// of its own at the foot. Advanced's filter narrows both.
    fn advanced_view(&self, scale: FontScale) -> Element<'_, Message> {
        const KEYBOARD_AND_MOUSE_HELP: &str = "The rest of the keyboard, mouse and touchpad settings. Most never need these.";
        let filter = self.system.filter_text();
        let now = std::time::Instant::now();
        let input = |section| -> Vec<Element<'_, Message>> {
            self.input.advanced_rows(section, filter, scale, now).into_iter().map(|row| row.map(Message::Input)).collect()
        };
        self.system.view_with(
            scale,
            Message::System,
            vec![("misc", input(placement::Section::Focus))],
            Some((placement::Section::FineTuning.title(), KEYBOARD_AND_MOUSE_HELP, input(placement::Section::FineTuning))),
        )
    }

    /// "This app" on the Advanced page: the one switch that brings config
    /// names back for anyone who wants them.
    fn app_prefs_view(&self, scale: FontScale) -> Element<'_, Message> {
        let mut hint = column![hint_text(
            "Shows each setting's Hyprland name and the files Settings writes.",
            scale,
        )]
        .spacing(2.0);
        if let Some(e) = &self.prefs_error {
            hint = hint.push(hint_text(e.clone(), scale).color(hyprforge_ui::theme::error()));
        }
        column![
            section_label("This app", scale),
            setting_list(vec![setting_row(
                0,
                "Show config names",
                Some(hint.into()),
                toggle(self.prefs.show_config_names, scale).on_toggle(Message::ShowConfigNames),
                scale,
            )]),
        ]
        .spacing(spacing::SM)
        .into()
    }

    /// The sidebar: the toggle and the search field on one line, then Home,
    /// a gap, and the seven groups — never page names.
    ///
    /// Not filtered by the search field: the results answer searches, and
    /// a sidebar that emptied itself while you typed would take away the
    /// one map of the app that stays put.
    fn sidebar(&self, scale: FontScale, rail: bool) -> Element<'_, Message> {
        let selected = self.sidebar_selection();
        // The groups holding changes not applied: a 6px dot at the row's
        // end, and nothing else — no count, no connection dot. One sign,
        // one meaning.
        let waiting = self.waiting_groups();
        let item = |row: SidebarRow| {
            let (label, sign) = match row {
                SidebarRow::Home => ("General", Sign::Mark(hyprforge_ui::glyph::Mark::Gear)),
                SidebarRow::Group(group) => (group.title(), group.sign()),
            };
            let on = selected == Some(row);
            // The text colour on the current row, dim elsewhere. Not the
            // accent: the row's own fill already says "selected" in it,
            // and an accent mark on an accent fill disappeared into it.
            hyprforge_ui::widgets::NavItem {
                label: label.to_string(),
                mark: Some(places::sign_view(sign, scale.apply(NAV_MARK_BASE), if on { text() } else { text_dim() })),
                badge: match row {
                    SidebarRow::Group(group) if waiting.contains(&group) => Some(status_dot(Tint::Warning, scale)),
                    _ => None,
                },
                selected: on,
                on_press: Message::Go(sidebar_target(row)),
            }
        };
        // Home on its own, then the groups: the 12 between is the library's
        // gap between groups.
        let groups = vec![
            hyprforge_ui::widgets::NavGroup { label: None, items: vec![item(SidebarRow::Home)] },
            hyprforge_ui::widgets::NavGroup {
                label: None,
                items: groups_among(Page::ALL).into_iter().map(|g| item(SidebarRow::Group(g))).collect(),
            },
        ];
        let toggle = hyprforge_ui::widgets::sidebar_toggle(!rail, Message::ToggleSidebar, scale);
        if rail {
            // 40 squares, the rail's own pitch (s11): the toggle is a 36
            // square, so it sits centred in one.
            let side = scale.apply(RAIL_SQUARE);
            let toggle = container(toggle).center(Length::Fixed(side));
            let magnifier = iced::widget::button(
                container(hyprforge_ui::glyph::mark(hyprforge_ui::glyph::Mark::Search, scale.apply(NAV_MARK_BASE), text_dim()))
                    .center_x(Length::Fill)
                    .center_y(Length::Fill),
            )
            .width(Length::Fixed(side))
            .height(Length::Fixed(side))
            .padding(0)
            .on_press(Message::SearchFromRail)
            .style(|_t: &Theme, status| iced::widget::button::Style {
                background: matches!(status, iced::widget::button::Status::Hovered)
                    .then(|| Background::Color(surface::row())),
                border: iced::Border { radius: density::inner_radius().into(), ..iced::Border::default() },
                ..iced::widget::button::Style::default()
            });
            let mut top = column![toggle, magnifier].spacing(spacing::XS).align_x(iced::Alignment::Center);
            // The rail keeps the face and drops the words.
            if let Some(account) = &self.account {
                top = top.push(
                    container(account_avatar(account, scale.apply(RAIL_AVATAR_BASE)))
                        .padding(iced::Padding { top: spacing::SM, ..iced::Padding::ZERO }),
                );
            }
            hyprforge_ui::widgets::nav_rail_with(top.into(), groups, scale)
        } else {
            let search = search_field(
                "Search",
                &self.search_query,
                Message::SearchChanged,
                Some(Message::SearchSubmit),
                Some(self.search_id.clone()),
                scale,
            )
            .width(Length::Fill);
            let bar = row![toggle, search].spacing(spacing::SM).align_y(iced::Alignment::Center);
            let top: Element<'_, Message> = match &self.account {
                Some(account) => column![bar, account_card(account, scale)].spacing(scale.apply(16.0)).into(),
                None => bar.into(),
            };
            hyprforge_ui::widgets::nav_sidebar_with(top, groups, SIDEBAR_WIDTH, scale)
        }
    }

    /// The one keyboard grammar used across the whole app (vision pillar
    /// #9 — pick once, document it, never diverge per-module):
    ///
    /// - `Ctrl+1` / `Ctrl+2` / `Ctrl+3` — switch to Displays / Window rules /
    ///   Keyboard shortcuts
    /// - `Alt+Left`, `Backspace` (outside a field) and the mouse's back
    ///   button — up one level
    /// - `Ctrl+F` / `Ctrl+K` — focus the search field
    /// - `Ctrl+R` — refresh the active module
    /// - `Escape` — clear the search box if it has text, else cancel
    ///   whatever draft/dialog is open in the active module
    fn subscription(&self) -> Subscription<Message> {
        let mut subscriptions = vec![
            self.displays.subscription().map(Message::Displays),
            self.shortcuts.subscription().map(Message::Shortcuts),
            self.app_keys.subscription().map(Message::AppKeys),
            self.network.subscription().map(Message::Network),
            self.bluetooth.subscription().map(Message::Bluetooth),
            self.power.subscription().map(Message::Power),
            window::close_events().map(Message::WindowClosed),
            window::close_requests().map(Message::CloseRequested),
            window::resize_events().map(|(id, size)| Message::WindowResized(id, size)),
            Subscription::run(ipc_stream),
        ];
        subscriptions.extend(self.key_subscriptions());
        // Home draws its list when the services it reads have answered or
        // the bound has passed; a screen does not redraw by itself when a
        // bound passes, so it is given a pulse until then. Not a service
        // call, nothing is read, and it stops when Home has drawn.
        if self.place == Place::Home && !self.facts().settled {
            subscriptions.push(iced::time::every(std::time::Duration::from_millis(250)).map(|_| Message::Noop));
        }
        Subscription::batch(subscriptions)
    }

    /// The shell's own keys and mouse buttons — none while a chord is being
    /// recorded. Then every key on the keyboard belongs to the recorder,
    /// Ctrl+F and Escape included: binding Ctrl+F would otherwise navigate
    /// to the search box instead of being recorded, and there would be no
    /// way to bind it at all. Escape there cancels the recording, as it
    /// always has, and never reaches the search.
    fn key_subscriptions(&self) -> Option<Subscription<Message>> {
        if self.shortcuts.is_capturing() || self.app_keys.is_capturing() {
            return None;
        }
        // `listen`, not `listen_with`: it delivers only the key presses no
        // widget took. A Backspace in a focused field is the field's — it
        // deletes a character — so it never arrives here and never goes
        // Back, with no focus tracking of ours to get wrong.
        let shortcuts = keyboard::listen().filter_map(|event| {
            let keyboard::Event::KeyPressed { key, modifiers, .. } = event else {
                return None;
            };
            key_message(&key, modifiers, false)
        });
        // What has to be seen whether or not a widget took it, or whichever
        // window it came from: the mouse's back button, an Escape the
        // search field took, and a letter typed at nothing. While a dialog
        // is open the two are replaced by the one that reads only its keys
        // (separate functions, because a subscription is its function).
        if self.dialog_open() {
            return Some(iced::event::listen_with(|event, status, window| window_event(event, status, window, true)));
        }
        let events = iced::event::listen_with(|event, status, window| window_event(event, status, window, false));
        Some(Subscription::batch([shortcuts, events]))
    }
}

/// Whether closing the window must ask first: any page has changes waiting.
/// Pure over the pages `App::has_pending` reports, so the rule is a table in
/// a test — a page that only raises the bar without a dot (Set up's suggested
/// steps) is not in the list and so does not stop anyone leaving.
fn close_needs_asking(waiting: &[Page]) -> bool {
    !waiting.is_empty()
}

/// Whether `page` edits the draft its parent does — one Apply, one bar — so a
/// change on either is one change.
fn shares_its_parents_draft(page: Page) -> bool {
    page == Page::MoreKeyboardAndMouse
}

/// How far down the shell's scroll area to go to bring a revealed setting into
/// view, as a fraction of it: only for the keyboard and mouse pages, whose
/// rows are a long list, and only when the reveal names a row on that page.
fn reveal_scroll(page: Page, messages: &[Message], plugged: &states::Reading<hyprforge_input::devices::Plugged>) -> Option<f32> {
    if !matches!(page, Page::KeyboardAndMouse | Page::MoreKeyboardAndMouse) {
        return None;
    }
    messages.iter().find_map(|m| match m {
        Message::Input(modules::input::Message::Highlight(key)) => placement::reveal_fraction(page, key, plugged),
        _ => None,
    })
}

/// What the closing question says: which pages have changes that are not
/// applied, in the person's words.
fn close_sentence(titles: &[&str]) -> String {
    let names = match titles {
        [] => String::from("This window"),
        [one] => (*one).to_string(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    };
    let verb = if titles.len() > 1 { "have" } else { "has" };
    format!("{names} {verb} changes that aren't applied.")
}

/// What a key press nobody else took means to the shell. A pure function
/// of the key and modifiers so the grammar is a table in a test.
///
/// Only `key` is read, and only to recognise keys that produce no text of
/// their own: Escape, Backspace, the arrow, digits and letters under
/// Ctrl. Nothing typed ever reaches here — a letter with no Ctrl is not a
/// shortcut — and nothing derived from a press is logged.
///
/// While a dialog is open this is nothing at all: its keys are
/// [`window_event`]'s, which sees an Escape or an Enter whether or not a
/// widget took it, and the shell's own — Back, Ctrl+1..3, Ctrl+K, Ctrl+R —
/// go nowhere. Answering Escape in both would cancel twice.
fn key_message(key: &Key, modifiers: keyboard::Modifiers, dialog_open: bool) -> Option<Message> {
    if dialog_open {
        return None;
    }
    if !modifiers.control() {
        return match key {
            Key::Named(key::Named::Escape) => Some(Message::ClearOrCancel),
            // Alt+Left, the browser's and the file manager's Back.
            Key::Named(key::Named::ArrowLeft) if modifiers.alt() && !modifiers.shift() => Some(Message::Back),
            // Backspace, with nothing held: Back, from wherever no field
            // has the focus.
            Key::Named(key::Named::Backspace) if modifiers.is_empty() => Some(Message::Back),
            _ => None,
        };
    }
    match key.as_ref() {
        Key::Character("1") => Some(Message::Go(Place::Page(Page::Displays))),
        Key::Character("2") => Some(Message::Go(Place::Page(Page::WindowRules))),
        Key::Character("3") => Some(Message::Go(Place::Page(Page::KeyboardShortcuts))),
        // Ctrl+K is the mockup's, and the one most palettes use;
        // Ctrl+F stays because it has always worked here.
        Key::Character("f") | Key::Character("k") => Some(Message::FocusSearch),
        Key::Character("r") => Some(Message::RefreshActive),
        _ => None,
    }
}

/// What an event means to the shell whether or not a widget took it, with
/// the window it came from.
///
/// - **The mouse's back button** goes back, as in every browser and file
///   manager, whatever else saw the press.
/// - **Escape, when a widget took it** clears a search. A focused text
///   input captures Escape (it unfocuses itself), so `keyboard::listen`,
///   which delivers only what nothing took, never sees it — and with
///   type-anywhere search the field is always focused while results show.
///   Only a *captured* Escape: an uncaptured one already reaches
///   `ClearOrCancel` through `listen`, which clears the query itself, and
///   the two answering one press could cancel a draft as well. `ClearSearch`
///   does nothing without a query, so Escape in any other field behaves as
///   before.
/// - **A letter nothing took** starts a search with that letter in it:
///   read from the press's `text` (`key` would turn Shift+j into `j`),
///   never with Alt or the logo key held (those are chords), and only a
///   single letter or digit — Enter, Tab and Space produce text of their
///   own. The letter is handed on and never logged: not its value, not its
///   count.
///
/// **While a dialog is open** nothing above applies. Escape, captured or
/// not, cancels it; Enter nothing else took confirms it (its fields take no
/// `on_submit`, so a press in one is not captured); every other key and the
/// back button go nowhere, and a typed letter starts no search. Only `key`
/// is read, only to recognise those two; nothing typed is read or kept.
fn window_event(
    event: iced::Event,
    status: iced::event::Status,
    window: window::Id,
    dialog_open: bool,
) -> Option<Message> {
    use iced::event::Status;
    if dialog_open {
        let iced::Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = event else {
            return None;
        };
        if modifiers.control() || modifiers.alt() || modifiers.logo() {
            return None;
        }
        return match (hyprforge_ui::widgets::dialog_key(&key)?, status) {
            (hyprforge_ui::widgets::DialogKey::Cancel, _) => {
                Some(Message::DialogKey(hyprforge_ui::widgets::DialogKey::Cancel))
            }
            (hyprforge_ui::widgets::DialogKey::Confirm, Status::Ignored) => {
                Some(Message::DialogKey(hyprforge_ui::widgets::DialogKey::Confirm))
            }
            (hyprforge_ui::widgets::DialogKey::Confirm, Status::Captured) => None,
        };
    }
    match event {
        iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Back)) => Some(Message::Back),
        iced::Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, text, .. }) => match (&key, status) {
            (Key::Named(key::Named::Escape), Status::Captured) => Some(Message::ClearSearch),
            (_, Status::Ignored) if !modifiers.control() && !modifiers.alt() && !modifiers.logo() => {
                let mut chars = text.as_deref()?.chars();
                let letter = chars.next().filter(|c| c.is_alphanumeric())?;
                chars.next().is_none().then(|| Message::SearchLetter(window, letter.to_string()))
            }
            _ => None,
        },
        _ => None,
    }
}

/// What every module's view pads itself by: `spacing::LG` on all four
/// sides, from before the shell drew the title. A body hosted under a
/// title should start where the title does and end on the column's right
/// edge, so the shell takes that padding back once, here, rather than
/// each of the modules dropping its own.
///
/// The title and the hairlines start one row gutter in from the box's
/// left, and the box's right edge is the column's. A negative padding
/// moves the child out by that much and widens what it is given by it,
/// so the module's own padding lands the body exactly on those edges.
///
/// That is safe because iced 0.14's `layout::padded` shrinks the limits
/// with `Limits::shrink(padding)` and fits the padding with
/// `Padding::fit`, and neither clamps a negative padding to zero: the
/// content is laid out in the wider limits and placed at
/// `(padding.left, padding.top)`, negative included. If a later iced
/// clamped it, the test below would fail (it measures the layout, and the
/// body would start at 24 and end 24 short), rather than the pages
/// drifting. A module's own scrollable (Displays' and Window rules' lists)
/// sits inside the padded content, so its scrollbar is still inside the
/// column.
/// `a_modules_own_padding_is_taken_back_so_its_body_meets_the_titles_edges`
/// measures it.
const MODULE_PADDING: f32 = spacing::LG;

/// The label over More sleep settings' one body: Desktop's idle steps, as
/// they have always been.
const YOUR_OWN_STEPS: &str = "Your own steps";

fn flush(body: Element<'_, Message>, scale: FontScale) -> Element<'_, Message> {
    container(body)
        .width(Length::Fill)
        .padding(iced::Padding {
            top: -MODULE_PADDING,
            right: -MODULE_PADDING,
            bottom: -MODULE_PADDING,
            left: density::row_gutter(scale) - MODULE_PADDING,
        })
        .into()
}

/// Where a sidebar row goes: Home, or the group's *page* — never the page
/// last visited there, so a row always means the same thing.
fn sidebar_target(row: SidebarRow) -> Place {
    match row {
        SidebarRow::Home => Place::Home,
        SidebarRow::Group(group) => Place::Group(group),
    }
}

/// A row's mark, `side` square, stroked `color`.
/// A negotiated link speed: "573 Mb/s", "1 Gb/s", "2.5 Gb/s".
fn link_speed(mbps: u32) -> String {
    if mbps >= 1000 {
        let gbps = f64::from(mbps) / 1000.0;
        if mbps.is_multiple_of(1000) { format!("{gbps:.0} Gb/s") } else { format!("{gbps:.1} Gb/s") }
    } else {
        format!("{mbps} Mb/s")
    }
}

/// Bytes as people read them: powers of 1024 with the short names, the
/// rule Files and Media already show sizes by (`human_size` in each), so
/// no two windows disagree about how big a thing is.
fn byte_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} B") } else { format!("{value:.1} {}", UNITS[unit]) }
}

/// A Bluetooth device's mark, by what it is. Anything without a drawn
/// shape of its own keeps the Bluetooth mark.
/// The account's face across the sidebar, and in the rail.
const SIDEBAR_AVATAR_BASE: f32 = 40.0;
const RAIL_AVATAR_BASE: f32 = 32.0;

/// The account's picture, clipped round, or its initial.
fn account_avatar<'a>(account: &account::Account, side: f32) -> Element<'a, Message> {
    let picture = account.picture.as_ref().map(|path| {
        iced::widget::image(iced::widget::image::Handle::from_path(path))
            .width(Length::Fixed(side))
            .height(Length::Fixed(side))
            .content_fit(iced::ContentFit::Cover)
            .border_radius(side / 2.0)
            .into()
    });
    hyprforge_ui::widgets::avatar(picture, &account.shown_name(), side)
}

/// The top of the sidebar: who is signed in — the face, the name, and
/// under it in small text "Administrator" when the account is one. Not a link yet:
/// there is no account page for it to open.
fn account_card<'a>(account: &account::Account, scale: FontScale) -> Element<'a, Message> {
    use hyprforge_ui::widgets::clamped_text;
    let mut words = column![clamped_text(account.shown_name(), 1)
        .size(scale.apply(density::ROW_TEXT_BASE))
        .font(iced::Font { weight: iced::font::Weight::Semibold, ..iced::Font::DEFAULT })
        .color(text())]
    .spacing(2.0);
    if let Some(role) = account.role_line() {
        words = words.push(clamped_text(role, 1).size(scale.apply(density::META_TEXT_BASE)).color(text_dim()));
    }
    // In from the edge as a sidebar row's mark is, so the face sits over
    // the marks below it.
    container(
        row![account_avatar(account, scale.apply(SIDEBAR_AVATAR_BASE)), words]
            .spacing(scale.apply(12.0))
            .align_y(iced::Alignment::Center),
    )
    // And clear of General under it, so the face does not read as a
    // mark on the first row.
    .padding(iced::Padding { left: scale.apply(6.0), bottom: scale.apply(8.0), ..iced::Padding::ZERO })
    .into()
}

/// Runs the control socket for as long as the app runs, and turns
/// whatever arrives on it into a `Message`. `ipc.rs` never mentions
/// `Message` or `Screen` — this is the one place that closes the loop, the
/// same split `displays.rs`'s `signal_stream` makes for D-Bus signals.
///
/// If the socket dies (a bind error — in practice, only possible if the
/// singleton lock in `main` somehow let two instances through at once),
/// this retries after a few seconds rather than silently leaving the app
/// with no way for a second invocation to ever reach it again.
fn ipc_stream() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(16, |mut output: iced::futures::channel::mpsc::Sender<Message>| async move {
        use iced::futures::SinkExt;

        loop {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<ipc::Signal>();
            let server = tokio::spawn(ipc::run(tx));

            while let Some(signal) = rx.recv().await {
                let _ = output.send(Message::ExternalRequest(signal)).await;
            }

            match server.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::warn!(error = %e, "settings control socket stopped"),
                Err(e) => tracing::warn!(error = %e, "settings control socket task panicked"),
            }
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }
    })
}

#[cfg(test)]
mod cli_tests {
    use super::*;
    use crate::places::Parent;

    /// The layout of `element` at `width`.
    fn layout_of(element: &mut Element<'_, Message>, width: f32) -> iced::advanced::layout::Node {
        use iced::advanced::layout::Limits;
        use iced::advanced::widget::Tree;
        let renderer = iced::Renderer::Secondary(iced_tiny_skia::Renderer::new(iced::Font::DEFAULT, iced::Pixels(14.0)));
        let mut tree = Tree::new(element.as_widget());
        element.as_widget_mut().layout(&mut tree, &renderer, &Limits::new(iced::Size::ZERO, iced::Size::new(width, 4000.0)))
    }

    fn page(name: &str) -> Option<Page> {
        match place_from_cli(name) {
            Some(Place::Page(p)) => Some(p),
            _ => None,
        }
    }

    /// Every tray icon opens the page its own setting is on. Night light
    /// and keep-awake used to be the reason `--screen` could name a tab:
    /// before that, clicking night light landed on Wallpaper, and keep
    /// awake did nothing at all. They are pages of their own now, and
    /// the names have to keep landing on them.
    #[test]
    fn each_tray_icon_opens_the_page_carrying_its_own_setting() {
        for (icon, expected) in [
            ("network", Page::Network),
            ("bluetooth", Page::Bluetooth),
            ("night-light", Page::NightLight),
            ("keep-awake", Page::SleepAndHibernate),
            ("power", Page::BatteryAndPower),
            ("displays", Page::Displays),
            ("tray", Page::Tray),
        ] {
            assert_eq!(page(icon), Some(expected), "{icon} does not open where its setting lives");
        }
    }

    /// procman's "Open Settings" button sends `session`, and `--setup`
    /// hands a running window `show-screen setup`.
    #[test]
    fn the_names_other_programs_send_still_land() {
        assert_eq!(page("session"), Some(Page::Startup));
        assert_eq!(page("setup"), Some(Page::SetUp));
        assert!(screen_name_is_known("setup"));
        assert!(screen_name_is_known("session"));
    }

    /// A name in the help text that the parser rejects is a promise the
    /// program does not keep.
    #[test]
    fn every_name_the_usage_message_lists_actually_parses() {
        for name in SCREEN_NAMES {
            assert!(place_from_cli(name).is_some(), "{name} is offered in --help but is not accepted");
        }
    }

    /// Every page can be opened by a name `--help` lists, or it could not
    /// be screenshotted — and that is how every page here gets checked.
    #[test]
    fn every_page_has_a_name_the_usage_message_lists() {
        // Except a page about one thing, which has nothing to be named by.
        for page in Page::ALL.iter().filter(|p| !p.has_subject()) {
            assert!(
                SCREEN_NAMES.iter().any(|n| place_from_cli(n) == Some(Place::Page(*page))),
                "{page:?} has no --screen name in the usage message"
            );
        }
    }

    #[test]
    fn an_unknown_name_is_refused_rather_than_falling_back() {
        assert_eq!(place_from_cli("bogus"), None);
        assert_eq!(place_from_cli(""), None);
        assert!(!screen_name_is_known("bogus"));
    }

    /// The old screens, all of them, each drawn by one page: nothing from
    /// before the regroup is lost, and none is drawn in two places.
    #[test]
    fn every_old_screen_is_drawn_by_exactly_one_page() {
        let drawn: Vec<Screen> = Page::ALL.iter().filter_map(|p| body(*p).screen()).collect();
        for screen in Screen::ALL {
            // Compile-time: a new `Screen` variant has to be added to
            // `ALL` and to this match before the suite builds.
            match screen {
                Screen::DefaultApps
                | Screen::WindowsWorkspaces | Screen::Shortcuts | Screen::Animations
                | Screen::WindowRules | Screen::Idle | Screen::Startup | Screen::Environment
                | Screen::Permissions | Screen::System | Screen::Appearance
                | Screen::Wallpaper | Screen::NightLight | Screen::Tray
                | Screen::AppShortcuts | Screen::Setup => {}
            }
            let times = drawn.iter().filter(|d| **d == screen).count();
            assert_eq!(times, 1, "{screen:?} is drawn by {times} pages");
        }
        assert_eq!(Screen::ALL.len(), 16);
    }

    /// Every old screen can be reached from the sidebar in two clicks: a
    /// group row, then its page row — or, for a sub-page, one more.
    #[test]
    fn every_old_screen_is_reachable_within_three_clicks_from_the_sidebar() {
        for page in Page::ALL {
            let depth = Place::Page(*page).crumbs().len() + 1;
            // crumbs = group (+ parent pages); clicks = sidebar row, then
            // one per page down to this one.
            assert!(depth <= 3, "{page:?} is {depth} clicks deep");
            // And it is linked from where its crumbs say it is.
            let listed = match page.parent() {
                Parent::Group(g) => g.pages().contains(page),
                Parent::Page(p) => p.children().contains(page),
            };
            assert!(listed, "{page:?} is not linked from its parent");
        }
    }

    /// A page that shares a module with others must say which tab it is,
    /// or it draws whichever tab that module last showed.
    #[test]
    fn every_page_over_a_shared_module_names_its_tab() {
        for page in Page::ALL {
            let Some(screen) = body(*page).screen() else { continue };
            match screen.host() {
                Host::Appearance => assert!(screen.appearance_tab().is_some(), "{screen:?}"),
                Host::Desktop => assert!(screen.desktop_tab().is_some(), "{screen:?}"),
                Host::Session => assert!(screen.session_tab().is_some(), "{screen:?}"),
                _ => {}
            }
        }
    }

    /// Session's four lists are four pages, each saying which list it is,
    /// and no two say the same one — or two sidebar rows would open the
    /// same list and the other two would be unreachable. Touchpad gestures is
    /// a composed page and names its list when it is opened.
    #[test]
    fn each_session_list_is_a_page_and_names_its_tab() {
        use modules::session::{Field, Tab};
        let pages = [Screen::Startup, Screen::Environment, Screen::Permissions];
        let mut tabs: Vec<Tab> = pages.iter().map(|p| p.session_tab().expect("a Session page names its list")).collect();
        tabs.push(Tab::Gestures);
        for (i, tab) in tabs.iter().enumerate() {
            assert!(!tabs[i + 1..].contains(tab), "{tab:?} is named by two pages");
        }
        for screen in pages {
            assert_eq!(screen.host(), Host::Session);
            assert!(Page::ALL.iter().any(|p| body(*p) == Body::Old(screen)), "{screen:?} has no page");
        }
        // Opening one points the module at its list.
        crate::modules::with_temp_env(|_dir| {
            let (mut app, _) = App::new();
            app.place = Place::Page(Page::TouchpadGestures);
            app.open_tabs();
            assert_eq!(app.session.current_tab(), Tab::Gestures);

            // A draft typed on Startup is still waiting after a visit to
            // Environment variables and back: the lists are pages of one
            // module, and moving between them drops nothing.
            app.place = Place::Page(Page::Startup);
            app.open_tabs();
            let _ = app.session.update(modules::session::Message::Added(Tab::Autostart));
            let _ = app.session.update(modules::session::Message::Changed(0, Field::Command, "waybar".into()));
            assert!(app.pending().is_some(), "a draft is waiting");
            let _ = app.update(Message::Go(Place::Page(Page::EnvironmentVariables)));
            assert_eq!(app.session.current_tab(), Tab::Environment);
            let _ = app.update(Message::Go(Place::Page(Page::Startup)));
            assert!(app.pending().is_some(), "the draft is still waiting after going and coming back");
        });
    }

    /// Settings opens on Home, and a first launch with steps left no
    /// longer moves the window to Set up: Home's first row says so.
    #[test]
    fn a_first_launch_opens_on_home_and_never_moves_to_set_up() {
        crate::modules::with_temp_env(|_dir| {
            let (mut app, _) = App::new();
            assert_eq!(app.place, Place::Home);
            assert!(!app.setup.steps_left_count().is_some_and(|n| n > 0), "nothing is known before the check answers");
            let todo = |item| (item, hyprforge_setup::State::Todo { what: "x".into() });
            let report = modules::setup::Report {
                states: hyprforge_setup::ITEMS.iter().map(todo).collect(),
                record: Err("none".into()),
            };
            let _ = app.update(Message::Setup(modules::setup::Message::Checked(Box::new(report))));
            assert_eq!(app.place, Place::Home, "the check answered; the window stays where it is");
            assert!(app.setup.steps_left_count().is_some_and(|n| n > 0));
        });
    }

    /// The program a page talks to is a config name: said under the title
    /// only while Show config names is on.
    #[test]
    fn a_program_name_appears_under_a_title_only_while_config_names_are_shown() {
        crate::modules::with_temp_env(|_dir| {
            let (mut app, _) = App::new();
            let any = |app: &mut App, on: bool| {
                app.prefs.show_config_names = on;
                Page::ALL.iter().any(|p| {
                    app.place = Place::Page(*p);
                    app.program_line().is_some()
                })
            };
            assert!(!any(&mut app, false), "no page names its program with config names hidden");
            assert!(any(&mut app, true), "some page has a program to name once they are shown");
            app.place = Place::Home;
            assert_eq!(app.program_line(), None, "Home talks to no program");
        });
    }

    /// Back goes up exactly one level, and nowhere from Home or a group.
    #[test]
    fn the_shell_goes_back_one_level_at_a_time() {
        crate::modules::with_temp_env(|_dir| {
            let (mut app, _) = App::new();
            app.place = Place::Page(Page::NightLight);
            let _ = app.update(Message::Back);
            assert_eq!(app.place, Place::Page(Page::Displays));
            let _ = app.update(Message::Back);
            assert_eq!(app.place, Place::Group(Group::Devices));
            let _ = app.update(Message::Back);
            assert_eq!(app.place, Place::Group(Group::Devices), "a group's page has no level above");
            app.place = Place::Home;
            let _ = app.update(Message::Back);
            assert_eq!(app.place, Place::Home);
        });
    }

    #[test]
    fn the_sidebar_opens_a_groups_page_not_the_page_last_visited_there() {
        crate::modules::with_temp_env(|_dir| {
            let (mut app, _) = App::new();
            let _ = app.update(Message::Go(Place::Page(Page::SleepAndHibernate)));
            // The Power row, pressed.
            let _ = app.update(Message::Go(sidebar_target(SidebarRow::Group(Group::Power))));
            assert_eq!(app.place, Place::Group(Group::Power));
            let _ = app.update(Message::Go(sidebar_target(SidebarRow::Home)));
            assert_eq!(app.place, Place::Home);
        });
    }

    fn press(key: Key, modifiers: keyboard::Modifiers) -> Option<Message> {
        key_message(&key, modifiers, false)
    }

    #[test]
    fn backspace_and_alt_left_go_back_and_backspace_in_a_field_never_does() {
        let none = keyboard::Modifiers::empty();
        assert!(matches!(press(Key::Named(key::Named::Backspace), none), Some(Message::Back)));
        assert!(matches!(press(Key::Named(key::Named::ArrowLeft), keyboard::Modifiers::ALT), Some(Message::Back)));
        // Left alone is the cursor; Shift+Backspace and Ctrl+Backspace
        // are text editing, not navigation.
        assert!(press(Key::Named(key::Named::ArrowLeft), none).is_none());
        assert!(press(Key::Named(key::Named::Backspace), keyboard::Modifiers::SHIFT).is_none());
        assert!(press(Key::Named(key::Named::Backspace), keyboard::Modifiers::CTRL).is_none());
        // "In a field" is iced's own captured status, not ours: the
        // subscription is `keyboard::listen`, which hands over only the
        // presses no widget took, so a Backspace that deletes a character
        // never reaches `key_message`. `listen_with` would deliver it, and
        // that is the one change that would make Back eat typed input.
        let source = include_str!("main.rs");
        // The needles are built in two pieces so this test's own text is
        // not what it finds.
        assert!(source.contains(concat!("keyboard::listen()", ".filter_map")), "the keys come from keyboard::listen");
        assert!(!source.contains(concat!("keyboard::listen", "_with")), "listen_with would see keys a field took");
    }

    #[test]
    fn the_control_keys_keep_their_places() {
        let ctrl = keyboard::Modifiers::CTRL;
        let ch = |c: &str| Key::Character(c.into());
        assert!(matches!(press(ch("1"), ctrl), Some(Message::Go(Place::Page(Page::Displays)))));
        assert!(matches!(press(ch("2"), ctrl), Some(Message::Go(Place::Page(Page::WindowRules)))));
        assert!(matches!(press(ch("3"), ctrl), Some(Message::Go(Place::Page(Page::KeyboardShortcuts)))));
        assert!(matches!(press(ch("f"), ctrl), Some(Message::FocusSearch)));
        assert!(matches!(press(ch("k"), ctrl), Some(Message::FocusSearch)));
        assert!(matches!(press(Key::Named(key::Named::Escape), keyboard::Modifiers::empty()), Some(Message::ClearOrCancel)));
        // A plain letter is typing, never a shortcut.
        assert!(press(ch("a"), keyboard::Modifiers::empty()).is_none());
    }

    #[test]
    fn the_mouse_back_button_goes_back() {
        let id = window::Id::unique();
        let status = iced::event::Status::Ignored;
        let button = |b| iced::Event::Mouse(iced::mouse::Event::ButtonPressed(b));
        assert!(matches!(window_event(button(iced::mouse::Button::Back), status, id, false), Some(Message::Back)));
        assert!(window_event(button(iced::mouse::Button::Left), status, id, false).is_none());
        assert!(window_event(button(iced::mouse::Button::Forward), status, id, false).is_none());
    }

    /// The shell hosts a module's view, which pads itself by 24, and takes
    /// that padding back: whatever the module draws inside it starts at the
    /// title's x (one row gutter in) and ends on the column's right edge.
    #[test]
    fn a_modules_own_padding_is_taken_back_so_its_body_meets_the_titles_edges() {
        use iced::advanced::layout::Limits;
        use iced::advanced::widget::Tree;
        let scale = FontScale::default();
        // What a module returns: a body inside `padding(LG)`.
        let module: Element<'_, Message> = container(Space::new().width(Length::Fill).height(Length::Fixed(10.0)))
            .padding(spacing::LG)
            .width(Length::Fill)
            .into();
        let mut hosted = flush(module, scale);
        let renderer = iced::Renderer::Secondary(iced_tiny_skia::Renderer::new(iced::Font::DEFAULT, iced::Pixels(14.0)));
        let mut tree = Tree::new(hosted.as_widget());
        let width = 774.0;
        let node = hosted.as_widget_mut().layout(&mut tree, &renderer, &Limits::new(iced::Size::ZERO, iced::Size::new(width, 600.0)));
        // host -> the module's container -> its body, in absolute x.
        let module_node = &node.children()[0];
        let body = &module_node.children()[0];
        let left = module_node.bounds().x + body.bounds().x;
        let right = left + body.bounds().width;
        let gutter = density::row_gutter(scale);
        assert!((left - gutter).abs() < 0.01, "the body starts at {left}, the title at {gutter}");
        assert!((right - width).abs() < 0.01, "the body ends at {right}, the column at {width}");
        assert!(module_node.bounds().y + body.bounds().y < 0.01, "and at the top of its box");
    }

    /// What `flush` is for, on the modules' real views and not only a
    /// stand-in: every page, in the state it opens in, starts at the
    /// title's x and ends no further right than the column's edge.
    ///
    /// The states covered are the ones a module is in before anything has
    /// arrived — which is where the early returns live: Default apps'
    /// "Reading" (and, with no MIME database, "Nothing to show"), App
    /// shortcuts' "Asking the apps", Displays with no service running,
    /// Network and Bluetooth with no service, Set up before its check. A
    /// state that needs a person's input first (an import review, a rule
    /// draft, a delete confirmation) cannot be reached without driving
    /// each module by hand, so those are not covered here: they are the
    /// same `container(..).padding(LG)` in each module, and the render
    /// shows them.
    #[test]
    fn every_page_in_the_state_it_opens_in_starts_at_the_titles_edge() {
        let scale = FontScale::default();
        let width = 774.0;
        // Where the body's own content starts and how wide it is: down
        // through the layout wrappers that add no offset, to the first
        // node that is placed somewhere.
        let edges = |screen: Screen, app: &App| {
            let mut hosted = flush(app.screen_body(screen, scale), scale);
            let node = layout_of(&mut hosted, width);
            let mut at = &node.children()[0];
            let mut x = at.bounds().x;
            while let Some(child) = at.children().first() {
                at = child;
                if child.bounds().x.abs() > 0.01 {
                    x += child.bounds().x;
                    break;
                }
            }
            (x, x + at.bounds().width)
        };
        crate::modules::with_temp_env(|_dir| {
            let (mut app, _) = App::new();
            // After `App::new`, which is where Settings chooses Comfortable:
            // Compact has no gutter and the check would measure nothing.
            let gutter = density::row_gutter(scale);
            assert!(gutter > 0.0);
            // A composed page is drawn by the shell and not hosted whole;
            // `the_sleep_page_starts_at_the_titles_edge` measures it.
            let mut states: Vec<(String, Screen)> = Page::ALL
                .iter()
                .filter_map(|p| body(*p).screen().map(|screen| (format!("{p:?}"), screen)))
                .collect();
            states.push(("DefaultApps with no database".into(), Screen::DefaultApps));
            for (name, screen) in states {
                if name.ends_with("no database") {
                    app.default_apps.render_fixture_no_database();
                }
                // Each page is hosted under its own place, so a module
                // that draws a tab draws the right one.
                if let Some(page) = Page::ALL.iter().find(|p| body(**p) == Body::Old(screen)) {
                    app.place = Place::Page(*page);
                    app.open_tabs();
                }
                let (left, right) = edges(screen, &app);
                assert!((left - gutter).abs() < 0.01, "{name}: the body starts at {left}, the title at {gutter}");
                assert!(right <= width + 0.01, "{name}: the body ends at {right}, past the column's edge {width}");
            }
        });
    }

    fn app_in<T>(f: impl FnOnce(&mut App) -> T) -> T {
        crate::modules::with_temp_env(|_dir| {
            let (mut app, _) = App::new();
            f(&mut app)
        })
    }

    /// The Sleep page is drawn by the shell from the power module's rows:
    /// no module button over it, nothing to apply, and no program named
    /// under its title, because it talks to logind and not to what that
    /// module's subtitle names.
    #[test]
    fn the_sleep_page_is_the_shells_own_and_hosts_no_module_body() {
        app_in(|app| {
            assert_eq!(body(Page::SleepAndHibernate), Body::Composed(Composed::SleepAndHibernate));
            app.place = Place::Page(Page::SleepAndHibernate);
            assert_eq!(app.host(), Some(Host::Power), "Ctrl+R still refreshes what it shows");
            assert!(app.header_actions(FontScale::default()).is_none());
            assert!(app.pending().is_none());
            app.prefs.show_config_names = true;
            assert_eq!(app.program_line(), None);
            // Drawn before anything is read, then with keep awake held.
            let _ = app.settings_view();
            app.power.render_fixture_kept_awake(true, &["Steam", "mpv", "Firefox", "Zoom"]);
            let _ = app.settings_view();
            assert!(!app.has_pending(Page::SleepAndHibernate));
            assert!(!app.page_unreadable(Page::SleepAndHibernate));
        });
    }

    /// The old Idle & lock body is More sleep settings, unchanged, under the
    /// one label the design has for it — and opening the page points Desktop
    /// at its Idle tab, or it would draw whichever tab it showed last.
    #[test]
    fn more_sleep_settings_holds_todays_idle_steps_under_your_own_steps() {
        assert_eq!(body(Page::MoreSleepSettings), Body::Old(Screen::Idle));
        assert_eq!(Screen::Idle.desktop_tab(), Some(modules::desktop::Tab::Idle));
        assert_eq!(YOUR_OWN_STEPS, "Your own steps");
        assert_eq!(Page::MoreSleepSettings.parent(), crate::places::Parent::Page(Page::SleepAndHibernate));
        app_in(|app| {
            let _ = app.update(Message::Go(Place::Page(Page::Wallpaper)));
            let _ = app.update(Message::Go(Place::Page(Page::MoreSleepSettings)));
            assert_eq!(app.desktop.current_tab(), modules::desktop::Tab::Idle);
            let _ = app.settings_view();
        });
    }

    /// A search for Keep awake finds its row; opening the result goes to
    /// Sleep and hibernate and outlines that row for a moment.
    #[test]
    fn searching_keep_awake_finds_its_row_and_opening_it_outlines_it() {
        app_in(|app| {
            app.power.render_fixture_kept_awake(false, &[]);
            let _ = app.update(Message::SearchChanged("keep awake".into()));
            let results = app.results();
            let found: Vec<_> = results.settings.iter().map(|(page, e)| (*page, e.label)).collect();
            assert!(found.contains(&(Page::SleepAndHibernate, "Keep awake")), "{found:?}");
            let (_, entry) = results.settings.iter().find(|(_, e)| e.label == "Keep awake").unwrap();
            let _ = app.update(Message::Reveal(Page::SleepAndHibernate, entry.reveal.clone()));
            assert_eq!(app.place, Place::Page(Page::SleepAndHibernate));
            assert!(app.search_query.is_empty(), "the results close");
            assert!(app.power.is_outlined(modules::power::Row::KeepAwake));
            assert!(!app.power.is_outlined(modules::power::Row::KeepScreenOn));
            // With config names shown the row has no key line to show.
            app.prefs.show_config_names = true;
            let _ = app.update(Message::SearchChanged("keep awake".into()));
            let _ = app.settings_view();
        });
    }

    /// Battery and power is "Power mode" on a machine with no battery: the
    /// title, as its row is on Home and the group's page.
    #[test]
    fn battery_and_power_is_called_power_mode_without_a_battery() {
        app_in(|app| {
            app.place = Place::Page(Page::BatteryAndPower);
            app.power.render_fixture_battery(modules::power::BatteryFixture::OnBattery);
            assert_eq!(app.place_title_of(app.place), "Battery and power");
            app.power.render_fixture_battery(modules::power::BatteryFixture::NoBattery);
            assert_eq!(app.place_title_of(app.place), "Power mode");
            app.power.render_fixture_battery(modules::power::BatteryFixture::ServiceNotRunning);
            assert_eq!(app.place_title_of(app.place), "Battery and power", "not running is not 'no battery'");
            app.place = Place::Page(Page::Network);
            assert_eq!(app.place_title_of(app.place), "Network");
            for state in [
                modules::power::BatteryFixture::OnBattery,
                modules::power::BatteryFixture::Charging,
                modules::power::BatteryFixture::HeldAtALimit,
                modules::power::BatteryFixture::NoBattery,
                modules::power::BatteryFixture::ServiceNotRunning,
            ] {
                app.power.render_fixture_battery(state);
                app.place = Place::Page(Page::BatteryAndPower);
                assert!(app.header_actions(FontScale::default()).is_none(), "no button over the page");
                let _ = app.settings_view();
            }
        });
    }

    /// From 920 the sidebar is the person's choice; below, the rail on its
    /// own; and the choice is still there to come back to.
    #[test]
    fn below_920_the_sidebar_is_the_rail_and_the_persons_choice_returns_when_wider() {
        for (width, collapsed, shape) in [
            (1400.0, false, Shape::Full),
            (1400.0, true, Shape::Rail),
            (920.0, false, Shape::Full),
            (919.0, false, Shape::Rail),
            (860.0, false, Shape::Rail),
            (640.0, false, Shape::Rail),
            (640.0, true, Shape::Rail),
        ] {
            assert_eq!(sidebar_shape(width, collapsed), shape, "{width} wide, collapsed={collapsed}");
        }
        app_in(|app| {
            assert!(!app.prefs.sidebar_collapsed);
            let main = window::Id::unique();
            let _ = app.update(Message::WindowOpened(main));
            let _ = app.update(Message::WindowResized(main, Size::new(800.0, 600.0)));
            assert_eq!(app.shape(), Shape::Rail, "narrowed: the rail, with nothing chosen");
            assert!(!app.prefs.sidebar_collapsed, "the person's choice is not touched by the width");
            let _ = app.update(Message::WindowResized(main, Size::new(1200.0, 700.0)));
            assert_eq!(app.shape(), Shape::Full, "widened: their choice, which was the full sidebar");
            // Nothing the person has in hand is lost by resizing across 920
            // or 640, in either direction: the draft, the query, the place.
            {
                use modules::session::{Field, Tab};
                let _ = app.update(Message::Go(Place::Page(Page::Startup)));
                let _ = app.session.update(modules::session::Message::Added(Tab::Autostart));
                let _ = app.session.update(modules::session::Message::Changed(0, Field::Command, "waybar".into()));
                let _ = app.update(Message::SearchChanged("net".into()));
                for width in [1200.0, 900.0, 600.0, 900.0, 1200.0, 600.0, 1200.0, 919.0, 920.0, 639.0, 640.0] {
                    let _ = app.update(Message::WindowResized(main, Size::new(width, 700.0)));
                    assert_eq!(app.place, Place::Page(Page::Startup), "{width}: the place");
                    assert_eq!(app.search_query, "net", "{width}: the query");
                    assert!(app.has_pending(Page::Startup), "{width}: the draft");
                    assert!(app.pending().is_some(), "{width}: and its Apply bar");
                }
                app.search_query.clear();
                let _ = app.update(Message::WindowResized(main, Size::new(1200.0, 700.0)));
            }
            // The revert prompt is a window of its own: its size is not ours.
            let popup = window::Id::unique();
            app.revert_popup = Some(popup);
            let _ = app.update(Message::WindowResized(popup, Size::new(420.0, 190.0)));
            assert_eq!(app.shape(), Shape::Full);
        });
    }

    /// Under 640 there is no rail: the toggle, at the page's corner, lays the
    /// full sidebar over the page, and takes it away again.
    #[test]
    fn below_640_the_rail_hides_and_the_toggle_opens_the_sidebar_over_the_page() {
        assert_eq!(sidebar_shape(639.0, false), Shape::Hidden);
        assert_eq!(sidebar_shape(639.0, true), Shape::Hidden);
        assert_eq!(sidebar_shape(360.0, false), Shape::Hidden);
        app_in(|app| {
            let main = window::Id::unique();
            let _ = app.update(Message::WindowResized(main, Size::new(600.0, 700.0)));
            assert_eq!(app.shape(), Shape::Hidden);
            assert!(!app.sidebar_overlay);
            let _ = app.settings_view();
            let _ = app.update(Message::ToggleSidebar);
            assert!(app.sidebar_overlay, "the toggle opens it over the page");
            assert!(!app.prefs.sidebar_collapsed, "without changing what the person chose");
            let _ = app.settings_view();
            let _ = app.update(Message::ToggleSidebar);
            assert!(!app.sidebar_overlay, "and takes it away");
            // The rail's magnifier and typing reach the search field the same way.
            let _ = app.update(Message::SearchFromRail);
            assert!(app.sidebar_overlay);
            let _ = app.update(Message::ToggleSidebar);
            let _ = app.update(Message::WindowOpened(main));
            let _ = app.update(Message::SearchLetter(main, "w".into()));
            assert!(app.sidebar_overlay, "typing anywhere opens the sidebar that holds the search");
            assert_eq!(app.search_query, "w");
        });
    }

    /// A choice made in the overlaid sidebar, Escape, or a window wide
    /// enough to hold the sidebar again all put it away.
    #[test]
    fn choosing_a_place_or_escape_closes_the_overlaid_sidebar() {
        app_in(|app| {
            let main = window::Id::unique();
            let _ = app.update(Message::WindowResized(main, Size::new(700.0, 700.0)));
            let open = |app: &mut App| {
                let _ = app.update(Message::ToggleSidebar);
                assert!(app.sidebar_overlay);
            };
            open(app);
            let _ = app.update(Message::Go(Place::Group(Group::Power)));
            assert!(!app.sidebar_overlay, "a choice closes it");
            open(app);
            let _ = app.update(Message::ClearOrCancel);
            assert!(!app.sidebar_overlay, "Escape closes it");
            open(app);
            let _ = app.update(Message::ClearSearch);
            assert!(!app.sidebar_overlay, "Escape in the search field, with nothing typed, does too");
            // With something typed, the first Escape clears it, as everywhere.
            open(app);
            let _ = app.update(Message::SearchChanged("net".into()));
            let _ = app.update(Message::ClearOrCancel);
            assert!(app.search_query.is_empty() && app.sidebar_overlay);
            let _ = app.update(Message::ClearOrCancel);
            assert!(!app.sidebar_overlay);
            // A result chosen is a choice.
            open(app);
            let _ = app.update(Message::SearchChanged("network".into()));
            let _ = app.update(Message::SearchSubmit);
            assert!(!app.sidebar_overlay);
            assert_eq!(app.place, Place::Page(Page::Network));
            // Widening past 920 leaves nothing to lay over the page.
            open(app);
            let _ = app.update(Message::WindowResized(main, Size::new(1000.0, 700.0)));
            assert!(!app.sidebar_overlay);
            // Wide, the toggle is the person's choice and no overlay.
            let _ = app.update(Message::ToggleSidebar);
            assert!(app.prefs.sidebar_collapsed && !app.sidebar_overlay);
            let _ = app.update(Message::ToggleSidebar);
        });
    }

    /// Nothing is reachable in one shape only: in each, the sidebar's groups,
    /// the search, an Apply bar and the changes-waiting dot are drawn.
    #[test]
    fn every_shape_draws_with_changes_waiting_and_a_page_open() {
        app_in(|app| {
            use modules::session::{Field, Tab};
            let _ = app.session.update(modules::session::Message::Added(Tab::Autostart));
            let _ = app.session.update(modules::session::Message::Changed(0, Field::Command, "waybar".into()));
            app.place = Place::Page(Page::Startup);
            assert!(app.pending().is_some(), "an Apply bar is wanted");
            assert!(!app.waiting_groups().is_empty(), "and a dot");
            let main = window::Id::unique();
            for width in [1400.0, 900.0, 700.0, 500.0] {
                let _ = app.update(Message::WindowResized(main, Size::new(width, 700.0)));
                let _ = app.settings_view();
                if app.shape() != Shape::Full {
                    app.sidebar_overlay = true;
                    let _ = app.settings_view();
                    app.sidebar_overlay = false;
                }
            }
        });
    }

    /// The column the content sits in is at most 760 wide, with the same
    /// margin either side, at least 32 — in every width the window can be.
    #[test]
    fn the_content_column_is_at_most_760_with_32_either_side() {
        app_in(|_app| {
            let scale = FontScale::default();
            let gutter = density::row_gutter(scale);
            for width in [360.0_f32, 520.0, 700.0, 1000.0, 1400.0, 2400.0] {
                let mut element = centred(Space::new().width(Length::Fill).height(Length::Fixed(10.0)).into(), scale);
                let node = layout_of(&mut element, width);
                let capped = &node.children()[0];
                // The box hangs one gutter out on the left for the dot; the
                // hairlines, which are the column, start inside it.
                let (left, right) = (capped.bounds().x + gutter, width - (capped.bounds().x + capped.bounds().width));
                let column = width - left - right;
                assert!(column <= 760.01, "{width}: the column is {column}");
                assert!((left - right).abs() < 0.01, "{width}: margins {left} and {right}");
                assert!(left >= 32.0 - 0.01, "{width}: the margin is {left}");
                if width >= 1000.0 {
                    assert!((column - 760.0).abs() < 0.01, "{width}: wide enough to be 760, is {column}");
                }
            }
        });
    }

    /// A page that is called something else on this machine is called that
    /// everywhere it is named: the results and their trails too, not just
    /// the heading, Home and the group's page.
    #[test]
    fn power_mode_is_the_name_in_search_results_and_their_trails_too() {
        app_in(|app| {
            let trail = |app: &App, setting: bool| {
                plain_crumbs(result_places(Page::BatteryAndPower, setting), |p| app.place_title_of(p))
                    .into_iter()
                    .map(|c| c.label)
                    .collect::<Vec<_>>()
            };
            app.power.render_fixture_battery(modules::power::BatteryFixture::OnBattery);
            assert_eq!(trail(app, true), ["Power", "Battery and power"]);
            app.power.render_fixture_battery(modules::power::BatteryFixture::NoBattery);
            assert_eq!(trail(app, true), ["Power", "Power mode"], "a setting's trail");
            assert_eq!(trail(app, false), ["Power"]);
            assert_eq!(app.place_title_of(Place::Page(Page::BatteryAndPower)), "Power mode", "a result's own row");
            let _ = app.update(Message::SearchChanged("power mode".into()));
            let _ = app.results_view(FontScale::default());
        });
    }

    /// A preferences file that will not load is not written over, so the
    /// sidebar's choice cannot be kept: it still takes effect for this
    /// session, and the person is told once, in plain words, until a save
    /// works again.
    #[test]
    fn a_sidebar_choice_that_cannot_be_saved_still_applies_and_is_told_once() {
        app_in(|app| {
            std::fs::create_dir_all(prefs::path().parent().unwrap()).unwrap();
            std::fs::write(prefs::path(), "show_config_names = \"perhaps\"").unwrap();
            assert_eq!(app.sidebar_notice, Notice::None);
            let _ = app.update(Message::ToggleSidebar);
            assert!(app.prefs.sidebar_collapsed, "it still collapses for this session");
            assert_eq!(app.sidebar_notice, Notice::Shown);
            assert_eq!(app.prefs_error, None, "the Advanced page's own error is its own");
            assert_eq!(SIDEBAR_NOT_SAVED, "Couldn't save your sidebar choice. Your Settings preferences file can't be changed.");
            assert!(!SIDEBAR_NOT_SAVED.contains('/') && !SIDEBAR_NOT_SAVED.contains(".toml"), "no file path");
            // Dismissed: gone, and a further failing toggle does not bring it back.
            let _ = app.update(Message::DismissSidebarNotice);
            assert_eq!(app.sidebar_notice, Notice::Dismissed);
            let _ = app.update(Message::ToggleSidebar);
            assert!(!app.prefs.sidebar_collapsed, "it still works");
            assert_eq!(app.sidebar_notice, Notice::Dismissed, "told once");
            // The magnifier expands through the other path, same rules.
            app.prefs.sidebar_collapsed = true;
            let _ = app.update(Message::SearchFromRail);
            assert!(!app.prefs.sidebar_collapsed);
            assert_eq!(app.sidebar_notice, Notice::Dismissed);
            // The file is readable again: the next save works, and forgets
            // both the line and that it was dismissed.
            std::fs::remove_file(prefs::path()).unwrap();
            let _ = app.update(Message::ToggleSidebar);
            assert_eq!(app.sidebar_notice, Notice::None);
            assert!(prefs::path().is_file(), "and it was written");
            // So the next failure is told again.
            std::fs::write(prefs::path(), "show_config_names = \"perhaps\"").unwrap();
            let _ = app.update(Message::ToggleSidebar);
            assert_eq!(app.sidebar_notice, Notice::Shown);
        });
    }

    /// The band is a least height and not a fixed one: in a narrow window
    /// and at a large font scale the sentence wraps beside the button and the
    /// band grows to hold it, with every part of it inside the band.
    #[test]
    fn the_sidebar_notice_grows_to_hold_its_sentence_when_it_wraps() {
        fn inside(node: &iced::advanced::layout::Node) -> bool {
            let (w, h) = (node.bounds().width, node.bounds().height);
            node.children().iter().all(|c| {
                let b = c.bounds();
                b.x >= -0.01 && b.y >= -0.01 && b.x + b.width <= w + 0.01 && b.y + b.height <= h + 0.01 && inside(c)
            })
        }
        app_in(|_app| {
            // Room to spare at 100%: the least height, the Apply bar's.
            let scale = FontScale(1.0);
            let mut roomy = notice_band(scale);
            let node = layout_of(&mut roomy, 1100.0);
            assert!((node.bounds().height - 64.0).abs() < 0.01, "{}", node.bounds().height);
            assert!(inside(&node));
            // Narrow and large: taller than the least, nothing outside it.
            let scale = FontScale(1.6);
            let mut cramped = notice_band(scale);
            let node = layout_of(&mut cramped, 500.0);
            assert!(node.bounds().height > 64.0 * 1.6 + 1.0, "{} is not taller than the least", node.bounds().height);
            assert!(inside(&node), "something is laid out past the band");
            // And the same narrow width at 100% wraps too.
            let mut narrow = notice_band(FontScale(1.0));
            let node = layout_of(&mut narrow, 500.0);
            assert!(node.bounds().height > 64.0 + 1.0, "{}", node.bounds().height);
            assert!(inside(&node));
        });
    }

    /// The power module is told when Battery and power is the open page, by
    /// every way the place changes: its day of history is read for no other.
    #[test]
    fn the_power_module_is_told_when_battery_and_power_opens_and_when_it_closes() {
        app_in(|app| {
            app.power.render_fixture_battery(modules::power::BatteryFixture::OnBattery);
            assert!(!app.power.is_viewing());
            let _ = app.update(Message::Go(Place::Page(Page::Network)));
            assert!(!app.power.is_viewing());
            let _ = app.update(Message::Go(Place::Page(Page::BatteryAndPower)));
            assert!(app.power.is_viewing());
            let _ = app.update(Message::Go(Place::Home));
            assert!(!app.power.is_viewing());
            let _ = app.update(Message::Reveal(Page::BatteryAndPower, vec![Message::Noop]));
            assert!(app.power.is_viewing());
            let _ = app.update(Message::Back);
            assert!(!app.power.is_viewing(), "up to the group's page");
            let _ = app.update(Message::ExternalRequest(ipc::Signal::ShowScreen("power".into())));
            assert!(app.power.is_viewing(), "`--screen power` while a window is open");
            let _ = app.update(Message::Go(Place::Page(Page::SleepAndHibernate)));
            assert!(!app.power.is_viewing(), "the Sleep page shows no history");
        });
    }

    /// Nothing links from Battery and power until three rows would be on
    /// it; a link to a page of two is a detour.
    #[test]
    fn there_is_no_more_power_settings_row_while_fewer_than_three_rows_would_be_on_it() {
        assert!(Page::BatteryAndPower.children().is_empty());
        app_in(|app| assert!(app.foot_links(Page::BatteryAndPower).is_empty()));
    }

    /// The Sleep page links its sub-page from the foot of its own list, and
    /// a draft on the sub-page is followed to by the dot.
    #[test]
    fn sleep_and_hibernate_links_more_sleep_settings_from_its_foot() {
        app_in(|app| {
            assert_eq!(app.foot_links(Page::SleepAndHibernate), vec![(Page::MoreSleepSettings, false)]);
            assert_eq!(Place::Page(Page::MoreSleepSettings).up(), Some(Place::Page(Page::SleepAndHibernate)));
        });
    }

    /// Home and a group's page are link rows and nothing else.
    #[test]
    fn home_and_group_pages_draw_without_a_pending_bar() {
        crate::modules::with_temp_env(|_dir| {
            let (mut app, _) = App::new();
            for place in std::iter::once(Place::Home).chain(Group::ALL.into_iter().map(Place::Group)) {
                app.place = place;
                assert!(app.pending().is_none(), "{place:?} has no controls, so nothing to apply");
                let _ = app.settings_view();
            }
        });
    }
}

#[cfg(test)]
mod search_tests {
    use super::*;

    fn entry(label: &'static str, key: &'static str) -> SearchEntry<Message> {
        SearchEntry { label, key, value: None, shown: None, reveal: vec![Message::Noop] }
    }

    fn app_in<T>(f: impl FnOnce(&mut App) -> T) -> T {
        crate::modules::with_temp_env(|_dir| {
            let (mut app, _) = App::new();
            f(&mut app)
        })
    }

    /// A regression pin of the palette's behaviour, not a new rule: pages
    /// first, then settings, was how the palette listed them and what
    /// Enter took; the results keep it.
    /// The row Enter would open is the first, and it is drawn held as if
    /// under the pointer — so Enter's choice is seen before it is made.
    /// Measured in pixels: the first row's middle is not the page's
    /// background, the second's is.
    #[test]
    fn the_result_enter_opens_is_drawn_held_and_no_other_is() {
        app_in(|app| {
            let _ = app.update(Message::SearchChanged("e".into()));
            assert!(app.results().pages.len() >= 2, "two rows at least");
            let pixmap = render::pixels(app, 1100.0, 760.0, 1.0);
            let at = |x: u32, y: u32| pixmap.pixel(x, y).map(|p| (p.red(), p.green(), p.blue())).unwrap();
            let background = at(1070, 740);
            assert_ne!(at(640, 144), background, "the first row is held");
            assert_eq!(at(640, 208), background, "the second is not");
            assert_eq!(app.results().first().map(|m| matches!(m, Message::Go(_))), Some(true), "and it is what Enter takes");
        });
    }

    #[test]
    fn pages_match_before_settings() {
        app_in(|app| {
            let _ = app.update(Message::SearchChanged("keyboard".into()));
            let results = app.results();
            assert!(!results.pages.is_empty());
            assert!(!results.settings.is_empty(), "the catalog has keyboard settings too");
            // Enter takes a page while one matches, never a setting first.
            assert!(matches!(results.first(), Some(Message::Go(Place::Page(_)))));
        });
    }

    #[test]
    fn an_everyday_word_finds_its_page_through_the_shell() {
        app_in(|app| {
            let _ = app.update(Message::SearchChanged("lid".into()));
            assert_eq!(app.results().pages.first(), Some(&Page::SleepAndHibernate));
        });
    }

    /// Someone pasting a config name from a guide lands on the setting,
    /// shown by its name, with config names hidden; with them shown it is
    /// listed as the key it is.
    #[test]
    fn a_config_name_finds_its_setting_by_name_unless_names_are_shown() {
        app_in(|app| {
            let _ = app.update(Message::SearchChanged("gaps_in".into()));

            app.prefs.show_config_names = false;
            let hidden = app.results();
            assert!(hidden.keys.is_empty(), "no key = value lines with names hidden");
            assert!(
                hidden.settings.iter().any(|(_, e)| e.key == "general:gaps_in"),
                "{:?}",
                hidden.settings.iter().map(|(_, e)| e.key).collect::<Vec<_>>()
            );

            app.prefs.show_config_names = true;
            assert!(app.results().keys.iter().any(|(_, e)| e.key == "general:gaps_in"));
            // And one found by its label is a row once, not again as a key.
            let _ = app.update(Message::SearchChanged("gaps".into()));
            let shown = app.results();
            assert!(shown.keys.iter().all(|(_, k)| !shown.settings.iter().any(|(_, e)| e.key == k.key)));
        });
    }

    #[test]
    fn a_result_names_its_place_as_a_breadcrumb() {
        let titles = |places: Vec<Place>| plain_crumbs(places, |p| p.title().to_string()).into_iter().map(|c| c.label).collect::<Vec<_>>();
        // A setting on a sub-page: the group, the page above, then the page.
        assert_eq!(
            titles(result_places(Page::NightLight, true)),
            ["Devices", "Displays", "Night light"]
        );
        // A page is named by what it sits under.
        assert_eq!(titles(result_places(Page::SleepAndHibernate, false)), ["Power"]);
        // And none of it is a link: the row is what opens.
        assert!(plain_crumbs(result_places(Page::NightLight, true), |p| p.title().to_string()).iter().all(|c| c.on_press.is_none()));
    }

    #[test]
    fn while_results_show_no_sidebar_row_is_selected() {
        app_in(|app| {
            let _ = app.update(Message::Go(Place::Page(Page::Displays)));
            assert_eq!(app.sidebar_selection(), Some(SidebarRow::Group(Group::Devices)));
            let _ = app.update(Message::SearchChanged("x".into()));
            assert_eq!(app.sidebar_selection(), None);
        });
    }

    /// The first half is the new behaviour (Enter opens the page and
    /// closes the search). The ordering half, page then setting then key,
    /// is a regression pin of what the palette's Enter took.
    #[test]
    fn enter_opens_the_first_result() {
        app_in(|app| {
            let _ = app.update(Message::SearchChanged("lid".into()));
            let _ = app.update(Message::SearchSubmit);
            assert_eq!(app.place, Place::Page(Page::SleepAndHibernate));
            assert!(!app.searching(), "opening a result closes the search");
        });
        // The order Enter takes: a page, then a setting, then a key.
        let setting = (Page::KeyboardAndMouse, entry("Natural scroll", "input:natural_scroll"));
        let key = (Page::Advanced, entry("Other", "misc:other"));
        let page_first = Results { pages: vec![Page::Network], settings: vec![setting.clone()], keys: vec![] };
        assert!(matches!(page_first.first(), Some(Message::Go(Place::Page(Page::Network)))));
        let setting_first = Results { pages: vec![], settings: vec![setting], keys: vec![key.clone()] };
        assert!(matches!(setting_first.first(), Some(Message::Reveal(Page::KeyboardAndMouse, _))));
        let key_only = Results { pages: vec![], settings: vec![], keys: vec![key] };
        assert!(matches!(key_only.first(), Some(Message::Reveal(Page::Advanced, _))));
    }

    /// An IPC hand-off to a place closes an open search, as `Go` does —
    /// or its results would hide the place just asked for.
    #[test]
    fn a_hand_off_from_another_launch_clears_an_open_search() {
        app_in(|app| {
            let _ = app.update(Message::SearchChanged("lid".into()));
            let _ = app.update(Message::ExternalRequest(ipc::Signal::ShowScreen("network".into())));
            assert_eq!(app.place, Place::Page(Page::Network));
            assert!(!app.searching());
        });
    }

    /// Shift+j is `J`: the letter comes from the press's text, which the
    /// shifted key produced, and not from `key`, which is the unmodified
    /// `j`. Only a bare letter or digit starts a search.
    #[test]
    fn a_letter_typed_with_no_field_focused_starts_a_search_with_that_letter_as_typed() {
        let id = window::Id::unique();
        let ignored = iced::event::Status::Ignored;
        let j = || Key::Character("j".into());
        let letter = |key: Key, modifiers, text: Option<&str>, status| match window_event(key_event(key, modifiers, text), status, id, false) {
            Some(Message::SearchLetter(_, l)) => Some(l),
            _ => None,
        };
        assert_eq!(letter(j(), keyboard::Modifiers::SHIFT, Some("J"), ignored).as_deref(), Some("J"));
        assert_eq!(letter(j(), keyboard::Modifiers::empty(), Some("j"), ignored).as_deref(), Some("j"));
        // Chords, named keys, text of their own, and a press a field took
        // are not a search.
        assert!(letter(j(), keyboard::Modifiers::ALT, Some("j"), ignored).is_none());
        assert!(letter(j(), keyboard::Modifiers::CTRL, Some("j"), ignored).is_none());
        assert!(letter(Key::Named(key::Named::Enter), keyboard::Modifiers::empty(), Some("\r"), ignored).is_none());
        assert!(letter(Key::Named(key::Named::Space), keyboard::Modifiers::empty(), Some(" "), ignored).is_none());
        assert!(letter(j(), keyboard::Modifiers::empty(), None, ignored).is_none());
        assert!(letter(j(), keyboard::Modifiers::empty(), Some("jk"), ignored).is_none());
        assert!(letter(j(), keyboard::Modifiers::empty(), Some("j"), iced::event::Status::Captured).is_none());
        // The letter lands in the field, after what is there — and only
        // when it came from the main window: the revert countdown's keys
        // are not a search.
        app_in(|app| {
            let main = window::Id::unique();
            app.main_window = Some(main);
            let _ = app.update(Message::SearchLetter(window::Id::unique(), "x".into()));
            assert_eq!(app.search_query, "", "another window's key");
            let _ = app.update(Message::SearchLetter(main, "J".into()));
            assert_eq!(app.search_query, "J");
        });
    }

    fn key_event(key: Key, modifiers: keyboard::Modifiers, text: Option<&str>) -> iced::Event {
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            modified_key: key.clone(),
            key,
            physical_key: keyboard::key::Physical::Unidentified(keyboard::key::NativeCode::Unidentified),
            location: keyboard::Location::Standard,
            modifiers,
            text: text.map(Into::into),
            repeat: false,
        })
    }

    /// A built window the test can press things in: the whole of
    /// `settings_view` at the size of the approved pictures.
    struct Window<'a> {
        ui: iced_runtime::user_interface::UserInterface<'a, Message, iced::Theme, iced::Renderer>,
        renderer: iced::Renderer,
    }

    /// The statuses iced gave each event, and the messages the view sent.
    fn drive(
        window: &mut Window<'_>,
        events: &[iced::Event],
        at: iced::Point,
    ) -> (Vec<iced::event::Status>, Vec<Message>) {
        let mut sent = Vec::new();
        let (_, statuses) = window.ui.update(
            events,
            iced::mouse::Cursor::Available(at),
            &mut window.renderer,
            &mut iced_runtime::core::clipboard::Null,
            &mut sent,
        );
        (statuses, sent)
    }

    /// Builds `app`'s window. It borrows the app, so it is dropped before
    /// the app is changed.
    fn window_of(app: &App) -> Window<'_> {
        window_sized(app, iced::Size::new(1100.0, 760.0))
    }

    /// The same at any size.
    fn window_sized(app: &App, size: iced::Size) -> Window<'_> {
        let mut renderer = iced::Renderer::Secondary(iced_tiny_skia::Renderer::new(iced::Font::DEFAULT, iced::Pixels(14.0)));
        let ui = iced_runtime::user_interface::UserInterface::build(
            app.settings_view(),
            size,
            iced_runtime::user_interface::Cache::default(),
            &mut renderer,
        );
        Window { ui, renderer }
    }

    /// What the pointer shows over `at`: Pointer over a link row, and
    /// nothing special over empty space.
    fn pointer_over(window: &mut Window<'_>, at: iced::Point) -> iced::mouse::Interaction {
        let (state, _) = window.ui.update(
            &[iced::Event::Mouse(iced::mouse::Event::CursorMoved { position: at })],
            iced::mouse::Cursor::Available(at),
            &mut window.renderer,
            &mut iced_runtime::core::clipboard::Null,
            &mut Vec::new(),
        );
        match state {
            iced_runtime::user_interface::State::Updated { mouse_interaction, .. } => mouse_interaction,
            iced_runtime::user_interface::State::Outdated => iced::mouse::Interaction::None,
        }
    }

    /// The sidebar laid over the page owns the pointer over its whole box
    /// and the scrim owns it everywhere else: a press on the sidebar's blank
    /// space reaches nothing under it, a press beside it only closes it, and
    /// hovering over the page never shows the page's own controls — while
    /// the sidebar's rows still work.
    #[test]
    fn the_overlaid_sidebar_and_its_scrim_keep_every_press_and_hover_from_the_page() {
        app_in(|app| {
            // A page with controls everywhere: Startup's draft, a link row
            // under the sidebar's blank space and a button beside it.
            use modules::session::{Field, Tab};
            let _ = app.session.update(modules::session::Message::Added(Tab::Autostart));
            let _ = app.session.update(modules::session::Message::Changed(0, Field::Command, "waybar".into()));
            let main = window::Id::unique();
            let _ = app.update(Message::WindowResized(main, Size::new(600.0, 760.0)));
            let _ = app.update(Message::Go(Place::Page(Page::Startup)));
            let size = iced::Size::new(600.0, 760.0);
            let grid = |xs: std::ops::Range<u32>, ys: std::ops::Range<u32>| -> Vec<iced::Point> {
                ys.step_by(12).flat_map(|y| xs.clone().step_by(12).map(move |x| iced::Point::new(x as f32, y as f32))).collect()
            };
            let beside = grid(240..596, 90..690);
            let blank = grid(4..228, 420..740);
            // Without the overlay the page does have controls to hit here.
            let (under_reaches, pointer_points) = {
                let mut page = window_sized(app, size);
                let mut sent_any = false;
                let mut pointers = Vec::new();
                for at in beside.iter().chain(blank.iter()) {
                    let (_, sent) = drive(&mut page, &left_press(), *at);
                    sent_any |= sent.iter().any(|m| matches!(m, Message::Session(_)));
                    if pointer_over(&mut page, *at) == iced::mouse::Interaction::Pointer {
                        pointers.push(*at);
                    }
                }
                (sent_any, pointers)
            };
            assert!(under_reaches, "the page has something to press under the sidebar's area, or this proves nothing");
            assert!(!pointer_points.is_empty());

            let _ = app.update(Message::ToggleSidebar);
            assert!(app.sidebar_overlay);
            // Presses on the sidebar's blank space send nothing at all.
            for at in &blank {
                let mut window = window_sized(app, size);
                let (_, sent) = drive(&mut window, &left_press(), *at);
                assert!(sent.is_empty(), "a press at {at:?} sent {sent:?}");
            }
            // A press beside it sends the close and nothing else.
            for at in &beside {
                let mut window = window_sized(app, size);
                let (_, sent) = drive(&mut window, &left_press(), *at);
                assert!(sent.iter().all(|m| matches!(m, Message::CloseSidebar)), "a press at {at:?} sent {sent:?}");
                assert!(!sent.is_empty(), "a press at {at:?} sent nothing: the sidebar would stay open");
            }
            // The page's own controls show no pointer through either.
            let mut window = window_sized(app, size);
            for at in &pointer_points {
                assert_ne!(pointer_over(&mut window, *at), iced::mouse::Interaction::Pointer, "{at:?}");
            }
            // And the sidebar's own rows still work.
            let mut window = window_sized(app, size);
            let (_, sent) = drive(&mut window, &left_press(), iced::Point::new(100.0, 220.0));
            assert!(matches!(sent.as_slice(), [Message::Go(Place::Group(Group::Power))]), "{sent:?}");
            let (_, sent) = drive(&mut window, &left_press(), iced::Point::new(100.0, 88.0));
            assert!(matches!(sent.as_slice(), [Message::Go(Place::Home)]), "{sent:?}");
        });
    }

    /// At a width the column does not fill, the Apply bar's content stops
    /// where the column does, with the band still running to both edges.
    #[test]
    fn the_apply_bar_stops_where_the_column_does_even_in_a_narrow_window() {
        app_in(|app| {
            use modules::session::{Field, Tab};
            let _ = app.session.update(modules::session::Message::Added(Tab::Autostart));
            let _ = app.session.update(modules::session::Message::Changed(0, Field::Command, "waybar".into()));
            let main = window::Id::unique();
            for (width, scale_check) in [(600.0_f32, true), (1100.0, false)] {
                let _ = app.update(Message::WindowResized(main, Size::new(width, 760.0)));
                let _ = app.update(Message::Go(Place::Page(Page::Startup)));
                let pixmap = render::pixels(app, width, 760.0, 1.0);
                let at = |x: u32, y: u32| pixmap.pixel(x, y).map(|p| (p.red(), p.green(), p.blue())).unwrap();
                let y = 735;
                let band = at(width as u32 - 2, y);
                let pane_left = if scale_check { 0 } else { SIDEBAR_WIDTH as u32 };
                assert_eq!(at(pane_left + 2, y), band, "{width}: the band runs to the pane's left edge");
                // Rightmost pixel that is not the band: the Apply button's edge.
                let last = (0..width as u32 - 1).rev().find(|x| at(*x, y) != band).expect("a button");
                let gutter = density::row_gutter(FontScale::default());
                let pane = width - pane_left as f32;
                // 32 and the gutter in from the pane's right edge, and 4 more for the bar's own padding.
                let limit = width - (32.0 + gutter) - 4.0 + 1.0;
                assert!(last as f32 <= limit, "{width} ({pane} pane): the button ends at {last}, past {limit}");
            }
        });
    }

    /// The first message a press at any of `points` sends that `is`, if one does.
    fn press_finds(
        app: &App,
        size: iced::Size,
        points: impl Iterator<Item = iced::Point>,
        is: impl Fn(&Message) -> bool,
    ) -> Option<iced::Point> {
        let mut window = window_sized(app, size);
        points.into_iter().find(|at| drive(&mut window, &left_press(), *at).1.iter().any(&is))
    }

    fn foot(size: iced::Size, from: f32, to: f32) -> impl Iterator<Item = iced::Point> {
        let (w, h) = (size.width, size.height);
        ((h - to) as u32..(h - from) as u32)
            .step_by(6)
            .flat_map(move |y| ((w / 3.0) as u32..w as u32).step_by(8).map(move |x| iced::Point::new(x as f32, y as f32)))
    }

    /// The failed save is a band at the foot of every place, in every shape
    /// of the sidebar, until it is dismissed or a save works; with an Apply
    /// bar the two are both drawn, the line above, and Apply still works.
    #[test]
    fn the_sidebar_notice_is_a_band_at_the_foot_of_every_place_in_every_shape() {
        let is_dismiss = |m: &Message| matches!(m, Message::DismissSidebarNotice);
        app_in(|app| {
            let main = window::Id::unique();
            for (width, shape) in [(1100.0, Shape::Full), (800.0, Shape::Rail), (500.0, Shape::Hidden)] {
                let size = iced::Size::new(width, 760.0);
                let _ = app.update(Message::WindowResized(main, Size::new(width, 760.0)));
                assert_eq!(app.shape(), shape);
                app.sidebar_notice = Notice::None;
                for place in [Place::Home, Place::Group(Group::Power), Place::Page(Page::Network)] {
                    app.place = place;
                    assert!(press_finds(app, size, foot(size, 0.0, 64.0), is_dismiss).is_none(), "{width}: none yet");
                    app.sidebar_notice = Notice::Shown;
                    assert!(
                        press_finds(app, size, foot(size, 0.0, 64.0), is_dismiss).is_some(),
                        "{width} {place:?}: a Dismiss in the band at the foot"
                    );
                    app.sidebar_notice = Notice::Dismissed;
                    assert!(press_finds(app, size, foot(size, 0.0, 64.0), is_dismiss).is_none(), "{width}: dismissed is gone");
                    app.sidebar_notice = Notice::None;
                }
            }
        });
    }

    #[test]
    fn with_changes_waiting_the_sidebar_notice_sits_above_the_apply_bar_and_both_work() {
        let is_dismiss = |m: &Message| matches!(m, Message::DismissSidebarNotice);
        let is_apply = |m: &Message| matches!(m, Message::Session(_));
        app_in(|app| {
            use modules::session::{Field, Tab};
            let _ = app.session.update(modules::session::Message::Added(Tab::Autostart));
            let _ = app.session.update(modules::session::Message::Changed(0, Field::Command, "waybar".into()));
            app.place = Place::Page(Page::Startup);
            app.open_tabs();
            app.sidebar_notice = Notice::Shown;
            let main = window::Id::unique();
            let size = iced::Size::new(1100.0, 760.0);
            let _ = app.update(Message::WindowResized(main, Size::new(1100.0, 760.0)));
            // The lowest 64 is the Apply bar, the 64 above it the notice.
            assert!(press_finds(app, size, foot(size, 0.0, 64.0), is_apply).is_some(), "Apply in the lowest band");
            assert!(press_finds(app, size, foot(size, 0.0, 64.0), is_dismiss).is_none(), "and no Dismiss there");
            assert!(press_finds(app, size, foot(size, 66.0, 128.0), is_dismiss).is_some(), "Dismiss in the band above");
            assert!(press_finds(app, size, foot(size, 66.0, 128.0), is_apply).is_none(), "and no Apply there");
            // Dismissed, the Apply bar keeps its place.
            app.sidebar_notice = Notice::Dismissed;
            assert!(press_finds(app, size, foot(size, 0.0, 64.0), is_apply).is_some());
            assert!(press_finds(app, size, foot(size, 66.0, 128.0), is_apply).is_none());
        });
    }

    fn left_press() -> [iced::Event; 2] {
        [
            iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)),
            iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)),
        ]
    }

    /// Whether pressing along the title row reaches the page's own
    /// controls: Keyboard shortcuts' header buttons send
    /// `Message::Shortcuts`, and results never do.
    fn page_is_drawn(app: &App) -> bool {
        let mut window = window_of(app);
        let mut reached = false;
        for y in (40..120).step_by(6) {
            for x in (700..1090).step_by(10) {
                let (_, sent) = drive(&mut window, &left_press(), iced::Point::new(x as f32, y as f32));
                reached |= sent.iter().any(|m| matches!(m, Message::Shortcuts(_)));
            }
        }
        reached
    }

    /// The field is at the top of the sidebar: pressing it focuses it, so
    /// it will capture the next Escape, as it does when someone has typed.
    fn focus_the_search_field(window: &mut Window<'_>) {
        let _ = drive(window, &left_press(), iced::Point::new(150.0, 34.0));
    }

    /// Text in the field puts results where the page was, and Escape —
    /// through the field that is focused and captures it, as it is when
    /// results show — clears the field and puts the page back. The place
    /// is never touched underneath.
    #[test]
    fn text_in_the_field_replaces_the_page_with_results_and_escape_puts_the_page_back() {
        crate::modules::with_temp_env(|_dir| {
            let (mut app, _) = App::new();
            app.main_window = Some(window::Id::unique());
            let _ = app.update(Message::Go(Place::Page(Page::KeyboardShortcuts)));
            assert!(page_is_drawn(&app), "the page is drawn before anyone searches");

            let _ = app.update(Message::SearchChanged("lid".into()));
            assert!(app.searching());
            assert_eq!(results_title(&app.search_query), "Results for \"lid\"");
            assert!(!page_is_drawn(&app), "the page's own controls are gone while results show");
            // And what is there instead is the results: pressing the first
            // row opens the page "lid" found.
            let mut window = window_of(&app);
            let (_, sent) = drive(&mut window, &left_press(), iced::Point::new(500.0, 144.0));
            drop(window);
            assert!(
                sent.iter().any(|m| matches!(m, Message::Go(Place::Page(Page::SleepAndHibernate)))),
                "the first row of the results is drawn where the page's first row would be"
            );

            // Escape, the real way: the focused field takes it, so the
            // status is Captured, and that is what reaches the shell.
            let mut window = window_of(&app);
            focus_the_search_field(&mut window);
            let escape = key_event(Key::Named(key::Named::Escape), keyboard::Modifiers::empty(), None);
            let (statuses, _) = drive(&mut window, std::slice::from_ref(&escape), iced::Point::new(150.0, 34.0));
            assert_eq!(statuses, [iced::event::Status::Captured], "a focused field captures Escape");
            let message = window_event(escape.clone(), statuses[0], window::Id::unique(), false).expect("a captured Escape reaches the shell");
            drop(window);
            let _ = app.update(message);
            assert!(!app.searching());
            assert_eq!(app.place, Place::Page(Page::KeyboardShortcuts), "the place that was on screen is back");
            assert!(page_is_drawn(&app), "and so is its page");
        });
    }

    /// The same press with nothing in the field changes nothing — it is not
    /// `ClearOrCancel`, so a draft waiting on the page stays — and a press
    /// nothing took is left to `keyboard::listen`.
    #[test]
    fn escape_in_a_field_with_no_query_changes_nothing() {
        crate::modules::with_temp_env(|_dir| {
            use modules::session::{Field, Tab};
            let (mut app, _) = App::new();
            let _ = app.update(Message::Go(Place::Page(Page::Startup)));
            let _ = app.session.update(modules::session::Message::Added(Tab::Autostart));
            let _ = app.session.update(modules::session::Message::Changed(0, Field::Command, "waybar".into()));
            assert!(app.pending().is_some());

            let mut window = window_of(&app);
            focus_the_search_field(&mut window);
            let escape = key_event(Key::Named(key::Named::Escape), keyboard::Modifiers::empty(), None);
            let (statuses, _) = drive(&mut window, std::slice::from_ref(&escape), iced::Point::new(150.0, 34.0));
            let message = window_event(escape.clone(), statuses[0], window::Id::unique(), false);
            drop(window);
            if let Some(message) = message {
                let _ = app.update(message);
            }
            assert_eq!(app.place, Place::Page(Page::Startup));
            assert!(!app.searching());
            assert!(app.pending().is_some(), "the draft is still waiting: Escape here was not ClearOrCancel");
            // An Escape no widget took is `ClearOrCancel`'s, through
            // `keyboard::listen`; the event listener leaves it alone.
            assert!(window_event(escape, iced::event::Status::Ignored, window::Id::unique(), false).is_none());
        });
    }

    /// While a chord is being recorded every key is the recorder's, Escape
    /// included — it cancels the recording, as it always has — so none of
    /// the shell's own listeners run.
    #[test]
    fn no_key_listener_runs_while_a_key_recorder_is_capturing() {
        crate::modules::with_temp_env(|_dir| {
            let (mut app, _) = App::new();
            assert!(app.key_subscriptions().is_some(), "the shell listens for its keys normally");
            app.shortcuts.render_fixture(true);
            assert!(app.shortcuts.is_capturing());
            assert!(app.key_subscriptions().is_none(), "no listener while a chord is recorded");
        });
    }

    /// The layout of `element` at `width`.
    fn layout_of(element: &mut Element<'_, Message>, width: f32) -> iced::advanced::layout::Node {
        use iced::advanced::layout::Limits;
        use iced::advanced::widget::Tree;
        let renderer = iced::Renderer::Secondary(iced_tiny_skia::Renderer::new(iced::Font::DEFAULT, iced::Pixels(14.0)));
        let mut tree = Tree::new(element.as_widget());
        element.as_widget_mut().layout(&mut tree, &renderer, &Limits::new(iced::Size::ZERO, iced::Size::new(width, 4000.0)))
    }

    /// The one row a query that finds nothing gets is drawn: one child of
    /// the list, a row tall — where a result list has rows and rules.
    #[test]
    fn nothing_found_is_one_plain_row_that_is_drawn() {
        app_in(|app| {
            let _ = app.update(Message::SearchChanged("zzzzqq".into()));
            let results = app.results();
            assert!(results.pages.is_empty() && results.settings.is_empty() && results.keys.is_empty());
            assert_eq!(nothing_matches(&app.search_query), "Nothing matches \"zzzzqq\"");
            assert!(results.first().is_none(), "Enter has nothing to take");
            {
                let mut nothing = app.results_view(FontScale::default());
                let node = layout_of(&mut nothing, 760.0);
                assert_eq!(node.children().len(), 1, "one row and no rule");
                assert!(node.bounds().height >= 64.0, "a row's height, not an empty list: {}", node.bounds().height);
            }

            let _ = app.update(Message::SearchChanged("gaps".into()));
            let mut found = app.results_view(FontScale::default());
            assert!(layout_of(&mut found, 760.0).children().len() > 1, "results are several rows");
        });
    }

    // --- the shell around a dialog ---------------------------------------------------
    //
    // No module has a dialog of its own yet, so these use `dialog::stub`: a
    // page (Startup) with a card holding one field and a verb that can be
    // pressed once something is typed.

    use crate::dialog::stub::{StubDialog, StubMessage};
    use hyprforge_ui::widgets::DialogKey;

    /// An app on Startup with the stub dialog open.
    fn with_dialog<T>(f: impl FnOnce(&mut App) -> T) -> T {
        app_in(|app| {
            app.main_window = Some(window::Id::unique());
            app.stub_dialog = StubDialog::on(Page::Startup);
            let _ = app.update(Message::Go(Place::Page(Page::Startup)));
            let _ = app.update(Message::Stub(StubMessage::Open));
            assert!(app.dialog_open());
            f(app)
        })
    }

    fn escape() -> iced::Event {
        key_event(Key::Named(key::Named::Escape), keyboard::Modifiers::empty(), None)
    }

    fn enter() -> iced::Event {
        key_event(Key::Named(key::Named::Enter), keyboard::Modifiers::empty(), None)
    }

    #[test]
    fn while_a_dialog_is_open_escape_cancels_it_whether_or_not_a_field_took_the_key() {
        use iced::event::Status::{Captured, Ignored};
        for status in [Captured, Ignored] {
            with_dialog(|app| {
                let message = window_event(escape(), status, window::Id::unique(), true).expect("Escape means something to a dialog");
                assert!(matches!(message, Message::DialogKey(DialogKey::Cancel)), "{status:?}: and not ClearSearch");
                let _ = app.update(message);
                assert!(!app.dialog_open(), "{status:?}");
                assert_eq!(app.stub_dialog.cancelled, 1);
            });
        }
        // The shortcut grammar says nothing then, or one Escape would cancel twice.
        assert!(key_message(&Key::Named(key::Named::Escape), keyboard::Modifiers::empty(), true).is_none());
        // And with no dialog open it is what it always was.
        assert!(matches!(
            key_message(&Key::Named(key::Named::Escape), keyboard::Modifiers::empty(), false),
            Some(Message::ClearOrCancel)
        ));
    }

    #[test]
    fn while_a_dialog_is_open_enter_confirms_only_when_the_verb_can_be_pressed() {
        use iced::event::Status::{Captured, Ignored};
        let id = window::Id::unique();
        assert!(matches!(window_event(enter(), Ignored, id, true), Some(Message::DialogKey(DialogKey::Confirm))));
        assert!(window_event(enter(), Captured, id, true).is_none(), "a field that took Enter keeps it");
        with_dialog(|app| {
            // Nothing typed: the verb is drawn and cannot be pressed.
            assert!(app.open_dialog().expect("open").confirm.is_none());
            let _ = app.update(Message::DialogKey(DialogKey::Confirm));
            assert!(app.dialog_open(), "Enter did nothing");
            assert_eq!(app.stub_dialog.confirmed, 0);
            let _ = app.update(Message::Stub(StubMessage::Typed("x".into())));
            assert!(app.open_dialog().expect("open").confirm.is_some());
            let _ = app.update(Message::DialogKey(DialogKey::Confirm));
            assert!(!app.dialog_open());
            assert_eq!(app.stub_dialog.confirmed, 1);
        });
    }

    #[test]
    fn while_a_dialog_is_open_typing_starts_no_search_and_the_shells_keys_go_nowhere() {
        use iced::event::Status::Ignored;
        let id = window::Id::unique();
        let ctrl = keyboard::Modifiers::CTRL;
        let none = keyboard::Modifiers::empty();
        // A letter nothing took starts a search — but not under a dialog.
        let letter = key_event(Key::Character("j".into()), none, Some("j"));
        assert!(matches!(window_event(letter.clone(), Ignored, id, false), Some(Message::SearchLetter(..))));
        assert!(window_event(letter, Ignored, id, true).is_none());
        for (key, modifiers) in [
            (Key::Named(key::Named::Backspace), none),
            (Key::Named(key::Named::ArrowLeft), keyboard::Modifiers::ALT),
            (Key::Character("1".into()), ctrl),
            (Key::Character("f".into()), ctrl),
            (Key::Character("k".into()), ctrl),
            (Key::Character("r".into()), ctrl),
            (Key::Named(key::Named::Tab), none),
        ] {
            assert!(key_message(&key, modifiers, true).is_none(), "{key:?} through listen");
            assert!(window_event(key_event(key.clone(), modifiers, None), Ignored, id, true).is_none(), "{key:?} through events");
        }
        // And the mouse's back button.
        let back = iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Back));
        assert!(matches!(window_event(back.clone(), Ignored, id, false), Some(Message::Back)));
        assert!(window_event(back, Ignored, id, true).is_none());
    }

    #[test]
    fn a_press_on_the_dim_layer_cancels_and_keeps_the_pages_draft() {
        use modules::session::{Field, Tab};
        with_dialog(|app| {
            let _ = app.session.update(modules::session::Message::Added(Tab::Autostart));
            let _ = app.session.update(modules::session::Message::Changed(0, Field::Command, "waybar".into()));
            let waiting = app.pending().map(|p| p.summary);
            assert!(waiting.is_some(), "the page has a draft");
            let _ = app.update(Message::Stub(StubMessage::Typed("half a thought".into())));
            // On the dim beside the card, over where a page row would be.
            let mut window = window_of(app);
            let (_, sent) = drive(&mut window, &left_press(), iced::Point::new(300.0, 380.0));
            drop(window);
            assert!(sent.iter().any(|m| matches!(m, Message::Stub(StubMessage::Cancel))), "the dim cancels");
            assert!(!sent.iter().any(|m| matches!(m, Message::Session(_))), "and the page under it was not pressed");
            for message in sent {
                let _ = app.update(message);
            }
            assert!(!app.dialog_open());
            assert_eq!(app.pending().map(|p| p.summary), waiting, "the page's draft is as it was");
        });
    }

    #[test]
    fn cancel_never_asks_again_even_with_text_typed() {
        with_dialog(|app| {
            let _ = app.update(Message::Stub(StubMessage::Typed("a long thing, half typed".into())));
            let _ = app.update(Message::DialogKey(DialogKey::Cancel));
            assert!(!app.dialog_open(), "one press and it is gone");
            assert_eq!(app.stub_dialog.cancelled, 1);
            assert!(app.stub_dialog.typed.is_empty(), "and keeps nothing");
        });
    }

    #[test]
    fn closing_a_dialog_outlines_the_row_that_opened_it() {
        for close in [
            Message::DialogKey(DialogKey::Cancel),
            Message::Stub(StubMessage::Cancel),
        ] {
            with_dialog(|app| {
                assert!(!app.stub_dialog.highlighted);
                let _ = app.update(close);
                assert!(app.stub_dialog.highlighted, "the row is outlined");
            });
        }
        with_dialog(|app| {
            let _ = app.update(Message::Stub(StubMessage::Typed("x".into())));
            let _ = app.update(Message::DialogKey(DialogKey::Confirm));
            assert!(app.stub_dialog.highlighted, "and after the verb too");
        });
        // A close with nothing open points at nothing.
        app_in(|app| {
            app.stub_dialog = StubDialog::on(Page::Startup);
            let _ = app.update(Message::Stub(StubMessage::Cancel));
            assert!(!app.stub_dialog.highlighted);
        });
    }

    #[test]
    fn only_the_open_pages_module_is_asked_for_a_dialog() {
        with_dialog(|app| {
            assert!(app.open_dialog().is_some());
            for place in [Place::Home, Place::Group(Group::Apps), Place::Page(Page::Displays), Place::Page(Page::Network)] {
                app.place = place;
                assert!(!app.dialog_open(), "{place:?}");
                assert!(app.open_dialog().is_none(), "{place:?}: its page has no dialog, so none is asked for");
            }
            app.place = Place::Page(Page::Startup);
            assert!(app.dialog_open());
        });
    }

    #[test]
    fn the_overlaid_sidebar_dims_the_page_and_a_press_on_the_dim_closes_it() {
        app_in(|app| {
            let _ = app.update(Message::WindowResized(window::Id::unique(), Size::new(600.0, 760.0)));
            app.window_width = 600.0;
            app.network.render_fixture();
            app.place = Place::Page(Page::Network);
            let plain = crate::render::pixels(app, 600.0, 760.0, 1.0);
            app.sidebar_overlay = true;
            let over = crate::render::pixels(app, 600.0, 760.0, 1.0);
            // Right of the sidebar (232 wide), where only the page is: the
            // page's ink is dimmed toward the window's colour. (Its dark
            // hairlines move the other way — toward that colour too.)
            let mut dimmer = 0;
            for y in 0..760u32 {
                for x in 260..600u32 {
                    let (a, b) = (plain.pixel(x, y).unwrap(), over.pixel(x, y).unwrap());
                    let (a, b) = (u32::from(a.red()) + u32::from(a.green()) + u32::from(a.blue()), u32::from(b.red()) + u32::from(b.green()) + u32::from(b.blue()));
                    // The page's own ground is the window's colour, which the
                    // scrim is too: only ink moves, and a rounding step is not that.
                    if b + 12 < a {
                        dimmer += 1;
                    }
                }
            }
            assert!(dimmer > 100, "the page behind the sidebar is dimmed ({dimmer} pixels)");
            let mut window = window_sized(app, iced::Size::new(600.0, 760.0));
            let (_, sent) = drive(&mut window, &left_press(), iced::Point::new(500.0, 300.0));
            drop(window);
            assert!(sent.iter().any(|m| matches!(m, Message::CloseSidebar)), "a press on the dim closes the sidebar");
            for message in sent {
                let _ = app.update(message);
            }
            assert!(!app.sidebar_overlay);
        });
    }

    /// The join dialog is the first real one, and it goes through everything
    /// above: Escape and the dim cancel it (dropping the password, outlining
    /// the row), Enter connects only when Connect can be pressed.
    #[test]
    fn the_join_dialog_is_the_shells_dialog_and_its_keys_are_the_shells() {
        use crate::modules::network::Message as Net;
        let secret = "zq7-ximulet-kwyd-9v3j";
        let cafe = hyprforge_network::Ssid::new("Cafe Slytherin");
        let join = |app: &mut App| {
            app.main_window = Some(window::Id::unique());
            app.network.render_fixture_joining(secret);
            app.place = Place::Page(Page::Network);
            assert!(app.dialog_open() && app.open_dialog().is_some());
        };
        // Escape, whether or not the field took it.
        for status in [iced::event::Status::Captured, iced::event::Status::Ignored] {
            app_in(|app| {
                join(app);
                let message = window_event(escape(), status, window::Id::unique(), true).unwrap();
                let _ = app.update(message);
                assert!(!app.dialog_open() && !format!("{:?}", app.network).contains("chars"), "{status:?}: the password is gone");
                assert!(app.network.is_joined_outlined(&cafe), "and the network's row is outlined");
            });
        }
        // The dim layer.
        app_in(|app| {
            join(app);
            let mut window = window_of(app);
            let (_, sent) = drive(&mut window, &left_press(), iced::Point::new(1090.0, 10.0));
            drop(window);
            assert!(sent.iter().any(|m| matches!(m, Message::Network(Net::JoinCancel))));
            for message in sent {
                let _ = app.update(message);
            }
            assert!(!app.dialog_open());
        });
        // Enter: connects when the password could be one…
        app_in(|app| {
            join(app);
            let _ = app.update(Message::DialogKey(DialogKey::Confirm));
            assert!(app.network.is_joining_and_connecting());
        });
        // …and does nothing when it could not.
        app_in(|app| {
            join(app);
            let _ = app.update(Message::Network(Net::PassphraseChanged(hyprforge_network::Psk::new("short".to_string()))));
            let _ = app.update(Message::DialogKey(DialogKey::Confirm));
            assert!(app.dialog_open() && !app.network.is_joining_and_connecting());
        });
        // Success closes it and outlines the network that is now connected.
        app_in(|app| {
            join(app);
            let _ = app.update(Message::Network(Net::Connected(Ok(()))));
            assert!(!app.dialog_open());
            assert!(app.network.is_joined_outlined(&cafe));
        });
        // Never raises the Apply bar; and a dialog does not follow the person
        // to another page: leaving drops what was typed.
        app_in(|app| {
            join(app);
            assert!(app.pending().is_none() && !app.has_pending(Page::Network));
        });
    }

    /// Add a layout is a picker in the shell's own dialog: Escape and the dim
    /// layer cancel it and outline the row that opened it, Enter adds only
    /// while a layout is chosen, nothing typed reaches the page behind, and
    /// nothing is written by any of it.
    #[test]
    fn the_add_a_layout_dialog_is_the_shells_dialog_and_its_keys_are_the_shells() {
        use crate::modules::input::{InputFixture, Message as In};
        use crate::modules::kb_layouts as kb;
        let now = std::time::Instant::now;
        let open = |app: &mut App| {
            app.main_window = Some(window::Id::unique());
            app.input.render_fixture(InputFixture::AddLayout);
            app.place = Place::Page(Page::MoreKeyboardAndMouse);
            assert!(app.dialog_open() && app.open_dialog().is_some(), "opened over More keyboard and mouse settings");
            assert!(app.pending().is_none() && !app.has_pending(Page::MoreKeyboardAndMouse), "opening a card raises no bar");
        };
        // Escape, whether or not the search field took it.
        for status in [iced::event::Status::Captured, iced::event::Status::Ignored] {
            app_in(|app| {
                open(app);
                let message = window_event(escape(), status, window::Id::unique(), true).unwrap();
                let _ = app.update(message);
                assert!(!app.dialog_open(), "{status:?}");
                assert!(modules::reveal::is_outlined(&app.input.highlight, kb::ROW_ADD, now()), "{status:?}: the row that opened it is outlined");
                assert!(app.input.settings().is_empty() && app.pending().is_none(), "and nothing was added");
            });
        }
        // Typing is the card's, not a search and not the page's.
        app_in(|app| {
            open(app);
            let id = app.main_window.unwrap();
            let _ = app.update(Message::SearchLetter(id, "g".into()));
            assert!(app.search_query.is_empty() && app.dialog_open(), "a letter starts no search under a card");
            let _ = app.update(Message::Back);
            assert_eq!(app.place, Place::Page(Page::MoreKeyboardAndMouse), "and Back goes nowhere");
        });
        // The dim layer.
        app_in(|app| {
            open(app);
            let mut window = window_of(app);
            let (_, sent) = drive(&mut window, &left_press(), iced::Point::new(1090.0, 10.0));
            drop(window);
            assert!(sent.iter().any(|m| matches!(m, Message::Input(In::Keyboard(kb::Edit::Cancel)))));
            for message in sent {
                let _ = app.update(message);
            }
            assert!(!app.dialog_open());
        });
        // Enter does nothing with none chosen…
        app_in(|app| {
            open(app);
            let _ = app.update(Message::DialogKey(DialogKey::Confirm));
            assert!(app.dialog_open() && app.pending().is_none(), "Add cannot be pressed, so Enter is nothing");
            // …and adds the one chosen, outlines the layout it added, and waits for Apply.
            let _ = app.update(Message::Input(In::Keyboard(kb::Edit::Choose("de".into(), "neo".into()))));
            let _ = app.update(Message::DialogKey(DialogKey::Confirm));
            assert!(!app.dialog_open());
            assert!(modules::reveal::is_outlined(&app.input.highlight, kb::ROW_NEWEST, now()), "the new layout's row is outlined");
            assert_eq!(app.pending().map(|p| p.summary), Some("2 pending changes".to_string()), "the one bar counts it: the layout, and the switch key that comes with it");
            assert!(app.has_pending(Page::MoreKeyboardAndMouse) && app.has_pending(Page::KeyboardAndMouse), "and both pages say so");
        });
        // Leaving for another page drops it, with what was typed.
        app_in(|app| {
            open(app);
            let _ = app.update(Message::Input(In::Keyboard(kb::Edit::Search(kb::Typed("ger".into())))));
            let _ = app.update(Message::Input(In::Viewing(false)));
            assert!(!app.dialog_open() && format!("{:?}", app.input.layout_picker).contains("None"));
        });
    }

    /// A gesture's dialog is the shell's: Escape and the dim layer cancel it
    /// and outline the row that opened it, Enter saves only while the verb can be
    /// pressed, nothing typed reaches the page behind, leaving the page closes
    /// it — and nothing is written by any of it. Saving puts the gesture in the
    /// page's own draft, and that one bar is what the dots and the closing
    /// question name.
    #[test]
    fn a_gestures_dialog_is_the_shells_dialog_and_its_keys_are_the_shells() {
        use crate::modules::gesture_form::{Edit, GestureRow};
        use crate::modules::session::{GestureFixture, Message as Ses};
        let open = |app: &mut App| {
            app.main_window = Some(window::Id::unique());
            app.session.render_fixture_gestures(GestureFixture::Plain);
            app.place = Place::Page(Page::TouchpadGestures);
            app.open_tabs();
            let _ = app.update(Message::Session(Ses::Gesture(Edit::Open(Some(1)))));
            assert!(app.dialog_open() && app.open_dialog().is_some(), "opened over Touchpad gestures");
            assert!(app.pending().is_none() && !app.has_pending(Page::TouchpadGestures), "opening a card raises no bar");
        };
        // Escape, whether or not a field took it.
        for status in [iced::event::Status::Captured, iced::event::Status::Ignored] {
            app_in(|app| {
                open(app);
                let _ = app.update(Message::Session(Ses::Gesture(Edit::Fingers(5))));
                let message = window_event(escape(), status, window::Id::unique(), true).unwrap();
                let _ = app.update(message);
                assert!(!app.dialog_open(), "{status:?}");
                assert!(app.session.is_outlined(GestureRow::Gesture(1)), "{status:?}: the row that opened it is outlined");
                assert!(app.pending().is_none(), "{status:?}: and nothing was changed");
            });
        }
        // Typing is the card's, not a search and not the page's.
        app_in(|app| {
            open(app);
            let id = app.main_window.unwrap();
            let _ = app.update(Message::SearchLetter(id, "g".into()));
            assert!(app.search_query.is_empty() && app.dialog_open(), "a letter starts no search under a card");
            let _ = app.update(Message::Back);
            assert_eq!(app.place, Place::Page(Page::TouchpadGestures), "and Back goes nowhere");
            assert_eq!(app.session.draft_gestures().len(), 3, "and the draft behind is as it was");
        });
        // The dim layer.
        app_in(|app| {
            open(app);
            let mut window = window_of(app);
            let (_, sent) = drive(&mut window, &left_press(), iced::Point::new(1090.0, 10.0));
            drop(window);
            assert!(sent.iter().any(|m| matches!(m, Message::Session(Ses::Gesture(Edit::Cancel)))));
            for message in sent {
                let _ = app.update(message);
            }
            assert!(!app.dialog_open());
        });
        // Enter saves what was chosen, outlines the row, and waits for Apply.
        app_in(|app| {
            open(app);
            let _ = app.update(Message::Session(Ses::Gesture(Edit::Fingers(5))));
            let _ = app.update(Message::DialogKey(DialogKey::Confirm));
            assert!(!app.dialog_open());
            assert!(app.session.is_outlined(GestureRow::Gesture(1)), "the saved gesture's row is outlined");
            assert_eq!(app.pending().map(|p| p.summary), Some("1 pending change".to_string()));
            assert!(app.has_pending(Page::TouchpadGestures));
            // The dot: on the page's link under Keyboard and mouse, and on Devices.
            assert!(crate::states::waiting_under(&app.facts(), Page::KeyboardAndMouse));
            assert_eq!(app.waiting_groups(), vec![Group::Devices]);
            assert!(!app.has_pending(Page::KeyboardAndMouse), "it is not Keyboard and mouse's own draft");
            // And the closing question names this page, once.
            assert_eq!(app.waiting_pages(), vec![Page::TouchpadGestures]);
            let id = app.main_window.unwrap();
            let _ = app.update(Message::CloseRequested(id));
            assert!(app.close_asked);
            assert_eq!(close_sentence(&["Touchpad gestures"]), "Touchpad gestures has changes that aren't applied.");
        });
        // Enter does nothing while the gesture clashes with the person's own config.
        app_in(|app| {
            open(app);
            let call = hyprforge_lua_import::RecordedCall {
                kind: "gesture".into(),
                source_path: hyprforge_core::paths::hypr_config_dir().join("hyprland.lua"),
                line: Some(1),
                args: vec![serde_json::json!({ "fingers": 4, "direction": "down", "action": "close" })],
            };
            let _ = app.update(Message::Session(Ses::Evaluated(hyprforge_lua_import::ImportResult { calls: vec![call], failures: Vec::new() })));
            let _ = app.update(Message::Session(Ses::Gesture(Edit::Movement("down".into()))));
            assert!(app.open_dialog().expect("open").confirm.is_none(), "the verb is not pressable");
            let _ = app.update(Message::DialogKey(DialogKey::Confirm));
            assert!(app.dialog_open() && app.pending().is_none(), "Enter did nothing");
        });
        // Leaving for another page drops it, with what was typed.
        app_in(|app| {
            open(app);
            app.place = Place::Page(Page::Displays);
            let _ = app.sync_viewing();
            assert!(!app.session.dialog_open() && !app.dialog_open());
        });
    }

    /// The page is the shell's own over the Session module, and every name it
    /// had still opens it.
    #[test]
    fn touchpad_gestures_is_the_shells_own_page_over_session_and_every_old_name_still_opens_it() {
        use crate::modules::session::{Message as Ses, Tab};
        assert_eq!(body(Page::TouchpadGestures), Body::Composed(Composed::TouchpadGestures));
        assert_eq!(body(Page::TouchpadGestures).host(), Some(Host::Session));
        assert_eq!(place_from_cli("gestures"), Some(Place::Page(Page::TouchpadGestures)));
        assert!(SCREEN_NAMES.contains(&"gestures"));
        app_in(|app| {
            // Opened straight onto it, as `--screen gestures` does.
            let (opened, _) = App::new_at(Place::Page(Page::TouchpadGestures));
            assert_eq!(opened.session.current_tab(), Tab::Gestures);
            // And from the sidebar or a link: the tab follows the page.
            let _ = app.update(Message::Go(Place::Page(Page::Startup)));
            assert_eq!(app.session.current_tab(), Tab::Autostart);
            let _ = app.update(Message::Go(Place::Page(Page::TouchpadGestures)));
            assert_eq!(app.session.current_tab(), Tab::Gestures);
            let _ = app.update(Message::Session(Ses::Gesture(crate::modules::gesture_form::Edit::Switch(true))));
            // The other three keep what they had: no bar from Touchpad gestures here.
            let _ = app.update(Message::Go(Place::Page(Page::Startup)));
            assert!(app.pending().is_none(), "Startup's bar is Startup's");
            assert!(app.has_pending(Page::TouchpadGestures) && !app.has_pending(Page::Startup));
        });
    }

    /// A saved layout's dialog is the shell's: Escape, whether or not a field
    /// took it, cancels it and outlines the row; typing under it starts no search;
    /// nothing is written by any of it. One draft of the layout in use is one bar on
    /// Displays and on Saved layouts alike — and the dot on Devices and the question
    /// on closing name Displays once.
    #[test]
    fn a_saved_layouts_dialog_is_the_shells_dialog_and_displays_has_one_bar_one_dot_and_one_name() {
        use crate::modules::displays::{DisplayRow, DisplaysFixture as D, Message as Dis};
        let open = |app: &mut App| {
            app.main_window = Some(window::Id::unique());
            app.displays.render_fixture(D::SavedLayouts);
            app.place = Place::Page(Page::SavedLayouts);
            app.open_tabs();
            let _ = app.update(Message::Displays(Dis::OpenLayout("home".into())));
            assert!(app.dialog_open() && app.open_dialog().is_some(), "opened over Saved layouts");
            assert!(app.pending().is_none() && !app.has_pending(Page::SavedLayouts), "a verb raises no bar");
        };
        for status in [iced::event::Status::Captured, iced::event::Status::Ignored] {
            app_in(|app| {
                open(app);
                let message = window_event(escape(), status, window::Id::unique(), true).unwrap();
                let _ = app.update(message);
                assert!(!app.dialog_open(), "{status:?}");
                assert!(app.displays.is_outlined(DisplayRow::Layout("home".into())), "{status:?}: the row that opened it is outlined");
            });
        }
        // Typing is the card's, not a search; Back goes nowhere; the page behind is as it was.
        app_in(|app| {
            open(app);
            let id = app.main_window.unwrap();
            let _ = app.update(Message::SearchLetter(id, "h".into()));
            assert!(app.search_query.is_empty() && app.dialog_open());
            let _ = app.update(Message::Back);
            assert_eq!(app.place, Place::Page(Page::SavedLayouts));
        });
        // The page's dialog does not follow the person to another page.
        app_in(|app| {
            open(app);
            assert!(app.displays.dialog_open());
            let _ = app.update(Message::ExternalRequest(ipc::Signal::ShowScreen("displays".into())));
            assert_eq!(app.place, Place::Page(Page::Displays));
            assert!(!app.dialog_open());
        });
        // One draft, one bar, one dot, one name.
        app_in(|app| {
            app.main_window = Some(window::Id::unique());
            app.displays.render_fixture(D::TwoScreensDraft);
            let _ = app.update(Message::Displays(Dis::PolicyChosen("mirror".into())));
            for page in [Page::Displays, Page::SavedLayouts] {
                assert!(app.has_pending(page), "{page:?}");
            }
            assert!(!app.has_pending(Page::NightLight), "Night light's draft is its own");
            app.place = Place::Page(Page::SavedLayouts);
            assert_eq!(app.pending().map(|p| p.summary), Some("2 pending changes".to_string()), "the bar counts both, on either page");
            assert_eq!(app.waiting_groups(), vec![Group::Devices]);
            assert_eq!(app.waiting_pages(), vec![Page::Displays], "Displays once, and not its sub-page beside it");
            let id = app.main_window.unwrap();
            let _ = app.update(Message::CloseRequested(id));
            assert!(app.close_asked);
            assert_eq!(close_sentence(&["Displays"]), "Displays has changes that aren't applied.");
            let _ = app.update(Message::CloseKeep);
            // Discard takes the whole draft away, and with it every dot.
            let _ = app.update(Message::Displays(Dis::DiscardEdits));
            assert!(app.pending().is_none() && app.waiting_pages().is_empty());
        });
    }

    /// Displays and Saved layouts are the shell's own pages over one module,
    /// opened by every name the old screens had and by `saved-layouts`; the
    /// search finds their rows and brings the right page up with the row outlined.
    #[test]
    fn displays_and_saved_layouts_are_composed_pages_and_the_search_opens_their_rows() {
        use crate::modules::displays::{DisplayRow, DisplaysFixture as D};
        assert_eq!(body(Page::Displays), Body::Composed(Composed::Displays));
        assert_eq!(body(Page::SavedLayouts), Body::Composed(Composed::SavedLayouts));
        assert_eq!(body(Page::SavedLayouts).host(), Some(Host::Displays));
        for name in ["displays", "monitors", "saved-layouts"] {
            assert!(place_from_cli(name).is_some(), "{name}");
        }
        assert!(SCREEN_NAMES.contains(&"saved-layouts") && SCREEN_NAMES.contains(&"displays"));
        app_in(|app| {
            app.displays.render_fixture(D::TwoScreens);
            // `ConnectionPicker`-style: found by the row's own name, on the page that draws it.
            for (query, page, label) in [
                ("scale", Page::Displays, "Scale"),
                ("resolution", Page::Displays, "Resolution"),
                ("orientation", Page::Displays, "Orientation"),
                ("plugged", Page::SavedLayouts, "When another screen is plugged in"),
            ] {
                let _ = app.update(Message::SearchChanged(query.into()));
                let results = app.results();
                let (found, entry) = results
                    .settings
                    .iter()
                    .find(|(_, e)| e.label == label)
                    .unwrap_or_else(|| panic!("{label} is found by {query:?}"))
                    .clone();
                assert_eq!(found, page, "{label}");
                let _ = app.update(Message::Reveal(found, entry.reveal));
                assert_eq!(app.place, Place::Page(page));
                assert!(app.search_query.is_empty(), "opening a result closes the search");
            }
            assert!(app.displays.is_outlined(DisplayRow::Policy), "the last row opened is outlined");
            // And Home's phrase for the screens is what it was.
            assert_eq!(app.facts().screens, crate::states::Reading::Ready(vec![
                crate::states::Monitor { connector: "DP-1".into(), model: "Dell U2723QE".into() },
                crate::states::Monitor { connector: "eDP-1".into(), model: "0x0BC9".into() },
            ]));
        });
    }

    /// The search finds the three-finger switch by its words, brings its page
    /// up and outlines the row — and not when there is no touchpad.
    #[test]
    fn the_search_opens_touchpad_gestures_and_outlines_the_switch() {
        use crate::modules::gesture_form::GestureRow;
        app_in(|app| {
            let (page, entry) = app
                .search_entries()
                .into_iter()
                .find(|(_, e)| e.label == modules::session::SWITCH_LABEL)
                .expect("the switch is offered");
            assert_eq!(page, Page::TouchpadGestures);
            let _ = app.update(Message::Reveal(page, entry.reveal));
            assert_eq!(app.place, Place::Page(Page::TouchpadGestures));
            assert!(app.session.is_outlined(GestureRow::Switch));
            // A machine known to have no touchpad is not offered a row it does not draw.
            app.input.render_fixture(crate::modules::input::InputFixture::Desk);
            assert!(app.search_entries().iter().all(|(p, _)| *p != Page::TouchpadGestures));
        });
    }

    /// `session.toml` that will not parse is the page's one plain row, and the
    /// group and Home say so too.
    #[test]
    fn an_unreadable_session_file_makes_the_gestures_page_and_home_say_so() {
        app_in(|app| {
            let path = hyprforge_core::paths::hyprforge_config_dir().join("session.toml");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "= = =").unwrap();
            app.session.reload_store();
            assert!(app.page_unreadable(Page::TouchpadGestures));
            assert!(app.facts().unreadable.contains(&Page::TouchpadGestures));
            app.place = Place::Page(Page::TouchpadGestures);
            assert!(app.pending().is_none(), "and no bar over it");
        });
    }

    use crate::modules::bluetooth::{BluetoothFixture as BtFixture, Message as BtMsg};
    use hyprforge_bluetooth::Address;

    /// BlueZ asks to compare a code on Pixel 9, which this page is pairing.
    fn asks(app: &mut App) {
        use hyprforge_bluetooth::{Passkey, PairingPrompt};
        let pixel = Address::new("00:00:00:00:00:03");
        let _ = app.bluetooth.update(BtMsg::PairPressed(pixel.clone()));
        let _ = app.bluetooth.update(BtMsg::PairingPrompted(PairingPrompt::Confirm {
            device: pixel,
            name: "Pixel 9".into(),
            passkey: Passkey::new(482913),
        }));
        // Read, as a person has by the time they press anything.
        app.bluetooth.let_the_grace_pass();
    }

    /// A question BlueZ asks while some other page is open waits for the
    /// Bluetooth page (`conn-request-elsewhere`): it is drawn over both of the
    /// pages that are Bluetooth's and over nothing else.
    #[test]
    fn a_held_question_is_drawn_over_the_bluetooth_pages_and_no_other_page() {
        app_in(|app| {
            app.bluetooth.render_fixture_state(BtFixture::Connected);
            app.place = Place::Page(Page::Network);
            let _ = app.update(Message::Go(Place::Page(Page::Network)));
            asks(app);
            for place in [Place::Home, Place::Page(Page::Network), Place::Page(Page::KeyboardAndMouse), Place::Page(Page::Bluetooth)] {
                app.place = place;
                let _ = app.update(Message::Go(place));
                assert_eq!(app.dialog_open(), place == Place::Page(Page::Bluetooth), "{place:?}");
                assert_eq!(app.open_dialog().is_some(), place == Place::Page(Page::Bluetooth), "{place:?}");
            }
            // And over a device's page: it is the same Bluetooth.
            app.place = Place::Page(Page::Bluetooth);
            let _ = app.update(Message::Bluetooth(BtMsg::OpenDevice(Address::new("00:00:00:00:00:02"))));
            assert_eq!(app.place, Place::Page(Page::Bluetooth), "a dialog open: nothing beneath it is pressed");
        });
    }

    /// The pairing dialog is the shell's: Escape and the dim refuse it, Enter
    /// does its verb only when it can be pressed — and the person is not left
    /// with a question open on a page they have gone from.
    #[test]
    fn the_pairing_dialog_is_the_shells_dialog_and_its_keys_are_the_shells() {
        use crate::modules::bluetooth::AnswerProbe;
        let pixel = Address::new("00:00:00:00:00:03");
        let open = |app: &mut App| {
            app.main_window = Some(window::Id::unique());
            app.bluetooth.render_fixture_state(BtFixture::Connected);
            app.place = Place::Page(Page::Bluetooth);
            let _ = app.bluetooth.update(BtMsg::Shown(true));
            asks(app);
            assert!(app.dialog_open() && app.open_dialog().is_some());
        };
        let mut probe = AnswerProbe::new();
        // Escape, whether or not a field took it: refused once, the row outlined.
        for status in [iced::event::Status::Captured, iced::event::Status::Ignored] {
            app_in(|app| {
                open(app);
                let message = window_event(escape(), status, window::Id::unique(), true).unwrap();
                let task = app.update(message);
                assert!(!app.dialog_open(), "{status:?}");
                assert_ne!(task.units(), 0, "{status:?}: BlueZ is told");
                assert_eq!(probe.sent(), [(pixel.clone(), false)], "{status:?}");
                assert!(app.bluetooth.is_asked_outlined(&pixel), "{status:?}: the row it was about");
            });
        }
        // The dim layer.
        app_in(|app| {
            open(app);
            let mut window = window_of(app);
            let (_, sent) = drive(&mut window, &left_press(), iced::Point::new(1090.0, 10.0));
            drop(window);
            assert!(sent.iter().any(|m| matches!(m, Message::Bluetooth(BtMsg::PairingCancelled(..)))));
            for message in sent {
                let _ = app.update(message);
            }
            assert!(!app.dialog_open());
            assert_eq!(probe.sent(), [(pixel.clone(), false)]);
        });
        // Enter is Pair: yes, and the dialog stays saying so, outlining nothing yet.
        app_in(|app| {
            open(app);
            let _ = app.update(Message::DialogKey(DialogKey::Confirm));
            assert_eq!(probe.sent(), [(pixel.clone(), true)]);
            assert!(app.dialog_open() && !app.bluetooth.is_asked_outlined(&pixel));
            // A second Enter finds the verb spent.
            let _ = app.update(Message::DialogKey(DialogKey::Confirm));
            assert!(probe.sent().is_empty());
            // The result lands: the dialog closes and the device is outlined.
            let _ = app.update(Message::Bluetooth(BtMsg::Paired(pixel.clone(), Ok(()))));
            assert!(!app.dialog_open() && app.bluetooth.is_asked_outlined(&pixel));
        });
        // Never the Apply bar.
        app_in(|app| {
            open(app);
            assert!(app.pending().is_none() && !app.has_pending(Page::Bluetooth));
        });
    }

    /// BlueZ asks to compare a code on Pixel 9, which nobody here is pairing.
    fn held(app: &mut App) {
        use hyprforge_bluetooth::{Passkey, PairingPrompt};
        let _ = app.bluetooth.update(BtMsg::PairingPrompted(PairingPrompt::Confirm {
            device: Address::new("00:00:00:00:00:03"),
            name: "Pixel 9".into(),
            passkey: Passkey::new(482913),
        }));
    }

    /// The owner's answer to `conn-request-elsewhere`: a question that arrives
    /// while the person is elsewhere is said at the foot of the window, wherever
    /// they are, with a Show that goes to where it is answered. The band never
    /// answers it, goes when the question does, and is one band.
    #[test]
    fn a_question_held_while_elsewhere_is_one_band_at_the_foot_whose_show_opens_it() {
        let size = iced::Size::new(1100.0, 760.0);
        let is_show = |m: &Message| matches!(m, Message::Bluetooth(BtMsg::ShowPairing));
        let band = |app: &App| press_finds(app, size, foot(size, 0.0, 64.0), is_show);
        app_in(|app| {
            app.bluetooth.render_fixture_state(BtFixture::Connected);
            for place in [Place::Home, Place::Group(Group::Power), Place::Page(Page::Network)] {
                app.place = place;
                assert!(band(app).is_none(), "{place:?}: nothing asked yet");
            }
            held(app);
            for place in [Place::Home, Place::Group(Group::Power), Place::Page(Page::Network)] {
                app.place = place;
                assert!(band(app).is_some(), "{place:?}: the band");
            }
            assert_eq!(app.bluetooth.held_question().as_deref(), Some("Pixel 9 wants to pair"));
            // A question that replaces it is still one band, and says the new one.
            let _ = app.bluetooth.update(BtMsg::PairingPrompted(hyprforge_bluetooth::PairingPrompt::Authorize {
                device: Address::new("00:00:00:00:00:02"),
                name: "WH-1000XM5".into(),
            }));
            assert_eq!(app.bluetooth.held_question().as_deref(), Some("WH-1000XM5 wants to connect"));
            // Show goes to Bluetooth, and the dialog is open there.
            app.place = Place::Home;
            let at = band(app).expect("the band");
            let mut window = window_sized(app, size);
            let (_, sent) = drive(&mut window, &left_press(), at);
            drop(window);
            for message in sent {
                let _ = app.update(message);
            }
            assert_eq!(app.place, Place::Page(Page::Bluetooth));
            assert!(app.dialog_open() && app.open_dialog().is_some(), "the dialog is open there");
            assert!(band(app).is_none(), "and the band is gone: the dialog is where it is answered");
        });
    }

    #[test]
    fn the_band_goes_when_the_question_is_refused_expired_or_never_shown() {
        use crate::modules::bluetooth::AnswerProbe;
        let size = iced::Size::new(1100.0, 760.0);
        let is_show = |m: &Message| matches!(m, Message::Bluetooth(BtMsg::ShowPairing));
        let band = |app: &App| press_finds(app, size, foot(size, 0.0, 64.0), is_show);
        let _probe = AnswerProbe::new();
        // Refused unseen: a device nobody here is pairing, not known to be paired.
        app_in(|app| {
            app.bluetooth.render_fixture_state(BtFixture::Connected);
            app.place = Place::Home;
            let _ = app.bluetooth.update(BtMsg::PairingPrompted(hyprforge_bluetooth::PairingPrompt::Authorize {
                device: Address::new("00:00:00:00:00:03"),
                name: "Pixel 9".into(),
            }));
            assert!(band(app).is_none() && app.bluetooth.held_question().is_none());
        });
        // Expired: the agent refused it itself.
        app_in(|app| {
            app.bluetooth.render_fixture_state(BtFixture::Connected);
            app.place = Place::Home;
            held(app);
            assert!(band(app).is_some());
            app.bluetooth.expire_held_for_test();
            assert!(band(app).is_none());
        });
        // On a Bluetooth page it is the dialog, not a band.
        app_in(|app| {
            app.bluetooth.render_fixture_state(BtFixture::Connected);
            app.place = Place::Page(Page::Bluetooth);
            let _ = app.bluetooth.update(BtMsg::Shown(true));
            held(app);
            assert!(band(app).is_none() && app.dialog_open());
        });
    }

    /// A window opened straight onto a page is told what `sync_viewing` tells
    /// the modules when the person arrives: the same function says both.
    #[test]
    fn opening_straight_onto_bluetooth_or_network_starts_what_arriving_there_starts() {
        crate::modules::with_temp_env(|_dir| {
            let (mut app, _) = App::new_at(Place::Page(Page::Bluetooth));
            assert!(app.bluetooth.is_viewing(), "the Bluetooth page is on screen from the first");
            app.bluetooth.render_fixture_state(BtFixture::Connected);
            assert_eq!(app.bluetooth.discovery_state(), "starting", "a poll that says On starts looking");
            let (mut app, _) = App::new_at(Place::Page(Page::Network));
            app.network.render_fixture_state(crate::modules::network::NetworkFixture::Connected);
            assert!(app.network.scan_was_asked(), "the scan on opening is asked");
            let (mut app, _) = App::new_at(Place::Home);
            app.bluetooth.render_fixture_state(BtFixture::Connected);
            assert_eq!(app.bluetooth.discovery_state(), "off", "and from Home nothing starts");
            assert!(!app.network.scan_was_asked());
        });
    }

    /// Every way off the page that is not Escape: an external request for
    /// another page, and the window closing. Each refuses the question, once.
    #[test]
    fn leaving_the_bluetooth_pages_or_closing_the_window_refuses_the_question_once() {
        use crate::modules::bluetooth::AnswerProbe;
        let pixel = Address::new("00:00:00:00:00:03");
        let mut probe = AnswerProbe::new();
        let open = |app: &mut App| {
            app.bluetooth.render_fixture_state(BtFixture::Connected);
            app.place = Place::Page(Page::Bluetooth);
            let _ = app.bluetooth.update(BtMsg::Shown(true));
            asks(app);
            assert!(app.dialog_open());
        };
        app_in(|app| {
            open(app);
            let _ = app.update(Message::ExternalRequest(ipc::Signal::ShowScreen("power".into())));
            assert!(!app.dialog_open() && app.place != Place::Page(Page::Bluetooth));
            assert_eq!(probe.sent(), [(pixel.clone(), false)]);
            // Coming back does not resurrect it.
            let _ = app.update(Message::Go(Place::Page(Page::Bluetooth)));
            assert!(!app.dialog_open());
        });
        app_in(|app| {
            open(app);
            let id = window::Id::unique();
            app.main_window = Some(id);
            let task = app.update(Message::WindowClosed(id));
            assert_ne!(task.units(), 0);
            assert_eq!(probe.sent(), [(pixel.clone(), false)], "refused before the process ends");
        });
    }


    /// iced recomputes its subscriptions only after `update`, so a key that
    /// arrives in the same batch as the press that opened a dialog still goes
    /// to the listeners from before it. Swapping them is not the only guard:
    /// the messages those old listeners send are answered here, by what the
    /// dialog is.
    #[test]
    fn a_key_from_the_old_listeners_is_answered_by_the_open_dialog_not_the_page() {
        use modules::session::{Field, Tab};
        // ClearOrCancel is Escape: it cancels the dialog, once, and clears and
        // cancels nothing else.
        with_dialog(|app| {
            let _ = app.session.update(modules::session::Message::Added(Tab::Autostart));
            let _ = app.session.update(modules::session::Message::Changed(0, Field::Command, "waybar".into()));
            let waiting = app.pending().map(|p| p.summary);
            assert!(waiting.is_some());
            app.search_query = "gaps".into();
            let _ = app.update(Message::ClearOrCancel);
            assert!(!app.dialog_open());
            assert_eq!(app.stub_dialog.cancelled, 1, "exactly once");
            assert_eq!(app.search_query, "gaps", "the search was not cleared");
            assert_eq!(app.pending().map(|p| p.summary), waiting, "nor the draft canceled");
            // The same Escape, captured by a field, from the old listeners.
            let _ = app.update(Message::Stub(StubMessage::Open));
            let _ = app.update(Message::ClearSearch);
            assert!(!app.dialog_open());
            assert_eq!(app.stub_dialog.cancelled, 2);
            assert_eq!(app.search_query, "gaps");
        });
        // A letter, a query, a jump, Back, Refresh: none reaches the page.
        with_dialog(|app| {
            let main = app.main_window.unwrap();
            app.window_width = 600.0;
            let place = app.place;
            for message in [
                Message::SearchLetter(main, "j".into()),
                Message::SearchChanged("j".into()),
                Message::FocusSearch,
                Message::SearchFromRail,
                Message::Back,
                Message::Go(Place::Page(Page::Displays)),
                Message::RefreshActive,
            ] {
                let debug = format!("{message:?}");
                let _ = app.update(message);
                assert!(app.search_query.is_empty(), "{debug}");
                assert!(!app.sidebar_overlay, "{debug}: the sidebar stays shut");
                assert_eq!(app.place, place, "{debug}");
                assert!(app.dialog_open(), "{debug}");
            }
        });
        // The real thing: a Wi-Fi password is typed, and a character from
        // the old listeners goes nowhere — least of all into the search box.
        app_in(|app| {
            app.main_window = Some(window::Id::unique());
            app.network.render_fixture_joining("zq7-ximulet-kwyd-9v3j");
            app.place = Place::Page(Page::Network);
            let main = app.main_window.unwrap();
            let _ = app.update(Message::SearchLetter(main, "q".into()));
            let _ = app.update(Message::SearchChanged("zq7".into()));
            assert!(app.search_query.is_empty());
            assert!(!format!("{:?}", app.search_query).contains('q'));
            assert!(!app.searching(), "no results over the dialog");
            assert!(app.dialog_open());
        });
    }

    #[test]
    fn a_dialog_is_drawn_over_the_pane_and_taken_away_again() {
        with_dialog(|app| {
            let open = crate::render::pixels(app, 1100.0, 760.0, 1.0);
            let _ = app.update(Message::DialogKey(DialogKey::Cancel));
            let closed = crate::render::pixels(app, 1100.0, 760.0, 1.0);
            let differs = (0..760u32).flat_map(|y| (232..1100u32).map(move |x| (x, y))).any(|(x, y)| open.pixel(x, y) != closed.pixel(x, y));
            assert!(differs, "the card and the dim are drawn over the pane");
            // The card is centred on the pane, which starts beside the sidebar.
            assert_eq!(app.pane_left(), SIDEBAR_WIDTH);
        });
    }
}

#[cfg(test)]
mod home_tests {
    use super::*;
    use crate::states::{PageState, Tone};

    fn app_in<T>(f: impl FnOnce(&mut App) -> T) -> T {
        crate::modules::with_temp_env(|_dir| {
            let (mut app, _) = App::new();
            f(&mut app)
        })
    }

    fn says(app: &App, page: Page) -> Option<String> {
        states::page_state(&app.facts(), page, true).map(|s| s.text)
    }

    /// Before any service has answered Home holds its list back: a row that
    /// arrived late would push every row below it down under the pointer.
    /// Past the bound it draws what always exists, with no values.
    #[test]
    fn home_draws_before_any_service_answers_only_once_the_bound_has_passed_and_then_without_values() {
        app_in(|app| {
            assert!(app.home_rows().is_empty(), "nothing is drawn while the services are still being asked");
            let _ = app.settings_view();
            app.started -= HOME_SETTLES_BY;
            let rows = app.home_rows();
            let labels: Vec<_> = rows.iter().map(|r| r.label).collect();
            assert_eq!(labels, ["Displays", "Sleep and hibernate", "Wallpaper and look"]);
            assert!(rows.iter().all(|r| r.state.is_none()), "nothing is guessed: no value, no error text");
            let _ = app.settings_view();
        });
    }

    #[test]
    fn what_a_module_holds_is_what_home_says() {
        app_in(|app| {
            app.started -= HOME_SETTLES_BY;
            app.network.render_fixture();
            assert_eq!(says(app, Page::Network).as_deref(), Some("Home-5G"));
            app.displays.render_fixture(modules::displays::DisplaysFixture::TwoScreens);
            assert_eq!(says(app, Page::Displays).as_deref(), Some("2 screens"));
            let rows = app.home_rows();
            assert!(rows.iter().any(|r| r.label == "Wi-Fi"), "a Wi-Fi adapter answered, so the row exists");
        });
    }

    /// Settings Home draws before an answer is "nothing", and a settings
    /// file that would not parse is a warning — never "Off" or a default.
    #[test]
    fn an_unreadable_file_is_a_warning_on_its_page_and_on_home() {
        app_in(|app| {
            app.started -= HOME_SETTLES_BY;
            assert_eq!(app.facts().unreadable, Vec::<Page>::new());
            app.input.store_unreadable = Some("bad toml".into());
            assert!(app.facts().unreadable.contains(&Page::KeyboardAndMouse));
            let state = states::group_rows(&app.facts(), &[Page::KeyboardAndMouse]).remove(0).state;
            assert_eq!(state, Some(PageState { text: states::COULDNT_READ.into(), tone: Tone::Warning }));
            // And not the sibling pages that share nothing with it.
            assert!(!app.facts().unreadable.contains(&Page::Network));
        });
    }

    /// A draft marks its page and its group — and only those. The four
    /// Session lists share one map of drafts, and each field knows its page.
    #[test]
    fn a_page_with_changes_waiting_and_its_group_show_the_dot_and_no_sibling_does() {
        app_in(|app| {
            use modules::session::{Field, Tab};
            assert!(app.waiting_groups().is_empty());
            let _ = app.session.update(modules::session::Message::Added(Tab::Autostart));
            let _ = app.session.update(modules::session::Message::Changed(0, Field::Command, "waybar".into()));
            assert!(app.has_pending(Page::Startup));
            assert!(!app.has_pending(Page::EnvironmentVariables), "another list of the same module");
            assert!(!app.has_pending(Page::Privacy));
            assert!(!app.has_pending(Page::Network));
            assert_eq!(app.waiting_groups(), vec![Group::Apps]);
            let facts = app.facts();
            assert_eq!(facts.waiting, vec![Page::Startup]);
            let rows = states::group_rows(&facts, &Group::Apps.pages());
            assert!(rows.iter().find(|r| r.opens == Page::Startup).unwrap().waiting);
            assert!(!rows.iter().find(|r| r.opens == Page::DefaultApps).unwrap().waiting);
            // The sidebar and the group's page build with it.
            app.place = Place::Group(Group::Apps);
            let _ = app.settings_view();
        });
    }

    /// A draft on a sub-page can be followed to: the group's sidebar row,
    /// the parent's row on the group's page, and the link at the foot of
    /// the parent each carry the dot — and nothing else does.
    #[test]
    fn a_sub_page_with_changes_waiting_can_be_followed_from_its_group_to_it() {
        app_in(|app| {
            use modules::session::{Field, Tab};
            let _ = app.session.update(modules::session::Message::Added(Tab::Environment));
            let _ = app.session.update(modules::session::Message::Changed(0, Field::Name, "GTK_THEME".into()));
            assert!(app.has_pending(Page::EnvironmentVariables));
            assert!(!app.has_pending(Page::Startup), "the draft is not on Startup itself");
            // The sidebar: Apps, and no other group.
            assert_eq!(app.waiting_groups(), vec![Group::Apps]);
            // The group's page: Startup's row, not Default apps'.
            let facts = app.facts();
            let rows = states::group_rows(&facts, &Group::Apps.pages());
            let waiting: Vec<_> = rows.iter().filter(|r| r.waiting).map(|r| r.opens).collect();
            assert_eq!(waiting, vec![Page::Startup]);
            // The foot of Startup: the link to Environment variables.
            assert_eq!(app.foot_links(Page::Startup), vec![(Page::EnvironmentVariables, true)]);
            // No other group's rows, and no other page's foot links.
            for group in Group::ALL.into_iter().filter(|g| *g != Group::Apps) {
                assert!(states::group_rows(&facts, &group.pages()).iter().all(|r| !r.waiting), "{group:?}");
            }
            for page in Page::ALL.iter().copied().filter(|p| *p != Page::Startup) {
                assert!(app.foot_links(page).iter().all(|(_, w)| !*w), "{page:?}");
            }
            // Home's rows too: none of them leads to it.
            assert!(states::home_rows(&facts).iter().all(|r| !r.waiting));
            app.place = Place::Page(Page::Startup);
            let _ = app.settings_view();
        });
    }

    /// Home's list is the same size before and after "Finish setting up"
    /// is known only if it is not drawn until it is: the rows below never
    /// move once drawn.
    #[test]
    fn finish_setting_up_never_arrives_above_rows_already_drawn() {
        app_in(|app| {
            // Before the first check: nothing drawn.
            assert!(app.home_rows().is_empty());
            // The check answers with steps left, and the rest has answered
            // too: the list is drawn once, with the row already on top.
            let todo = |item| (item, hyprforge_setup::State::Todo { what: "x".into() });
            let _ = app.update(Message::Setup(modules::setup::Message::Checked(Box::new(modules::setup::Report {
                states: hyprforge_setup::ITEMS.iter().map(todo).collect(),
                record: Ok(Default::default()),
            }))));
            app.started -= HOME_SETTLES_BY;
            let rows = app.home_rows();
            assert_eq!(rows[0].label, "Finish setting up");
        });
    }
}

#[cfg(test)]
mod network_page_tests {
    use super::*;
    use crate::modules::network::{Message as NetworkMessage, NetworkFixture};

    fn app_in<T>(f: impl FnOnce(&mut App) -> T) -> T {
        crate::modules::with_temp_env(|_dir| {
            let (mut app, _) = App::new();
            f(&mut app)
        })
    }

    /// Something harmless to say to the Network module, for the shell to
    /// look at the answer after.
    fn nudge() -> Message {
        Message::Network(NetworkMessage::OutlineEnded(std::time::Instant::now()))
    }

    #[test]
    fn the_connected_networks_page_is_titled_with_its_name_and_its_crumbs_end_at_network() {
        app_in(|app| {
            let place = Place::Page(Page::NetworkDetails);
            assert_eq!(app.place_title_of(place), "Network details", "before anything is known");
            app.network.render_fixture_state(NetworkFixture::Details);
            assert_eq!(app.place_title_of(place), "Home-5G");
            assert_eq!(place.crumbs(), vec![Place::Group(Group::Connections), Place::Page(Page::Network)]);
            assert_eq!(app.place_title_of(Place::Page(Page::SavedNetworks)), "Saved networks");
            // Pressing the network in use opens its page, and the page above
            // it is Network.
            app.place = Place::Page(Page::Network);
            let _ = app.update(Message::Network(NetworkMessage::OpenDetails));
            assert_eq!(app.place, place);
            assert_eq!(place.up(), Some(Place::Page(Page::Network)));
            let _ = app.update(Message::Network(NetworkMessage::OpenSaved));
            assert_eq!(app.place, Place::Page(Page::SavedNetworks));
        });
    }

    #[test]
    fn the_networks_own_page_is_never_a_search_result_a_foot_link_or_a_screen_name() {
        app_in(|app| {
            app.network.render_fixture_state(NetworkFixture::Details);
            for query in ["network details", "details", "Home-5G", "network"] {
                app.search_query = query.into();
                assert!(
                    !app.results().pages.contains(&Page::NetworkDetails),
                    "{query:?} finds the page about one network"
                );
            }
            app.search_query = "saved networks".into();
            assert!(app.results().pages.contains(&Page::SavedNetworks), "the list of them is found");
            let foot: Vec<Page> = app.foot_links(Page::Network).into_iter().map(|(page, _)| page).collect();
            assert_eq!(foot, [Page::SavedNetworks]);
            assert!(place_from_cli("network-details").is_none());
            assert!(place_from_cli("Network details").is_none());
        });
    }

    #[test]
    fn a_network_that_disconnects_elsewhere_takes_its_page_back_to_network() {
        app_in(|app| {
            app.network.render_fixture_state(NetworkFixture::Details);
            app.place = Place::Page(Page::NetworkDetails);
            let _ = app.update(nudge());
            assert_eq!(app.place, Place::Page(Page::NetworkDetails), "still connected: it stays");
            app.network.render_fixture_state(NetworkFixture::Disconnected);
            let _ = app.update(nudge());
            assert_eq!(app.place, Place::Page(Page::Network), "an answer said it is not connected");
        });
    }

    #[test]
    fn a_failed_read_never_sends_the_networks_page_back() {
        app_in(|app| {
            app.network.render_fixture_state(NetworkFixture::Details);
            app.place = Place::Page(Page::NetworkDetails);
            app.network.render_fixture_state(NetworkFixture::NotAnswering);
            let _ = app.update(nudge());
            assert_eq!(app.place, Place::Page(Page::NetworkDetails));
            app.network.render_fixture_state(NetworkFixture::NotRunning);
            let _ = app.update(nudge());
            assert_eq!(app.place, Place::Page(Page::NetworkDetails), "nor is the service going away");
        });
    }

    #[test]
    fn saved_networks_goes_back_to_network_when_the_last_one_is_forgotten() {
        app_in(|app| {
            app.network.render_fixture_state(NetworkFixture::Saved);
            app.place = Place::Page(Page::SavedNetworks);
            let _ = app.update(nudge());
            assert_eq!(app.place, Place::Page(Page::SavedNetworks));
            app.network.render_fixture_state(NetworkFixture::Off);
            for id in ["/org/freedesktop/NetworkManager/Settings/1", "/org/freedesktop/NetworkManager/Settings/2"] {
                let _ = app.network.update(NetworkMessage::ForgetPressed(id.to_string()));
                let _ = app.network.update(NetworkMessage::Forgotten(id.to_string(), Ok(())));
            }
            let _ = app.update(nudge());
            assert_eq!(app.place, Place::Page(Page::Network));
        });
    }

    #[test]
    fn the_wifi_switch_is_found_by_search_and_outlined_when_opened() {
        app_in(|app| {
            app.network.render_fixture_state(NetworkFixture::Connected);
            app.search_query = "wi-fi".into();
            let results = app.results();
            let (page, entry) = results
                .settings
                .iter()
                .find(|(_, e)| e.label == "Wi-Fi")
                .cloned()
                .expect("the switch is a result");
            assert_eq!(page, Page::Network);
            assert_eq!(entry.shown.as_deref(), Some("On"));
            assert!(!app.network.is_wifi_outlined());
            let _ = app.update(Message::Reveal(page, entry.reveal));
            assert_eq!(app.place, Place::Page(Page::Network));
            assert!(app.network.is_wifi_outlined(), "the row is outlined once the page is open");
        });
    }

    #[test]
    fn network_never_raises_the_apply_bar_or_a_waiting_dot() {
        app_in(|app| {
            app.network.render_fixture_state(NetworkFixture::Connected);
            for page in [Page::Network, Page::NetworkDetails, Page::SavedNetworks] {
                assert!(!app.has_pending(page), "{page:?}");
                assert!(!app.page_unreadable(page), "{page:?}");
                app.place = Place::Page(page);
                assert!(app.pending().is_none(), "{page:?}");
            }
        });
    }

    // --- the list's own pictures: the verb under the pointer, the columns ---------

    /// The Network page at 1100 × 760 with Home-5G in use and two others in
    /// range, as the pictures draw it.
    fn on_the_page(app: &mut App) {
        app.network.render_fixture_state(NetworkFixture::Connected);
        app.place = Place::Page(Page::Network);
    }

    const SIZE: iced::Size = iced::Size::new(1100.0, 760.0);

    /// Where `label` is laid out in the window: its centre and bounds. Found
    /// in the tree, which holds a row's Connect whether the pointer is on it
    /// or not.
    fn bounds_of(app: &App, label: &str) -> iced::Rectangle {
        let mut sim = iced_test::Simulator::with_size(iced::Settings::default(), SIZE, app.settings_view());
        sim.find(label).unwrap_or_else(|_| panic!("something saying {label:?}")).bounds()
    }

    /// Whether `region` holds more than one colour: ink on a ground, as
    /// against a ground alone.
    fn inked(pixmap: &tiny_skia::Pixmap, region: iced::Rectangle) -> bool {
        let (x0, y0) = (region.x.floor().max(0.0) as u32, region.y.floor().max(0.0) as u32);
        let (x1, y1) = ((region.x + region.width).ceil() as u32, (region.y + region.height).ceil() as u32);
        let first = pixmap.pixel(x0, y0).expect("inside the picture");
        (y0..y1).any(|y| (x0..x1).any(|x| pixmap.pixel(x, y) != Some(first)))
    }

    #[test]
    fn a_networks_connect_shows_only_under_the_pointer() {
        app_in(|app| {
            on_the_page(app);
            // Where voldemort-guest's Connect is laid out: the first "Connect"
            // in the tree, because the rows above it (the connected network's
            // link) have none and voldemort-guest is the strongest of the rest.
            let row = bounds_of(app, "voldemort-guest");
            let verb = bounds_of(app, "Connect");
            assert!((verb.center_y() - row.center_y()).abs() < 4.0, "on voldemort-guest's own row");
            let region = verb.expand(2.0);
            let over = |y: f32| render::pixels_at(app, SIZE.width, SIZE.height, 1.0, Some(iced::Point::new(row.x + 120.0, y)));
            let clear = render::pixels(app, SIZE.width, SIZE.height, 1.0);
            assert!(!inked(&clear, region), "nothing is drawn where Connect would be while the pointer is elsewhere");
            assert!(inked(&over(row.center_y()), region), "Connect is drawn with the pointer on the row");
            // On another row, or above the page, it is not.
            let other = bounds_of(app, "Cafe Slytherin");
            assert!(!inked(&over(other.center_y()), region), "the pointer on another row shows that row's Connect, not this one's");
            assert!(!inked(&over(4.0), region));
            // And the connected network's row, a link to its own page, has no Connect at all.
            let home = bounds_of(app, "Home-5G");
            let tinted = over(home.center_y());
            assert!(!inked(&tinted, region));
        });
    }

    #[test]
    fn connect_on_a_row_does_what_pressing_the_row_does() {
        app_in(|app| {
            on_the_page(app);
            let mut sim = iced_test::Simulator::with_size(iced::Settings::default(), SIZE, app.settings_view());
            let row = sim.find("voldemort-guest").unwrap().bounds();
            let verb = sim.find("Connect").unwrap().bounds();
            assert!((verb.center_y() - row.center_y()).abs() < 4.0, "on voldemort-guest's own row");
            crate::modules::testing::press_at(&mut sim, verb.center());
            let pressed_verb: Vec<Message> = sim.into_messages().collect();
            let mut sim = iced_test::Simulator::with_size(iced::Settings::default(), SIZE, app.settings_view());
            crate::modules::testing::press_at(&mut sim, iced::Point::new(row.x + 40.0, row.center_y()));
            let pressed_row: Vec<Message> = sim.into_messages().collect();
            let named = |sent: &[Message]| match sent {
                [Message::Network(NetworkMessage::RowClicked(ssid))] => Some(ssid.to_display_string()),
                _ => None,
            };
            assert_eq!(named(&pressed_verb).as_deref(), Some("voldemort-guest"), "{pressed_verb:?}");
            assert_eq!(named(&pressed_row), named(&pressed_verb), "the verb and the row are one press");
        });
    }

    #[test]
    fn the_lock_and_the_bars_line_up_in_their_own_columns_on_every_row() {
        app_in(|app| {
            on_the_page(app);
            let clear = render::pixels(app, SIZE.width, SIZE.height, 1.0);
            // The control zone: right of everything a label or hint says.
            let (from, to) = (880u32, 1100u32);
            // The columns of ink in a row's band, as runs of x with a gap of
            // more than 8 between one run and the next.
            let runs = |label: &str| -> Vec<(u32, u32)> {
                let band = bounds_of(app, label);
                // From a little above the label to a little below it: inside the
                // row, clear of the hairlines between rows, and across the
                // glyphs, which sit at the row's own middle.
                let (y0, y1) = ((band.center_y() - 14.0) as u32, (band.center_y() + 24.0) as u32);
                let ground = clear.pixel(to - 1, y0).unwrap();
                let mut xs: Vec<u32> = (from..to)
                    .filter(|&x| (y0..y1).any(|y| clear.pixel(x, y) != Some(ground)))
                    .collect();
                xs.dedup();
                let mut runs: Vec<(u32, u32)> = Vec::new();
                for x in xs {
                    match runs.last_mut() {
                        Some((_, end)) if x - *end <= 8 => *end = x,
                        _ => runs.push((x, x)),
                    }
                }
                runs
            };
            let connected = runs("Home-5G"); // lock, bars, chevron
            let open = runs("voldemort-guest"); // bars
            let secured = runs("Cafe Slytherin"); // lock, bars
            assert_eq!(connected.len(), 3, "lock, bars, chevron: {connected:?}");
            assert_eq!(secured.len(), 2, "lock and bars: {secured:?}");
            assert_eq!(open.len(), 1, "an open network has bars and an empty place where the lock is: {open:?}");
            assert_eq!(connected[0].0, secured[0].0, "the lock stands in one column");
            assert_eq!(connected[1].0, secured[1].0, "the bars stand in one column…");
            assert_eq!(open[0].0, secured[1].0, "…whether or not a lock is beside them");
            assert!(open[0].1 <= connected[2].0, "and the chevron is its own column, after them");
        });
    }
}

#[cfg(test)]
mod bluetooth_page_tests {
    use super::*;
    use crate::modules::bluetooth::{BluetoothFixture, Message as BluetoothMessage};
    use hyprforge_bluetooth::Address;

    fn app_in<T>(f: impl FnOnce(&mut App) -> T) -> T {
        crate::modules::with_temp_env(|_dir| {
            let (mut app, _) = App::new();
            f(&mut app)
        })
    }

    /// Something harmless to say to the Bluetooth module, for the shell to look
    /// at the answer after.
    fn nudge() -> Message {
        Message::Bluetooth(BluetoothMessage::OutlineEnded(std::time::Instant::now()))
    }

    fn wh() -> Address {
        Address::new("00:00:00:00:00:02")
    }

    #[test]
    fn a_devices_page_is_titled_with_its_name_and_its_crumbs_end_at_bluetooth() {
        app_in(|app| {
            let place = Place::Page(Page::BluetoothDevice);
            assert_eq!(app.place_title_of(place), "Bluetooth device", "before anything is known");
            app.bluetooth.render_fixture_device();
            assert_eq!(app.place_title_of(place), "WH-1000XM5");
            assert_eq!(place.crumbs(), vec![Place::Group(Group::Connections), Place::Page(Page::Bluetooth)]);
            // Pressing a paired device's row opens its page, and the page above it is Bluetooth.
            app.bluetooth.render_fixture_state(BluetoothFixture::Connected);
            app.place = Place::Page(Page::Bluetooth);
            let _ = app.update(Message::Bluetooth(BluetoothMessage::OpenDevice(wh())));
            assert_eq!(app.place, place);
            assert_eq!(place.up(), Some(Place::Page(Page::Bluetooth)));
        });
    }

    #[test]
    fn a_devices_own_page_is_never_a_search_result_a_foot_link_or_a_screen_name() {
        app_in(|app| {
            app.bluetooth.render_fixture_device();
            for query in ["bluetooth device", "WH-1000XM5", "device"] {
                app.search_query = query.into();
                assert!(!app.results().pages.contains(&Page::BluetoothDevice), "{query:?} finds the page about one device");
            }
            assert!(app.foot_links(Page::Bluetooth).is_empty(), "no link at the foot of Bluetooth");
            assert!(place_from_cli("bluetooth-device").is_none() && place_from_cli("Bluetooth device").is_none());
        });
    }

    #[test]
    fn a_device_that_stops_being_paired_takes_its_page_back_to_bluetooth() {
        app_in(|app| {
            app.bluetooth.render_fixture_device();
            app.place = Place::Page(Page::BluetoothDevice);
            let _ = app.update(nudge());
            assert_eq!(app.place, Place::Page(Page::BluetoothDevice), "still paired: it stays");
            // Forgotten here: the page has nothing left to be about.
            let _ = app.bluetooth.update(BluetoothMessage::ForgetPressed(wh()));
            let _ = app.bluetooth.update(BluetoothMessage::Forgotten(wh(), Ok(())));
            let _ = app.update(nudge());
            assert_eq!(app.place, Place::Page(Page::Bluetooth), "forgetting goes back");
        });
    }

    #[test]
    fn a_failed_read_never_sends_the_device_page_back() {
        app_in(|app| {
            app.bluetooth.render_fixture_device();
            app.place = Place::Page(Page::BluetoothDevice);
            app.bluetooth.render_fixture_state(BluetoothFixture::NotAnswering);
            let _ = app.update(nudge());
            assert_eq!(app.place, Place::Page(Page::BluetoothDevice));
            app.bluetooth.render_fixture_state(BluetoothFixture::NotRunning);
            let _ = app.update(nudge());
            assert_eq!(app.place, Place::Page(Page::BluetoothDevice), "nor is the service going away");
        });
    }

    #[test]
    fn a_dongle_pulled_while_a_devices_page_is_open_takes_the_page_back_to_bluetooth() {
        app_in(|app| {
            app.bluetooth.render_fixture_device();
            app.place = Place::Page(Page::BluetoothDevice);
            app.bluetooth.render_fixture_state(BluetoothFixture::NoAdapter);
            let _ = app.update(nudge());
            assert_eq!(app.place, Place::Page(Page::Bluetooth), "not two empty lists under a device's name");
        });
    }

    #[test]
    fn the_bluetooth_switch_is_found_by_search_and_outlined_when_opened() {
        app_in(|app| {
            app.bluetooth.render_fixture_state(BluetoothFixture::Connected);
            app.search_query = "bluetooth".into();
            let results = app.results();
            let (page, entry) = results
                .settings
                .iter()
                .find(|(_, e)| e.label == "Bluetooth")
                .cloned()
                .expect("the switch is a result");
            assert_eq!(page, Page::Bluetooth);
            assert!(!app.bluetooth.is_bluetooth_outlined());
            let _ = app.update(Message::Reveal(page, entry.reveal));
            assert_eq!(app.place, Place::Page(Page::Bluetooth));
            assert!(app.bluetooth.is_bluetooth_outlined());
        });
    }

    #[test]
    fn bluetooth_never_raises_the_apply_bar_or_a_waiting_dot() {
        app_in(|app| {
            app.bluetooth.render_fixture_state(BluetoothFixture::Connected);
            for page in [Page::Bluetooth, Page::BluetoothDevice] {
                assert!(!app.has_pending(page), "{page:?}");
                assert!(!app.page_unreadable(page), "{page:?}");
                app.place = Place::Page(page);
                assert!(app.pending().is_none(), "{page:?}");
            }
        });
    }

    /// The bar every way out of the page has to clear: opening it with the
    /// adapter on starts looking, and each of these stops what it started. The
    /// tasks are never run (this is the real app); the module's own state says
    /// whether a stop was asked for.
    fn looking(app: &mut App) {
        app.bluetooth.render_fixture_state(BluetoothFixture::Connected);
        let _ = app.update(Message::Go(Place::Page(Page::Bluetooth)));
        assert_eq!(app.bluetooth.discovery_state(), "starting", "opening the page starts it");
        let _ = app.bluetooth.update(BluetoothMessage::DiscoverySet(true, Ok(())));
        assert_eq!(app.bluetooth.discovery_state(), "on");
    }

    #[test]
    fn every_way_of_leaving_the_bluetooth_page_stops_looking() {
        type Way = (&'static str, fn(&mut App));
        let ways: [Way; 6] = [
            ("Go to Home", |app| {
                let _ = app.update(Message::Go(Place::Home));
            }),
            ("Back", |app| {
                let _ = app.update(Message::Back);
            }),
            ("an external request", |app| {
                let _ = app.update(Message::ExternalRequest(ipc::Signal::ShowScreen("power".into())));
            }),
            ("a search result on another page", |app| {
                let _ = app.update(Message::Reveal(Page::BatteryAndPower, vec![Message::Noop]));
            }),
            ("a device's own page", |app| {
                let _ = app.update(Message::Bluetooth(BluetoothMessage::OpenDevice(Address::new("00:00:00:00:00:02"))));
            }),
            ("closing the window", |app| {
                let id = window::Id::unique();
                app.main_window = Some(id);
                let _ = app.update(Message::WindowClosed(id));
            }),
        ];
        for (name, leave) in ways {
            app_in(|app| {
                looking(app);
                leave(app);
                assert!(!app.bluetooth.is_viewing(), "{name}: the page is not on screen");
                assert_eq!(app.bluetooth.discovery_state(), "stopping", "{name}: a stop was asked for");
            });
        }
    }

    #[test]
    fn looking_starts_only_from_the_bluetooth_page_being_open() {
        app_in(|app| {
            app.bluetooth.render_fixture_state(BluetoothFixture::Connected);
            // Not from Home, a group's page, the device's page, a refresh or a search.
            for place in [Place::Home, Place::Group(Group::Connections), Place::Page(Page::BluetoothDevice), Place::Page(Page::Network)] {
                let _ = app.update(Message::Go(place));
                assert_eq!(app.bluetooth.discovery_state(), "off", "{place:?}");
            }
            let _ = app.update(Message::RefreshActive);
            let _ = app.update(Message::Bluetooth(BluetoothMessage::Refresh));
            assert_eq!(app.bluetooth.discovery_state(), "off");
            // And once from the page, not again for being told again.
            let _ = app.update(Message::Go(Place::Page(Page::Bluetooth)));
            assert_eq!(app.bluetooth.discovery_state(), "starting");
        });
    }
}

#[cfg(test)]
mod sharing_page_tests {
    use super::*;
    use crate::modules::desktop::{Field, Message as DesktopMessage, Row as SharingRow, SharingFixture};
    use crate::states::{PageState, COULDNT_READ};

    fn app_in<T>(f: impl FnOnce(&mut App) -> T) -> T {
        crate::modules::with_temp_env(|_dir| {
            let (mut app, _) = App::new();
            f(&mut app)
        })
    }

    fn desktop(message: DesktopMessage) -> Message {
        Message::Desktop(message)
    }

    #[test]
    fn the_sharing_page_is_the_shells_own_over_the_desktop_module() {
        app_in(|app| {
            assert_eq!(body(Page::Sharing), Body::Composed(Composed::Sharing));
            // Opening Sharing points Desktop at its screen sharing tab, whatever it showed last: Import reads it.
            let _ = app.update(Message::Go(Place::Page(Page::MoreSleepSettings)));
            assert_eq!(app.desktop.current_tab(), modules::desktop::Tab::Idle);
            let _ = app.update(Message::Go(Place::Page(Page::Sharing)));
            assert_eq!(app.host(), Some(Host::Desktop));
            assert_eq!(app.desktop.current_tab(), modules::desktop::Tab::ScreenSharing);
            assert!(app.header_actions(FontScale::default()).is_none(), "no module button over a composed page");
            assert!(app.screen().is_none());
            app.prefs.show_config_names = true;
            assert_eq!(app.program_line(), None);
            let _ = app.settings_view();
            assert!(app.foot_links(Page::Sharing).is_empty(), "no page under it to link to");
        });
    }

    /// Sharing in the order a person thinks about it (the owner,
    /// 2026-12-15): three labelled lists, the apps hidden from the people
    /// watching first of all, and 8-bit capture saying when it matters.
    #[test]
    fn sharing_is_three_labelled_lists_with_the_hidden_apps_first() {
        app_in(|app| {
            let _ = app.update(Message::Go(Place::Page(Page::Sharing)));
            let scale = FontScale::default();
            let mut sim = iced_test::simulator(app.sharing_view(scale));
            let mut y = |label: &str| modules::testing::row_y(&mut sim, label);
            let order = [
                y("What others see"),
                y("Apps hidden when sharing"),
                y("Show the pointer in a shared screen"),
                y("When an app asks to share"),
                y("Apps remember what I chose to share"),
                y("If sharing doesn't work right"),
                y("Use the slower capture path"),
                y("8-bit screen capture"),
                y("Some recorders need this on a 10-bit screen"),
            ];
            assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
        });
    }

    #[test]
    fn the_sharing_dot_is_for_sharing_drafts_only_and_never_a_wallpaper_draft() {
        app_in(|app| {
            // A Wallpaper draft is Desktop's too, in the same map.
            let _ = app.update(desktop(DesktopMessage::WallpaperChanged(0, Field::Timeout, "7".into())));
            assert!(app.has_pending(Page::Wallpaper));
            assert!(!app.has_pending(Page::Sharing));
            assert!(!app.waiting_groups().contains(&Group::Connections), "no dot on Connections for it");

            // An everyday row and a frame rate alike are Sharing's.
            let _ = app.update(desktop(DesktopMessage::PortalToggled(Field::AllowToken, true)));
            assert!(app.has_pending(Page::Sharing));
            assert!(app.waiting_groups().contains(&Group::Connections));
            let _ = app.update(desktop(DesktopMessage::PortalToggled(Field::AllowToken, false)));
            assert!(!app.has_pending(Page::Sharing));
            let _ = app.update(desktop(DesktopMessage::PortalChanged(Field::MaxFps, "30".into())));
            assert!(app.has_pending(Page::Sharing));
            assert!(app.waiting_groups().contains(&Group::Connections));
        });
    }

    #[test]
    fn one_apply_bar_counts_every_sharing_row_and_can_take_the_changes_back() {
        app_in(|app| {
            let _ = app.update(Message::Go(Place::Page(Page::Sharing)));
            assert!(app.pending().is_none());
            let _ = app.update(desktop(DesktopMessage::PortalToggled(Field::AllowToken, true)));
            let _ = app.update(desktop(DesktopMessage::PortalChanged(Field::MaxFps, "30".into())));
            let bar = app.pending().expect("the bar");
            assert_eq!(bar.summary, hyprforge_ui::widgets::pending_label(2), "two changes, counted together");
            assert!(matches!(bar.apply, Message::Desktop(DesktopMessage::Commit)));
            assert!(matches!(bar.discard, Some(Message::Desktop(DesktopMessage::DiscardSharing))));
            // Leaving the page keeps the draft.
            let _ = app.update(Message::Go(Place::Page(Page::Network)));
            assert!(app.has_pending(Page::Sharing));
        });
    }

    /// 8-bit screen capture is Advanced's setting drawn on Sharing (the
    /// owner's call, 2026-12-14): off Advanced's list and its search, on
    /// Sharing's, counted in Sharing's one bar — and Sharing's Apply writes
    /// it without writing a change that waits on Advanced.
    #[test]
    fn eight_bit_capture_is_on_sharing_not_advanced_and_sharings_apply_leaves_advanceds_changes_waiting() {
        use crate::modules::catalog_screen::Message as Catalog;
        use hyprforge_core::hlconfig::{storage, Value};
        app_in(|app| {
            const KEY: &str = crate::modules::system::SCREENCOPY_8BIT;
            let found = |app: &mut App, words: &str| {
                let _ = app.update(Message::SearchChanged(words.into()));
                app.results().settings.iter().map(|(page, e)| (*page, e.key)).filter(|(_, k)| *k == KEY).collect::<Vec<_>>()
            };
            assert_eq!(found(app, "8-bit screen capture"), [(Page::Sharing, KEY)], "found on Sharing only");
            let _ = app.update(Message::SearchChanged(String::new()));

            // A change on Advanced, then one on Sharing's own row and the 8-bit row.
            let _ = app.update(Message::System(Catalog::Set("misc:focus_on_activate", Value::Bool(true))));
            assert!(!app.has_pending(Page::Sharing), "Advanced's change is not Sharing's dot");
            let _ = app.update(Message::System(Catalog::Set(KEY, Value::Bool(false))));
            assert!(app.has_pending(Page::Sharing));
            let _ = app.update(desktop(DesktopMessage::PortalToggled(Field::AllowToken, true)));
            let _ = app.update(Message::Go(Place::Page(Page::Sharing)));
            let bar = app.pending().expect("Sharing's bar");
            assert_eq!(bar.summary, hyprforge_ui::widgets::pending_label(2), "its two rows, not Advanced's");
            let _ = app.update(bar.apply);

            let system = storage::load(&hyprforge_core::paths::hyprforge_config_dir().join("system.toml")).unwrap();
            assert_eq!(system.get(KEY), Some(&Value::Bool(false)), "8-bit capture written");
            assert_eq!(system.get("misc:focus_on_activate"), None, "Advanced's change not written from Sharing");
            assert!(app.system.changes_in(&["misc:focus_on_activate"]) == 1, "and still waiting there");
            assert!(app.pending().is_none() || app.desktop.sharing_change_count() == 0);
        });
    }

    /// Keyboard and mouse's long tail and Focus follows the pointer are drawn
    /// on Advanced (the owner's call, 2026-12-15): found there, counted in
    /// Advanced's one bar and not Keyboard and mouse's, and Advanced's Apply
    /// writes them to `input.toml` beside its own — leaving a change that
    /// waits on Keyboard and mouse where it is.
    #[test]
    fn keyboard_and_mouses_long_tail_is_on_advanced_in_its_bar_and_its_apply() {
        use crate::modules::catalog_screen::Message as Catalog;
        use hyprforge_core::hlconfig::{storage, Value};
        app_in(|app| {
            let found = |app: &mut App, words: &str, key: &str| {
                let _ = app.update(Message::SearchChanged(words.into()));
                let pages: Vec<Page> = app.results().settings.iter().filter(|(_, e)| e.key == key).map(|(p, _)| *p).collect();
                let _ = app.update(Message::SearchChanged(String::new()));
                pages
            };
            assert_eq!(found(app, "Focus follows the pointer", "input:follow_mouse"), [Page::Advanced]);
            assert_eq!(found(app, "Layout rules", "input:kb_rules"), [Page::Advanced]);

            // Drawn among System's: focus with Behaviour's rows, the rest in a group of its own.
            let _ = app.update(Message::Go(Place::Page(Page::Advanced)));
            let y = |app: &App, text: &str| {
                let mut sim = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(1100.0, 6000.0), app.settings_view());
                sim.find(text).unwrap_or_else(|_| panic!("{text}")).bounds().y
            };
            assert!(y(app, "Behavior") < y(app, "Focus follows the pointer"));
            assert!(y(app, "Focus follows the pointer") < y(app, "Let apps take focus"), "the first of Behavior's focus rows");
            assert!(y(app, "Hardware quirks") < y(app, "Keyboard and mouse") && y(app, "Keyboard and mouse") < y(app, "Layout rules"), "the last group");

            // One change on each module's rows, and one waiting on Keyboard and mouse.
            let _ = app.update(Message::System(Catalog::Set("misc:focus_on_activate", Value::Bool(true))));
            let _ = app.update(Message::Input(Catalog::Set("input:kb_rules", Value::Text("evdev".into()))));
            let _ = app.update(Message::Input(Catalog::Set("input:repeat_rate", Value::Int(40))));
            assert!(app.has_pending(Page::Advanced) && app.has_pending(Page::KeyboardAndMouse));
            let bar = app.pending().expect("Advanced's bar");
            assert_eq!(bar.summary, hyprforge_ui::widgets::pending_label(2), "its two rows, not Keyboard and mouse's");
            let _ = app.update(Message::Go(Place::Page(Page::KeyboardAndMouse)));
            assert_eq!(app.pending().expect("Keyboard and mouse's bar").summary, hyprforge_ui::widgets::pending_label(1));
            let _ = app.update(Message::Go(Place::Page(Page::Advanced)));
            let _ = app.update(bar.apply);

            let dir = hyprforge_core::paths::hyprforge_config_dir();
            let input = storage::load(&dir.join("input.toml")).unwrap();
            assert_eq!(input.get("input:kb_rules"), Some(&Value::Text("evdev".into())), "Advanced's input row written");
            assert_eq!(input.get("input:repeat_rate"), None, "Keyboard and mouse's change not written from Advanced");
            assert_eq!(storage::load(&dir.join("system.toml")).unwrap().get("misc:focus_on_activate"), Some(&Value::Bool(true)));
            assert!(app.has_pending(Page::KeyboardAndMouse), "and still waiting there");

            // Discard on Advanced takes only what is on Advanced.
            let _ = app.update(Message::Input(Catalog::Set("input:follow_mouse", Value::Int(0))));
            let _ = app.update(Message::DiscardAdvanced);
            assert!(!app.has_pending(Page::Advanced) && app.has_pending(Page::KeyboardAndMouse));
        });
    }

    /// An app hidden when sharing is Window rules' change, drawn on
    /// Sharing: in Sharing's one bar with the others, applied by its Apply,
    /// and its dialog is Sharing's dialog.
    #[test]
    fn an_app_hidden_when_sharing_is_in_sharings_bar_and_its_dialog_is_sharings() {
        use crate::modules::window_rules::{Message as Rules, OpenApp};
        app_in(|app| {
            let _ = app.update(Message::Go(Place::Page(Page::Sharing)));
            let _ = app.update(Message::WindowRules(Rules::OpenHide));
            assert!(app.dialog_open(), "the list is a card over Sharing");
            let _ = app.update(Message::WindowRules(Rules::HideChosen(OpenApp { class: "signal".into(), label: "Signal".into() })));
            let _ = app.update(Message::WindowRules(Rules::HideConfirm));
            assert!(!app.dialog_open());
            assert!(app.has_pending(Page::Sharing));
            let _ = app.update(desktop(DesktopMessage::PortalToggled(Field::AllowToken, true)));
            let bar = app.pending().expect("Sharing's bar");
            assert_eq!(bar.summary, hyprforge_ui::widgets::pending_label(2));
            let _ = app.update(bar.apply);
            assert_eq!(app.window_rules.hidden_change_count(), 0);
            assert_eq!(app.window_rules.hidden_apps(), ["signal"]);
            let stored = hyprforge_windowrules::storage::load(&hyprforge_core::paths::window_rules_toml_path()).unwrap();
            assert!(stored.rules.iter().any(|r| r.effects.no_screen_share == Some(true)));
            // Opened, then the page is left another way (a link from the
            // tray, `--screen`): it is closed, not waiting for the next visit.
            let _ = app.update(Message::WindowRules(Rules::OpenHide));
            app.place = Place::Page(Page::Network);
            app.open_tabs();
            app.place = Place::Page(Page::Sharing);
            assert!(!app.dialog_open(), "it did not come back with the page");
        });
    }

    #[test]
    fn sharings_discard_takes_back_its_rows_from_both_modules_and_nothing_of_advanceds() {
        use crate::modules::catalog_screen::Message as Catalog;
        use hyprforge_core::hlconfig::Value;
        app_in(|app| {
            const KEY: &str = crate::modules::system::SCREENCOPY_8BIT;
            let _ = app.update(Message::System(Catalog::Set("misc:focus_on_activate", Value::Bool(true))));
            let _ = app.update(Message::System(Catalog::Set(KEY, Value::Bool(false))));
            let _ = app.update(desktop(DesktopMessage::PortalToggled(Field::AllowToken, true)));
            let _ = app.update(Message::Go(Place::Page(Page::Sharing)));
            let discard = app.pending().and_then(|bar| bar.discard).expect("it can be taken back");
            let _ = app.update(discard);
            assert!(!app.has_pending(Page::Sharing));
            assert_eq!(app.system.changes_in(&[KEY]), 0);
            assert_eq!(app.system.changes_in(&["misc:focus_on_activate"]), 1, "Advanced's still waits");
        });
    }

    #[test]
    fn advanced_no_longer_lists_eight_bit_capture() {
        app_in(|app| {
            let _ = app.update(Message::Go(Place::Page(Page::Advanced)));
            // Filtered for, so a row folded under More would be drawn too.
            let _ = app.update(Message::System(crate::modules::catalog_screen::Message::FilterChanged("8-bit".into())));
            let mut sim = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 8000.0), app.settings_view());
            assert!(sim.find("8-bit screen capture").is_err(), "8-bit capture is drawn on Sharing now");
            assert!(sim.find("Nothing matches “8-bit”.").is_ok(), "the filter ran and found nothing");
        });
    }

    /// The bar, the dot and Apply agree on each Desktop-hosted page: they
    /// speak for that page's own changes and no other's.
    #[test]
    fn each_desktop_page_bar_counts_and_dots_only_its_own_changes() {
        use hyprforge_ui::widgets::pending_label;
        app_in(|app| {
            let _ = app.update(Message::Go(Place::Page(Page::Wallpaper)));
            let _ = app.update(desktop(DesktopMessage::WallpaperChanged(0, Field::Timeout, "7".into())));
            let _ = app.update(desktop(DesktopMessage::PortalToggled(Field::AllowToken, true)));
            let _ = app.update(desktop(DesktopMessage::PortalChanged(Field::MaxFps, "30".into())));
            for (page, own) in [(Page::Wallpaper, 1), (Page::Sharing, 2), (Page::NightLight, 0), (Page::MoreSleepSettings, 0)] {
                let _ = app.update(Message::Go(Place::Page(page)));
                match app.pending() {
                    Some(bar) => assert_eq!(bar.summary, pending_label(own), "{page:?}"),
                    None => assert_eq!(own, 0, "{page:?} has no bar but waits on {own}"),
                }
                assert_eq!(app.has_pending(page), own > 0, "{page:?}");
            }
        });
    }

    #[test]
    fn sharing_still_says_couldnt_read_your_settings_once_it_is_composed() {
        crate::modules::with_temp_env(|_dir| {
            let path = hyprforge_core::paths::hyprforge_config_dir().join("screen-sharing.toml");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "max_fps = [not toml\n").unwrap();
            let (app, _) = App::new();
            // A composed body used to be `false` for every page.
            assert!(app.page_unreadable(Page::Sharing));
            assert!(!app.page_unreadable(Page::Wallpaper), "and only the pages that file is behind");
            let facts = app.facts();
            assert!(facts.unreadable.contains(&Page::Sharing));
            let rows = states::group_rows(&facts, &[Page::Network, Page::Sharing]);
            let sharing = rows.iter().find(|r| r.opens == Page::Sharing).unwrap();
            assert_eq!(
                sharing.state,
                Some(PageState { text: COULDNT_READ.into(), tone: Tone::Warning }),
                "the group page, word for word"
            );
        });
    }

    #[test]
    fn a_sharing_setting_is_found_by_its_words_and_opens_outlined() {
        app_in(|app| {
            // By its words, and by its title.
            let _ = app.update(Message::SearchChanged("frame rate".into()));
            let found = app.results();
            assert!(found.pages.contains(&Page::Sharing));
            let (page, entry) =
                found.settings.iter().find(|(_, e)| e.label == "Frame rate").cloned().expect("the row itself is found");
            assert_eq!(page, Page::Sharing);
            // By its screencopy key: as the setting while names are hidden, as a key while shown.
            let _ = app.update(Message::SearchChanged("max_fps".into()));
            assert!(app.results().settings.iter().any(|(_, e)| e.label == "Frame rate"));
            app.prefs.show_config_names = true;
            let _ = app.update(Message::SearchChanged("screencopy:custom_cursor_mode".into()));
            let results = app.results();
            assert!(
                results.settings.iter().chain(results.keys.iter()).any(|(p, e)| *p == Page::Sharing && e.label == "Show the pointer in a shared screen"),
                "found by its key"
            );
            let _ = app.update(Message::Reveal(page, entry.reveal));
            assert_eq!(app.place, Place::Page(Page::Sharing));
            assert!(app.desktop.is_outlined(SharingRow::FrameRate));
            assert!(!app.desktop.is_outlined(SharingRow::Picker));
        });
    }

    #[test]
    fn every_sharing_page_name_old_and_new_opens_sharing() {
        for name in ["screen-sharing", "screensharing", "sharing", "more-sharing-settings"] {
            assert_eq!(place_from_cli(name), Some(Place::Page(Page::Sharing)), "--screen {name}");
            assert!(screen_name_is_known(name));
        }
    }

    #[test]
    fn every_sharing_picture_draws_without_naming_a_program_it_was_not_asked_to() {
        app_in(|app| {
            for state in [
                SharingFixture::Plain,
                SharingFixture::Draft,
                SharingFixture::MoreDraft,
                SharingFixture::AfterApply,
                SharingFixture::RestartFailed,
                SharingFixture::SaveFailed,
                SharingFixture::ApplyFailed,
                SharingFixture::Unreadable,
            ] {
                app.place = Place::Page(Page::Sharing);
                app.desktop.render_fixture_sharing(state);
                let _ = app.settings_view();
            }
        });
    }
}

#[cfg(test)]
mod keyboard_page_tests {
    //! Keyboard and mouse and More keyboard and mouse settings in the shell:
    //! which module draws them, where their dot goes, what the search finds
    //! and where it takes you.
    use super::*;
    use crate::modules::input::Message as InputMessage;
    use crate::places::Parent;
    use crate::states::{PageState, Reading};
    use hyprforge_core::hlconfig::Value;

    fn app_in<T>(f: impl FnOnce(&mut App) -> T) -> T {
        crate::modules::with_temp_env(|_dir| {
            let (mut app, _) = App::new();
            app.main_window = Some(window::Id::unique());
            f(&mut app)
        })
    }

    fn change(app: &mut App) {
        let _ = app.update(Message::Input(InputMessage::Set("input:numlock_by_default", Value::Bool(true))));
    }

    #[test]
    fn the_two_pages_are_the_shells_own_over_the_input_module() {
        assert_eq!(body(Page::KeyboardAndMouse), Body::Composed(Composed::KeyboardAndMouse));
        assert_eq!(body(Page::MoreKeyboardAndMouse), Body::Composed(Composed::MoreKeyboardAndMouse));
        assert_eq!(body(Page::KeyboardAndMouse).host(), Some(Host::Input));
        assert_eq!(body(Page::MoreKeyboardAndMouse).host(), Some(Host::Input));
        assert_eq!(Page::MoreKeyboardAndMouse.parent(), Parent::Page(Page::KeyboardAndMouse));
        assert_eq!(Page::KeyboardAndMouse.children(), vec![Page::MoreKeyboardAndMouse, Page::TouchpadGestures]);
        for name in ["keyboard-mouse", "input", "keyboard", "mouse"] {
            assert_eq!(place_from_cli(name), Some(Place::Page(Page::KeyboardAndMouse)), "--screen {name}");
        }
        assert_eq!(place_from_cli("more-keyboard-and-mouse"), Some(Place::Page(Page::MoreKeyboardAndMouse)));
        assert!(SCREEN_NAMES.contains(&"more-keyboard-and-mouse"));
    }

    #[test]
    fn a_link_opens_the_page_and_back_returns_to_keyboard_and_mouse() {
        app_in(|app| {
            let _ = app.update(Message::Go(Place::Page(Page::KeyboardAndMouse)));
            let _ = app.update(Message::Input(InputMessage::Open(Page::MoreKeyboardAndMouse)));
            assert_eq!(app.place, Place::Page(Page::MoreKeyboardAndMouse));
            assert_eq!(
                Place::Page(Page::MoreKeyboardAndMouse).crumbs(),
                vec![Place::Group(Group::Devices), Place::Page(Page::KeyboardAndMouse)]
            );
            let _ = app.update(Message::Back);
            assert_eq!(app.place, Place::Page(Page::KeyboardAndMouse));
            let _ = app.update(Message::Input(InputMessage::Open(Page::TouchpadGestures)));
            assert_eq!(app.place, Place::Page(Page::TouchpadGestures));
        });
    }

    /// What is plugged in is read when either page is opened, and not when
    /// moving between them.
    #[test]
    fn opening_either_page_reads_what_is_plugged_in_and_leaving_stops_asking() {
        app_in(|app| {
            assert!(!app.input.viewing);
            let _ = app.update(Message::Go(Place::Page(Page::KeyboardAndMouse)));
            assert!(app.input.viewing);
            let _ = app.update(Message::Go(Place::Page(Page::MoreKeyboardAndMouse)));
            assert!(app.input.viewing, "moving between its two pages is still being on it");
            let _ = app.update(Message::Go(Place::Page(Page::Displays)));
            assert!(!app.input.viewing);
        });
    }

    #[test]
    fn a_waiting_change_on_the_more_page_shows_the_dot_on_its_link_on_keyboard_and_mouse_and_on_devices() {
        app_in(|app| {
            let _ = app.update(Message::Go(Place::Page(Page::MoreKeyboardAndMouse)));
            assert!(!app.has_pending(Page::MoreKeyboardAndMouse) && app.waiting_groups().is_empty());
            change(app);
            // The page itself, the page that links to it, and the group.
            assert!(app.has_pending(Page::MoreKeyboardAndMouse));
            assert!(app.has_pending(Page::KeyboardAndMouse), "one draft under both pages");
            assert!(crate::states::waiting_under(&app.facts(), Page::KeyboardAndMouse));
            assert_eq!(app.waiting_groups(), vec![Group::Devices]);
            // From elsewhere too: the draft is not lost by leaving.
            let _ = app.update(Message::Go(Place::Group(Group::Devices)));
            let rows = states::group_rows(&app.facts(), &Group::Devices.pages());
            assert!(rows.iter().find(|r| r.opens == Page::KeyboardAndMouse).unwrap().waiting, "its row on Devices");
            // One bar for both pages, counting the one change.
            let on_more = {
                let _ = app.update(Message::Go(Place::Page(Page::MoreKeyboardAndMouse)));
                app.pending().expect("the bar").summary
            };
            let _ = app.update(Message::Go(Place::Page(Page::KeyboardAndMouse)));
            assert_eq!(app.pending().expect("the bar").summary, on_more);
            assert_eq!(on_more, "1 pending change");
            // Discarding takes the draft back, and the dots go with it.
            let _ = app.update(Message::Input(InputMessage::DiscardDrafts));
            assert!(!app.has_pending(Page::KeyboardAndMouse) && app.waiting_groups().is_empty());
        });
    }

    #[test]
    fn an_unreadable_input_file_makes_both_pages_and_the_devices_row_say_so() {
        app_in(|app| {
            let path = hyprforge_core::paths::input_toml_path();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "= = =").unwrap();
            app.input.reload_store();
            assert!(app.page_unreadable(Page::KeyboardAndMouse) && app.page_unreadable(Page::MoreKeyboardAndMouse));
            let rows = states::group_rows(&app.facts(), &Group::Devices.pages());
            let row = rows.iter().find(|r| r.opens == Page::KeyboardAndMouse).unwrap();
            assert_eq!(row.state, Some(PageState { text: states::COULDNT_READ.into(), tone: states::Tone::Warning }));
        });
    }

    #[test]
    fn the_devices_row_says_the_layout_by_its_name_once_it_is_known() {
        app_in(|app| {
            app.input.render_fixture(crate::modules::input::InputFixture::Laptop);
            let rows = states::group_rows(&app.facts(), &Group::Devices.pages());
            let row = rows.iter().find(|r| r.opens == Page::KeyboardAndMouse).unwrap();
            assert_eq!(row.state.as_ref().map(|s| s.text.as_str()), Some("English (US)"));
            // What is stored, not a draft: a layout list chosen and not applied
            // is not what the row says until it is.
            let _ = app.update(Message::Input(InputMessage::Set("input:kb_layout", Value::Text("us,de".into()))));
            assert_eq!(app.facts().keyboard_layouts, Some(vec!["English (US)".to_string()]), "what is stored, not a draft");
        });
    }

    #[test]
    fn every_input_setting_is_found_by_its_words_and_opens_on_the_page_it_is_drawn_on() {
        use crate::modules::input::InputFixture;
        app_in(|app| {
            // Everything plugged in, so every row is on a page; the keys the
            // tables place are each found once, on their own page.
            app.input.render_fixture(InputFixture::EveryDevice);
            let entries: Vec<_> = app
                .search_entries()
                .into_iter()
                .filter(|(_, e)| e.key.starts_with("input:") && e.reveal.iter().any(|m| matches!(m, Message::Input(InputMessage::Highlight(_)))))
                .collect();
            // One for each of the ~60 options — less `kb_options`, which is not
            // one row but three — and the rows that are a part of one key's value:
            // Other layouts, Caps Lock key and Compose key (Switch layouts with
            // needs a second layout to be a row at all).
            assert_eq!(entries.len(), hyprforge_input::catalog::SETTINGS.len() + 2, "one entry for each option, and the keyboard's own rows");
            assert!(!entries.iter().any(|(_, e)| e.label == "Switch layouts with"), "one layout has nothing to switch between");
            for setting in hyprforge_input::catalog::SETTINGS.iter().filter(|s| s.key != "input:kb_options") {
                let (page, entry) = entries.iter().find(|(_, e)| e.key == setting.key).expect(setting.key);
                let expected = placement::input_place(setting.key, &app.input.plugged).page;
                assert_eq!(*page, expected, "{} is drawn on {expected:?}", setting.key);
                assert!(matches!(*page, Page::KeyboardAndMouse | Page::MoreKeyboardAndMouse | Page::Advanced));

                // Found by its words…
                let _ = app.update(Message::SearchChanged(setting.label.into()));
                let found = app.results();
                assert!(
                    found.settings.iter().chain(found.keys.iter()).any(|(_, e)| e.key == setting.key),
                    "{:?} is found by its label",
                    setting.label
                );
                // …and picking it opens the page and outlines the row.
                let _ = app.update(Message::SearchChanged(String::new()));
                let _ = app.update(Message::Go(Place::Home));
                let _ = app.update(Message::Reveal(*page, entry.reveal.clone()));
                assert_eq!(app.place, Place::Page(*page), "{}", setting.key);
                assert!(
                    modules::reveal::is_outlined(&app.input.highlight, setting.key, std::time::Instant::now()),
                    "{} is outlined",
                    setting.key
                );
                // On Advanced the filter narrows to it, as it does for Advanced's own rows.
                if *page == Page::Advanced {
                    assert_eq!(app.system.filter_text(), setting.key, "{}", setting.key);
                    let _ = app.update(Message::System(modules::catalog_screen::Message::FilterChanged(String::new())));
                }
            }
            use crate::modules::kb_layouts as kb;
            for (label, id, on) in [
                ("Other layouts", kb::ROW_ADD, Page::KeyboardAndMouse),
                ("Caps Lock key", kb::ROW_CAPS, Page::MoreKeyboardAndMouse),
                ("Compose key", kb::ROW_COMPOSE, Page::MoreKeyboardAndMouse),
            ] {
                let (page, entry) = entries.iter().find(|(_, e)| e.label == label).expect(label);
                assert_eq!(*page, on, "{label} is drawn on {on:?}");
                let _ = app.update(Message::SearchChanged(label.into()));
                assert!(app.results().settings.iter().chain(app.results().keys.iter()).any(|(_, e)| e.label == label), "{label} is found by its words");
                let _ = app.update(Message::SearchChanged(String::new()));
                let _ = app.update(Message::Go(Place::Home));
                let _ = app.update(Message::Reveal(*page, entry.reveal.clone()));
                assert_eq!(app.place, Place::Page(*page), "{label}");
                assert!(modules::reveal::is_outlined(&app.input.highlight, id, std::time::Instant::now()), "{label} is outlined");
            }
        });
    }

    fn says(app: &App, text: &str) -> bool {
        let mut sim = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(1100.0, 760.0), app.settings_view());
        sim.find(text).is_ok()
    }

    /// One draft is one thing waiting: the closing question names the page it
    /// belongs to, and not that page and its sub-page as if there were two.
    #[test]
    fn a_draft_under_both_keyboard_pages_is_named_once_in_the_closing_question() {
        app_in(|app| {
            let main = app.main_window.unwrap();
            change(app);
            assert!(app.has_pending(Page::KeyboardAndMouse) && app.has_pending(Page::MoreKeyboardAndMouse));
            assert_eq!(app.waiting_pages(), vec![Page::KeyboardAndMouse]);
            let _ = app.update(Message::CloseRequested(main));
            assert!(says(app, "Keyboard and mouse has changes that aren't applied."));
            assert!(!says(app, "Keyboard and mouse and More keyboard and mouse settings have changes that aren't applied."));
            // Another page's draft is still named beside it.
            let _ = app.update(Message::CloseKeep);
            let _ = app.update(Message::Session(crate::modules::session::Message::Added(crate::modules::session::Tab::Autostart)));
            let _ = app.update(Message::Session(crate::modules::session::Message::Changed(0, crate::modules::session::Field::Command, "waybar".into())));
            assert_eq!(app.waiting_pages(), vec![Page::KeyboardAndMouse, Page::Startup]);
        });
    }

    /// Search brings the row into view: the shell scrolls to where it is on a
    /// long page, and leaves the title where it is for a row at the top.
    #[test]
    fn revealing_a_row_far_down_the_long_page_scrolls_to_it_and_one_at_the_top_does_not_push_the_title_off() {
        let plugged = Reading::Ready(hyprforge_input::devices::Plugged { keyboard: true, mouse: true, touchpad: true, ..Default::default() });
        let reveal = |page, key: &'static str| reveal_scroll(page, &[Message::Input(InputMessage::Highlight(key))], &plugged);
        // A laptop's More page ends with the touchpad's rows.
        let last = "input:touchpad:middle_button_emulation";
        let foot = reveal(Page::MoreKeyboardAndMouse, last).expect("a row on the page");
        assert!(foot > 0.95, "the foot row is at the foot: {foot}");
        let middle = reveal(Page::MoreKeyboardAndMouse, "input:accel_profile").unwrap();
        assert!(middle > 0.0 && middle < foot, "{middle}");
        assert_eq!(reveal(Page::MoreKeyboardAndMouse, "input:kb_variant"), Some(0.0), "the first row: the scroll stays at the top");
        assert_eq!(reveal(Page::KeyboardAndMouse, "input:kb_layout"), Some(0.0));
        assert_eq!(reveal(Page::KeyboardAndMouse, "input:repeat_rate"), None, "not a row of that page");
        assert_eq!(reveal(Page::Sharing, "input:kb_layout"), None, "other pages are not scrolled");
        app_in(|app| {
            let task = app.update(Message::Reveal(
                Page::MoreKeyboardAndMouse,
                vec![Message::Input(InputMessage::Highlight(last))],
            ));
            assert!(task.units() > 1, "the scroll is one of the tasks, beside the page's own");
            assert_eq!(app.place, Place::Page(Page::MoreKeyboardAndMouse));
        });
    }

    /// iced keeps a scroll offset on the one scroll area the shell has, so after
    /// a reveal at the foot of a long page the next page would open at its foot.
    /// Every change of place carries a snap to the top; staying put does not.
    #[test]
    fn a_change_of_place_snaps_the_scroll_area_to_the_top_and_staying_put_does_not() {
        app_in(|app| {
            let _ = app.update(Message::Go(Place::Page(Page::KeyboardAndMouse)));
            let last = hyprforge_input::catalog::SETTINGS.iter().map(|s| s.key).rfind(|k| {
                placement::input_place(k, &app.input.plugged).section == Some(placement::Section::FineTuning)
            }).unwrap();
            let _ = app.update(Message::Reveal(Page::MoreKeyboardAndMouse, vec![Message::Input(InputMessage::Highlight(last))]));
            let stayed = app.update(Message::Go(Place::Page(Page::MoreKeyboardAndMouse))).units();
            let moved = app.update(Message::Go(Place::Page(Page::KeyboardAndMouse))).units();
            assert_eq!(moved, stayed + 1, "leaving the page after a reveal at its foot adds the snap to the top");
            let back = app.update(Message::Back).units();
            let there = app.update(Message::Go(Place::Group(Group::Devices))).units();
            assert!(back > there, "and so does Back: {back} against {there}");
            let home = app.update(Message::Go(Place::Home)).units();
            let again = app.update(Message::Go(Place::Home)).units();
            assert_eq!(home, again + 1, "and any other place");
            // A reveal always scrolls: to its row, or to the top, never leaving what the last page had.
            let top = app.update(Message::Reveal(Page::KeyboardAndMouse, vec![])).units();
            assert!(top >= 1);
        });
    }

    /// A page General links to before it is built borrows nothing: no
    /// module's buttons, bar, dot or title line. (It once borrowed
    /// Advanced's "Import from Hyprland", from the group it sits in.)
    #[test]
    fn a_link_speed_reads_in_megabits_below_a_gigabit_and_gigabits_from_one() {
        assert_eq!(super::link_speed(573), "573 Mb/s");
        assert_eq!(super::link_speed(1000), "1 Gb/s");
        assert_eq!(super::link_speed(2500), "2.5 Gb/s");
    }

    #[test]
    fn a_page_not_built_yet_has_no_button_no_bar_and_no_dot() {
        app_in(|app| {
            for page in [Page::SystemUpdates, Page::FirmwareUpdates, Page::Storage, Page::DateAndTime, Page::About] {
                app.place = Place::Page(page);
                assert_eq!(app.host(), None, "{page:?}");
                assert!(app.header_actions(FontScale::default()).is_none(), "{page:?}");
                assert!(app.pending().is_none(), "{page:?}");
                assert!(!app.has_pending(page), "{page:?}");
            }
        });
    }

    #[test]
    fn the_two_composed_pages_have_no_header_action_and_advanced_keeps_its_import() {
        app_in(|app| {
            for page in [Page::KeyboardAndMouse, Page::MoreKeyboardAndMouse] {
                app.place = Place::Page(page);
                assert!(app.header_actions(FontScale::default()).is_none(), "{page:?}");
            }
            app.place = Place::Page(Page::Advanced);
            assert!(app.header_actions(FontScale::default()).is_some(), "Import from Hyprland is Advanced's");
        });
    }

    #[test]
    fn a_setting_for_a_device_that_is_not_there_is_not_found() {
        app_in(|app| {
            app.input.render_fixture(crate::modules::input::InputFixture::Laptop);
            let keys: Vec<&str> = app.input.placed_search_entries().iter().map(|(_, e)| e.key).collect();
            assert!(keys.contains(&"input:touchpad:tap_to_click"));
            assert!(!keys.contains(&"input:touchdevice:enabled") && !keys.contains(&"input:tablet:relative_input"));
            // Could not tell: nothing is withheld.
            app.input.plugged = Reading::Silent;
            let keys: Vec<&str> = app.input.placed_search_entries().iter().map(|(_, e)| e.key).collect();
            assert!(keys.contains(&"input:touchdevice:enabled"));
        });
    }

    #[test]
    fn the_search_reports_what_is_applied_and_not_what_is_waiting() {
        app_in(|app| {
            let entry = |app: &App| {
                app.input
                    .placed_search_entries()
                    .into_iter()
                    .find(|(_, e)| e.key == "input:repeat_rate")
                    .map(|(_, e)| e.value)
                    .unwrap()
            };
            let _ = app.update(Message::Input(InputMessage::Set("input:repeat_rate", Value::Int(40))));
            assert_eq!(entry(app), None, "a draft is not in effect");
        });
    }
}

#[cfg(test)]
mod staged_shell_tests {
    //! What the shell does around a page that stages: which bar the foot
    //! draws, that a draft survives leaving its page, who asks before the
    //! window closes. The "after an Apply" half is driven through Keyboard and
    //! mouse, the first page on `Staged`; the other drafts are the ones the
    //! pages already hold.
    use super::*;
    use crate::module::{bar_for, Bar};
    use crate::modules::desktop::{Field as DesktopField, Message as DesktopMessage};
    use crate::modules::input::Message as InputMessage;
    use crate::modules::session::{Field, Message as SessionMessage, Tab};
    use hyprforge_core::hlconfig::Value;
    use iced_test::Simulator;

    fn app_in<T>(f: impl FnOnce(&mut App) -> T) -> T {
        crate::modules::with_temp_env(|_dir| {
            let (mut app, _) = App::new();
            app.main_window = Some(window::Id::unique());
            f(&mut app)
        })
    }

    /// A draft on Startup, the way the page's own field makes one.
    fn draft_on_startup(app: &mut App) {
        let _ = app.update(Message::Session(SessionMessage::Added(Tab::Autostart)));
        let _ = app.update(Message::Session(SessionMessage::Changed(0, Field::Command, "waybar".into())));
    }

    /// A draft on Keyboard and mouse, the way its own switch makes one.
    fn draft_on_keyboard(app: &mut App) {
        let _ = app.update(Message::Input(InputMessage::Set("input:numlock_by_default", Value::Bool(true))));
    }

    /// Applies what is waiting on Keyboard and mouse as a running Hyprland
    /// would: written, then taken. Nothing is run: the reload is a task the
    /// test never starts, and its answer is fed by hand.
    fn apply_on_keyboard(app: &mut App) {
        app.input.config = hyprforge_core::lua_setup::HyprConfig::Lua(std::path::PathBuf::from("hyprland.lua"));
        app.input.setup_plan = hyprforge_core::lua_setup::SetupPlan::AlreadyPresent;
        let _ = app.update(Message::Input(InputMessage::ApplyDrafts));
        let _ = app.update(Message::Input(InputMessage::Reloaded(Ok(()))));
    }

    fn says(app: &App, text: &str) -> bool {
        let mut sim = Simulator::with_size(iced::Settings::default(), Size::new(1100.0, 760.0), app.settings_view());
        sim.find(text).is_ok()
    }

    #[test]
    fn changes_waiting_show_the_pending_bar_and_an_offered_undo_shows_the_undo_bar() {
        // The choice, as a pure table: waiting changes win, because an Undo
        // beside them would be about something older.
        assert_eq!(bar_for(Some("p"), Some("a")), Bar::Pending("p"));
        assert_eq!(bar_for(None::<&str>, Some("a")), Bar::Undo("a"));
        assert_eq!(bar_for::<&str, &str>(None, None), Bar::Nothing);

        // And the window draws what the table says, from a page that really
        // stages.
        app_in(|app| {
            let _ = app.update(Message::Go(Place::Page(Page::KeyboardAndMouse)));
            assert!(app.pending().is_none() && app.applied().is_none(), "a page nobody has touched has no bar");
            assert!(!says(app, "Apply") && !says(app, "Undo"));

            draft_on_keyboard(app);
            assert!(says(app, "Apply"), "a change waiting shows the pending bar");

            apply_on_keyboard(app);
            assert!(app.pending().is_none());
            assert!(says(app, "Saved") && says(app, "Undo"), "an offered Undo shows the Undo bar");
            assert!(!says(app, "Apply"));

            // Edited again: the new change is the bar, and the offer for the
            // Apply before it steps aside.
            let _ = app.update(Message::Input(InputMessage::Set("input:repeat_rate", Value::Int(40))));
            assert!(says(app, "Apply"), "a draft shows the pending bar");
            assert!(!says(app, "Undo") && !says(app, "Saved"), "and the offer for the earlier Apply steps aside");
            let _ = app.update(Message::Input(InputMessage::DiscardDrafts));

            // Where Undo is refused, the reason is the bar: a sentence, no button.
            app.input.staged.edit(|s| s.set("input:repeat_rate", Value::Int(41)));
            let written = app.input.staged.to_apply();
            app.input.staged.applied_ok(written, Some("Undo would leave the picture on DP-2 until you log in again"));
            assert!(says(app, "Saved") && !says(app, "Undo"));
            assert!(says(app, "Undo would leave the picture on DP-2 until you log in again"));
        });
    }

    #[test]
    fn navigating_away_keeps_a_pages_draft() {
        app_in(|app| {
            let _ = app.update(Message::Go(Place::Page(Page::Startup)));
            draft_on_startup(app);
            for place in [Place::Home, Place::Page(Page::Network), Place::Group(Group::Apps), Place::Page(Page::Displays)] {
                let _ = app.update(Message::Go(place));
                assert!(app.has_pending(Page::Startup), "{place:?}: the draft is still waiting");
            }
            let _ = app.update(Message::Go(Place::Page(Page::Startup)));
            assert!(app.pending().is_some(), "and its bar is there when the person comes back");
            // The page is not asked to do anything by leaving it.
            let _ = app.update(Message::Back);
            assert!(app.has_pending(Page::Startup));
        });
    }

    #[test]
    fn a_page_with_changes_waiting_is_marked_in_the_sidebar_wherever_you_are() {
        app_in(|app| {
            let _ = app.update(Message::Go(Place::Page(Page::Startup)));
            draft_on_startup(app);
            assert_eq!(app.waiting_groups(), vec![Group::Apps]);
            for place in [Place::Home, Place::Page(Page::Displays), Place::Group(Group::Connections)] {
                let _ = app.update(Message::Go(place));
                assert_eq!(app.waiting_groups(), vec![Group::Apps], "{place:?}: the group still carries the dot");
                assert!(app.facts().waiting.contains(&Page::Startup), "{place:?}: and its page row");
                let _ = app.settings_view();
            }
        });
    }

    /// The header's "pending" chip is gone from the new design: what says
    /// "something is waiting" from a page that is not the one is the sidebar's
    /// dot, which asks every page. Pinned for two pages at once, in two
    /// modules, neither of them on screen.
    #[test]
    fn the_dot_says_waiting_when_any_page_has_changes_not_only_this_one() {
        app_in(|app| {
            let _ = app.update(Message::Go(Place::Page(Page::Startup)));
            draft_on_startup(app);
            let _ = app.update(Message::Desktop(DesktopMessage::WallpaperChanged(0, DesktopField::Timeout, "7".into())));
            let _ = app.update(Message::Go(Place::Page(Page::Displays)));
            assert!(app.pending().is_none(), "nothing on the page on screen");
            assert!(app.has_pending(Page::Startup) && app.has_pending(Page::Wallpaper));
            let waiting = app.waiting_pages();
            assert!(waiting.contains(&Page::Startup) && waiting.contains(&Page::Wallpaper));
            assert_eq!(waiting.len(), 2, "exactly the two pages with drafts");
        });
    }

    #[test]
    fn closing_with_changes_waiting_asks_and_closing_without_them_does_not() {
        assert!(!close_needs_asking(&[]));
        assert!(close_needs_asking(&[Page::Startup]));

        app_in(|app| {
            let main = app.main_window.unwrap();
            let _ = app.update(Message::CloseRequested(main));
            assert!(!app.close_asked, "nothing waiting: the window just closes");
            assert!(!app.dialog_open());

            let _ = app.update(Message::Go(Place::Page(Page::Displays)));
            draft_on_startup(app);
            let _ = app.update(Message::CloseRequested(main));
            assert!(app.close_asked && app.dialog_open(), "changes waiting on another page: asked");
            assert!(says(app, "Discard and close") && says(app, "Keep editing"));
            assert!(says(app, "Startup has changes that aren't applied."), "and it names the page");

            // A close request that is not the main window's asks nothing.
            let mut other = window::Id::unique();
            while Some(other) == app.main_window {
                other = window::Id::unique();
            }
            app.close_asked = false;
            let _ = app.update(Message::CloseRequested(other));
            assert!(!app.close_asked);
        });
    }

    #[test]
    fn keep_editing_leaves_every_draft_and_discard_and_close_is_the_only_way_out() {
        use iced::event::Status::Ignored;
        app_in(|app| {
            let main = app.main_window.unwrap();
            let _ = app.update(Message::Go(Place::Page(Page::Startup)));
            draft_on_startup(app);
            let _ = app.update(Message::CloseRequested(main));
            assert!(app.dialog_open());

            // Enter keeps editing: it must not throw work away on a press made
            // out of habit.
            let enter = iced::Event::Keyboard(keyboard::Event::KeyPressed {
                modified_key: Key::Named(key::Named::Enter),
                key: Key::Named(key::Named::Enter),
                physical_key: keyboard::key::Physical::Unidentified(keyboard::key::NativeCode::Unidentified),
                location: keyboard::Location::Standard,
                modifiers: keyboard::Modifiers::empty(),
                text: None,
                repeat: false,
            });
            let message = window_event(enter, Ignored, main, true).expect("Enter is a dialog key");
            let answer = app.update(message);
            assert_eq!(answer.units(), 0, "Enter does not close the window");
            assert!(!app.close_asked, "Enter answered: keep editing");
            assert!(app.has_pending(Page::Startup), "and nothing was discarded");
            let _ = app.update(Message::CloseRequested(main));
            assert!(app.close_asked);

            // Nothing underneath answers while it is up.
            let _ = app.update(Message::Go(Place::Page(Page::Displays)));
            assert_eq!(app.place, Place::Page(Page::Startup));

            // Escape is Keep editing.
            let _ = app.update(Message::DialogKey(hyprforge_ui::widgets::DialogKey::Cancel));
            assert!(!app.close_asked);
            assert!(app.has_pending(Page::Startup), "the draft is as it was");
            assert!(app.pending().is_some());
        });
    }

    #[test]
    fn a_second_close_request_while_the_question_is_open_closes_the_window() {
        app_in(|app| {
            let main = app.main_window.unwrap();
            let _ = app.update(Message::Go(Place::Page(Page::Startup)));
            draft_on_startup(app);
            let _ = app.update(Message::CloseRequested(main));
            assert!(app.close_asked);
            let closing = app.update(Message::CloseRequested(main));
            assert!(!app.close_asked, "asked twice is answered");
            assert!(closing.units() > 0, "and the window is told to close");
        });
    }

    #[test]
    fn a_palette_jump_leaves_every_draft_alone() {
        app_in(|app| {
            let _ = app.update(Message::Go(Place::Page(Page::Startup)));
            draft_on_startup(app);
            let waiting = app.pending().map(|p| p.summary);
            let _ = app.update(Message::SearchChanged("network".into()));
            let pick = app.results().first().expect("a result for network");
            let _ = app.update(pick);
            assert_ne!(app.place, Place::Page(Page::Startup), "the jump went somewhere");
            let _ = app.update(Message::Reveal(Page::Displays, Vec::new()));
            let _ = app.update(Message::Go(Place::Page(Page::Startup)));
            assert_eq!(app.pending().map(|p| p.summary), waiting, "the draft is exactly as it was");
        });
    }

    /// A window that exits on its close request never gets to ask. Only the
    /// main window: the revert prompt must still go when it is closed.
    #[test]
    fn the_main_window_asks_before_it_closes_and_the_revert_prompt_does_not() {
        assert!(!main_window_settings().exit_on_close_request);
        assert!(revert_popup_settings().exit_on_close_request);
    }

    #[test]
    fn the_closing_question_names_the_pages_in_words() {
        assert_eq!(close_sentence(&["Tray"]), "Tray has changes that aren't applied.");
        assert_eq!(close_sentence(&["Keybinds", "Tray"]), "Keybinds and Tray have changes that aren't applied.");
        assert_eq!(
            close_sentence(&["Keybinds", "Window rules", "Tray"]),
            "Keybinds, Window rules and Tray have changes that aren't applied."
        );
    }
}

#[cfg(test)]
mod revert_tests {
    use super::*;

    /// Doing nothing is the safe answer, and the sentence has to say so to
    /// someone who can barely read the screen it is on.
    #[test]
    fn the_prompt_says_doing_nothing_reverts_and_counts_properly() {
        assert_eq!(revert_sentence(1), "Reverting automatically in 1 second if you can't see this.");
        assert_eq!(revert_sentence(9), "Reverting automatically in 9 seconds if you can't see this.");
    }
}

#[cfg(test)]
mod revert_prompt_tests {
    use super::*;

    /// The prompt names at most three outputs' changes, then says how
    /// many more there are rather than letting them fall off its window.
    #[test]
    fn the_prompt_shows_three_changes_and_counts_the_rest() {
        let changes: Vec<String> = (1..=5).map(|n| format!("DP-{n}: scale 1 → 2")).collect();
        let shown = revert_lines(&changes);
        assert_eq!(shown.len(), 4);
        assert_eq!(shown[3], "and 2 more");
        assert_eq!(revert_lines(&changes[..2]).len(), 2, "nothing added under the limit");
    }
}

#[cfg(test)]
mod render {
    //! Draws every place to `$SHOTS/settings-<place>.png`, from an empty
    //! config home in a temporary directory — Settings' modules write
    //! config as they start (their `require` lines), and a render must
    //! never touch the real files, nor show anything from them.
    //! A tool, not a check (the suite's `manual` tier).
    //!
    //! For layout and colour only. What `App::new` loads in the
    //! background — the desktop theme's values, what Hyprland reports
    //! live — arrives as a `Task` this does not run, so those rows draw
    //! empty here ("Not available on this desktop") and never in the app.

    use super::*;
    use crate::modules::bluetooth::{BluetoothFixture, PairingFixture};
    use crate::modules::network::NetworkFixture;
    use iced::{Color, Rectangle};
    use iced_runtime::core::renderer::Style;
    use iced_runtime::user_interface::{Cache, UserInterface};

    /// One screen of `app`, drawn offscreen through the software renderer at
    /// `size` logical pixels and `scale`, to `$SHOTS/settings-<name>.png`.
    fn draw(app: &App, shots: &str, name: &str, w: f32, h: f32, scale: f32) {
        draw_at(app, shots, name, w, h, scale, None);
    }

    /// As [`draw`], with the pointer at `cursor` (logical pixels).
    fn draw_at(app: &App, shots: &str, name: &str, w: f32, h: f32, scale: f32, cursor: Option<iced::Point>) {
        let pixmap = pixels_at(app, w, h, scale, cursor);
        pixmap.save_png(std::path::Path::new(shots).join(format!("settings-{name}.png"))).unwrap();
    }

    /// Where `label` is laid out in a window of `w` × `h` logical pixels.
    fn label_bounds(app: &App, w: f32, h: f32, label: &str) -> Rectangle {
        let mut sim = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(w, h), app.settings_view());
        sim.find(label).unwrap_or_else(|_| panic!("something saying {label:?}")).bounds()
    }

    /// One screen of `app`, drawn offscreen through the software renderer,
    /// as RGBA.
    pub(super) fn pixels(app: &App, w: f32, h: f32, scale: f32) -> tiny_skia::Pixmap {
        pixels_at(app, w, h, scale, None)
    }

    /// As [`pixels`], with the pointer at `cursor` (logical pixels): what is
    /// shown only under it — a row's tint, a verb that waits for the pointer —
    /// is drawn. The pointer is on the window for the redraw event and for the
    /// draw, as it is in a real one.
    pub(super) fn pixels_at(app: &App, w: f32, h: f32, scale: f32, cursor: Option<iced::Point>) -> tiny_skia::Pixmap {
        pixels_with(app, w, h, scale, cursor, &[])
    }

    /// As [`pixels`], with the shell's scroll area `scroll`ed a fraction of the
    /// way down (the `Id` is its own): the window as it is once a search has
    /// brought a far-down row into view, not a crop of a taller one.
    pub(super) fn pixels_scrolled(app: &App, w: f32, h: f32, scale: f32, scroll: &[(Id, f32)]) -> tiny_skia::Pixmap {
        pixels_with(app, w, h, scale, None, scroll)
    }

    fn pixels_with(
        app: &App,
        w: f32,
        h: f32,
        scale: f32,
        cursor: Option<iced::Point>,
        scroll: &[(Id, f32)],
    ) -> tiny_skia::Pixmap {
        let cursor = cursor.map_or(iced::mouse::Cursor::Unavailable, iced::mouse::Cursor::Available);
        let (pw, ph) = ((w * scale) as u32, (h * scale) as u32);
        let theme = hyprforge_ui::theme::active();
        let font = iced::Font::with_name(Box::leak(theme.font.clone().into_boxed_str()));
        let mut renderer = iced::Renderer::Secondary(iced_tiny_skia::Renderer::new(font, iced::Pixels(theme.font_size)));
        let size = Size::new(w, h);
        let mut ui = UserInterface::build(app.settings_view(), size, Cache::default(), &mut renderer);
        for (id, y) in scroll.iter().cloned() {
            let mut snap = iced_runtime::core::widget::operation::scrollable::snap_to::<()>(
                id,
                iced::widget::scrollable::RelativeOffset { x: None, y: Some(y) },
            );
            ui.operate(&renderer, &mut snap);
        }
        // One redraw event before drawing, as a window always has:
        // a button learns its status from that event and draws as
        // *disabled* until it has seen one, so every button in a
        // render was faded — enabled or not.
        let _ = ui.update(
            &[iced::Event::Window(window::Event::RedrawRequested(std::time::Instant::now()))],
            cursor,
            &mut renderer,
            &mut iced_runtime::core::clipboard::Null,
            &mut Vec::new(),
        );
        ui.draw(&mut renderer, &app.theme(window::Id::unique()), &Style { text_color: Color::WHITE }, cursor);
        let iced::Renderer::Secondary(mut skia) = renderer else { unreachable!() };
        let mut pixmap = tiny_skia::Pixmap::new(pw, ph).unwrap();
        let mut mask = tiny_skia::Mask::new(pw, ph).unwrap();
        skia.draw(&mut pixmap.as_mut(), &mut mask, &iced_tiny_skia::graphics::Viewport::with_physical_size(Size::new(pw, ph), scale), &[Rectangle::with_size(size)], Color::BLACK);
        // Drawn text borrows from the tree: only now may it go.
        drop(ui);
        for px in pixmap.data_mut().chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        pixmap
    }

    /// The look the pictures are drawn in: the suite's own default theme,
    /// the Dracula-purple accent of the approved mock, nothing read from
    /// this machine — not its accent, which `resolve` asks the live
    /// compositor for, and not its fonts or its colour scheme.
    fn fixture_theme() -> hyprforge_look::Theme {
        hyprforge_look::Theme { font: "Noto Sans".into(), font_size: 14.0, ..hyprforge_look::Theme::default() }
    }

    /// A page's picture name: `page-night-light`.
    fn slug(place: Place) -> String {
        let words = |t: &str| t.to_lowercase().replace(' ', "-");
        match place {
            Place::Home => "home".into(),
            Place::Group(g) => format!("group-{}", g.cli_name()),
            Place::Page(p) => format!("page-{}", words(p.title())),
        }
    }

    /// Every place a person can be: Home, the seven groups, every page.
    fn every_place() -> Vec<Place> {
        std::iter::once(Place::Home)
            .chain(Group::ALL.into_iter().map(Place::Group))
            .chain(Page::ALL.iter().map(|p| Place::Page(*p)))
            .collect()
    }

    /// The foot bar in each state the staged-changes design has: waiting
    /// changes, after an Apply with Undo, after an Undo (nothing left to say),
    /// and a save that failed — on Keyboard and mouse, the first page that
    /// stages, and narrow.
    ///
    /// Drawn by `render_editors`, one of this crate's manual-tier render tests.
    fn draw_the_foot_bar_states(shots: &str) {
        {
            use crate::modules::input::{InputFixture, Message as InputMessage};
            hyprforge_ui::theme::init(fixture_theme());
            let (mut app, _) = App::new();
            app.place = Place::Page(Page::KeyboardAndMouse);
            app.open_tabs();
            let states = [
                ("draft", InputFixture::Draft),
                ("saved-undo", InputFixture::AfterApply),
                // After an Undo is applied there is no further offer: the page, bar-less.
                ("after-undo", InputFixture::AfterApply),
                ("save-failed", InputFixture::NotSaved),
            ];
            for (name, fixture) in states {
                app.input.render_fixture(fixture);
                if name == "after-undo" {
                    let _ = app.update(Message::Input(InputMessage::Undo));
                    let _ = app.update(Message::Input(InputMessage::Reloaded(Ok(()))));
                }
                draw(&app, shots, &format!("x0-{name}"), 1100.0, 760.0, 1.0);
                draw(&app, shots, &format!("x0-{name}-narrow"), 640.0, 700.0, 1.0);
                draw(&app, shots, &format!("x0-{name}-wide-scaled"), 1280.0, 800.0, 1.6);
            }
            // And the question closing asks, over a page with a draft.
            app.input.render_fixture(InputFixture::Draft);
            app.main_window = Some(window::Id::unique());
            let main = app.main_window.unwrap();
            let _ = app.update(Message::CloseRequested(main));
            draw(&app, shots, "x0-close-question", 1100.0, 760.0, 1.0);
            draw(&app, shots, "x0-close-question-narrow", 640.0, 700.0, 1.0);
            // Three bands over a short page: the sidebar notice, a device
            // asking to pair, and the Apply bar.
            let _ = app.update(Message::CloseKeep);
            app.sidebar_notice = Notice::Shown;
            app.bluetooth.render_fixture_pairing(crate::modules::bluetooth::PairingFixture::Held);
            draw(&app, shots, "x0-three-bands", 1100.0, 600.0, 1.0);
        }
    }

    /// The App every render starts from, in an empty config home: invented
    /// fixtures standing for every service that would have answered. `f`
    /// draws a section of the pictures to `$SHOTS`; without `$SHOTS` set the
    /// test says so and draws nothing.
    fn rendered(test: &str, f: impl FnOnce(&mut App, &str)) {
        let Ok(shots) = std::env::var("SHOTS") else {
            eprintln!("HYPRFORGE-SKIP: {test} draws only with $SHOTS set");
            return;
        };
        // Nothing from this machine: an empty config home (the modules
        // write their `require` lines into it as they start), no dconf,
        // no Hyprland config, and a theme made here. What a module would
        // load in a background task arrives as a fixture instead.
        crate::modules::with_temp_env(|_dir| {
            hyprforge_ui::theme::init(fixture_theme());
            let (mut app, _) = App::new();
            // The Devices row and both keyboard pages draw from this: a laptop.
            app.input.render_fixture(crate::modules::input::InputFixture::Laptop);
            // As if the window had been open a while: the list is drawn from
            // the fixtures below and not held back for the bound.
            app.started -= HOME_SETTLES_BY;
            // The render is only of any use if it draws what a window
            // draws: Compact here would silently show the old sizes.
            assert_eq!(density::active(), density::Density::Comfortable, "the render drew at Compact");
            // Home's first row exists once Set up's first check says steps
            // are left: told so here, from the catalogue's own items.
            // Two steps to do and the rest done: "2 steps left". (The Set up
            // page itself then shows two to-do items among finished ones.)
            let step = |(at, item): (usize, _)| {
                let state = if at < 2 {
                    hyprforge_setup::State::Todo { what: "to do".into() }
                } else {
                    hyprforge_setup::State::Done
                };
                (item, state)
            };
            let _ = app.update(Message::Setup(modules::setup::Message::Checked(Box::new(modules::setup::Report {
                states: hyprforge_setup::ITEMS.iter().enumerate().map(step).collect(),
                record: Ok(Default::default()),
            }))));
            // App shortcuts asks the installed apps in a task, which a
            // render does not run; answered with none installed.
            let _ = app.app_keys.update(modules::app_keys::Message::Loaded(Vec::new()));
            // Window rules name apps from the installed entries: none.
            let _ = app.window_rules.update(modules::window_rules::Message::AppsLoaded(std::sync::Arc::new(
                hyprforge_mime::MimeDb::load_from(&[], &[]),
            )));
            app.displays.render_fixture(modules::displays::DisplaysFixture::TwoScreens);
            app.network.render_fixture();
            // Everything Home reads from the modules, invented: Bluetooth
            // with a keyboard, a battery at 62%, the desktop on dark, one
            // picture on every screen, 48 shortcuts' worth is left empty
            // (that page's list is the fixture's editor).
            app.bluetooth.render_fixture();
            app.power.render_fixture(false);
            // And its last day and its wear, which the page draws once they are known.
            app.power.render_fixture_battery(modules::power::BatteryFixture::OnBattery);
            let _ = app.appearance.update(modules::appearance::Message::DesktopLoaded(vec![("color-scheme", "prefer-dark".into())]));
            app.desktop.render_fixture_wallpaper();
            app.default_apps.render_fixture();
            app.window_rules.render_fixture_lists();
            // An invented account, never this machine's: a picture is not
            // to carry anyone's real name. No face, so the initial is drawn.
            app.account = Some(crate::account::Account {
                username: "voldemort".into(),
                real_name: Some("Tom Riddle".into()),
                groups: ["voldemort", "wheel", "video", "audio", "network", "storage", "rfkill"].map(String::from).to_vec(),
                picture: None,
            });

            // The fixtures above stand for services that have answered; the
            // list is drawn from them, not held back for the bound.
            assert!(app.facts().answered(), "the fixtures leave a service unanswered");

            f(&mut app, &shots);
        });
    }

    #[test]
    #[ignore = "manual: draws every place to $SHOTS; a tool, never run automatically"]
    fn render_places() {
        rendered("render_places", |app, shots| {
             // (the sidebar collapsed to its icons for four of them)
            // Every place, at the window's own size on this screen's scale,
            // and again at the approved pictures' size, 1100 x 760 at 1,
            // as `-mock`, so a render can be laid over `s01`..`s11`.
            // Two with the sidebar collapsed to its icons.
            // General is two lists and taller than the window: once whole.
            app.place = Place::Home;
            draw(app, shots, "home-whole", 1280.0, 1200.0, 1.6);
            // Connections with headphones connected as well as the keyboard.
            app.bluetooth.render_fixture_two_connected();
            app.place = Place::Group(Group::Connections);
            draw(app, shots, "group-connections-two-devices", 1280.0, 800.0, 1.6);
            app.bluetooth.render_fixture();
            app.place = Place::Home;
            // And in the window, scrolled halfway and to the end.
            for (name, y) in [("home-scrolled-half", 0.5), ("home-scrolled-end", 1.0)] {
                let id = app.scroll_id.clone();
                pixels_scrolled(app, 1280.0, 800.0, 1.6, &[(id, y)])
                    .save_png(std::path::Path::new(shots).join(format!("settings-{name}.png")))
                    .unwrap();
            }
            let places = every_place();
            let collapsed_too = [
                Place::Home,
                Place::Page(Page::WindowRules),
                Place::Page(Page::Displays),
                Place::Page(Page::SleepAndHibernate),
            ];
            for place in places {
                for collapsed in [false, true] {
                    if collapsed && !collapsed_too.contains(&place) {
                        continue;
                    }
                    app.place = place;
                    app.prefs.sidebar_collapsed = collapsed;
                    // What a sidebar click does after setting the place.
                    // Without it Appearance, Desktop and Session draw
                    // whichever tab they were last told.
                    app.open_tabs();
                    // The one screen that shows a path from this machine's
                    // config: its picture is of an invented home instead.
                    if place == Place::Page(Page::Wallpaper) {
                        app.desktop.render_fixture_wallpaper();
                    }
                    // The network's own page needs its addresses read, and
                    // Saved networks every network saved: Home-5G, Cafe
                    // Slytherin and voldemort-guest, as the pictures have it.
                    match place {
                        Place::Page(Page::NetworkDetails) => app.network.render_fixture_state(NetworkFixture::Details),
                        Place::Page(Page::SavedNetworks) => app.network.render_fixture_state(NetworkFixture::Saved),
                        Place::Page(Page::Network) => app.network.render_fixture(),
                        // The device's page is WH-1000XM5's.
                        Place::Page(Page::BluetoothDevice) => app.bluetooth.render_fixture_device(),
                        Place::Page(Page::Bluetooth) => app.bluetooth.render_fixture_open(BluetoothFixture::Connected),
                        _ => {}
                    }
                    let name = format!("{}{}", slug(place), if collapsed { "-collapsed" } else { "" });
                    draw(app, shots, &name, 1280.0, 800.0, 1.6);
                    draw(app, shots, &format!("{name}-mock"), 1100.0, 760.0, 1.0);
                }
            }
            app.prefs.sidebar_collapsed = false;
        });
    }

    #[test]
    #[ignore = "manual: draws Sharing to $SHOTS; a tool, never run automatically"]
    fn render_sharing() {
        rendered("render_sharing", |app, shots| {
            // Sharing in every state its pictures
            // cover — and the two that say more with config names shown.
            {
                use crate::modules::desktop::SharingFixture;
                let pictures = [
                    ("page-sharing", Page::Sharing, SharingFixture::Plain),
                    ("page-sharing-draft", Page::Sharing, SharingFixture::Draft),
                    ("page-sharing-after-apply", Page::Sharing, SharingFixture::AfterApply),
                    ("page-sharing-restart-failed", Page::Sharing, SharingFixture::RestartFailed),
                    ("page-sharing-save-failed", Page::Sharing, SharingFixture::SaveFailed),
                    ("page-sharing-apply-failed", Page::Sharing, SharingFixture::ApplyFailed),
                    ("page-sharing-unreadable", Page::Sharing, SharingFixture::Unreadable),
                    ("page-sharing-more-draft", Page::Sharing, SharingFixture::MoreDraft),
                ];
                for names in [false, true] {
                    app.prefs.show_config_names = names;
                    for (name, page, state) in pictures {
                        if names && !matches!(name, "page-sharing-restart-failed" | "page-sharing") {
                            continue;
                        }
                        app.place = Place::Page(page);
                        app.open_tabs();
                        app.desktop.render_fixture_sharing(state);
                        let name = if names { format!("{name}-names") } else { name.to_string() };
                        draw(app, shots, &name, 1280.0, 800.0, 1.6);
                        draw(app, shots, &format!("{name}-mock"), 1100.0, 760.0, 1.0);
                    }
                }
                app.prefs.show_config_names = false;
                app.desktop.render_fixture_sharing(SharingFixture::Plain);
                // Two apps hidden when sharing, then their dialog open over it, an app just added.
                app.place = Place::Page(Page::Sharing);
                app.window_rules.render_fixture_hidden();
                draw(app, shots, "page-sharing-hidden", 1280.0, 1000.0, 1.6);
                app.window_rules.render_fixture_hide_dialog();
                draw(app, shots, "page-sharing-hide-dialog", 1280.0, 800.0, 1.6);
                app.window_rules.render_fixture_hidden();
            }
        });
    }

    #[test]
    #[ignore = "manual: draws Keyboard and mouse and More keyboard and mouse settings to $SHOTS; a tool, never run automatically"]
    fn render_keyboard_and_mouse() {
        rendered("render_keyboard_and_mouse", |app, shots| {
            use crate::modules::input::InputFixture;
            // A state of each page its pictures cover: a laptop's touchpad, a
            // desk's none, the device list that could not be read, a change
            // waiting, "Saved" with Undo and with Undo refused, a file that will
            // not read, each way an Apply can fail, a config Hyprland cannot
            // take, and everything plugged in. At the window's own scale, at the
            // approved pictures' size as `-mock`, and narrow.
            let pictures = [
                ("page-keyboard-and-mouse", Page::KeyboardAndMouse, InputFixture::Laptop),
                ("page-keyboard-and-mouse-desktop", Page::KeyboardAndMouse, InputFixture::Desk),
                ("page-keyboard-and-mouse-could-not-tell", Page::KeyboardAndMouse, InputFixture::CouldNotTell),
                ("page-keyboard-and-mouse-draft", Page::KeyboardAndMouse, InputFixture::Draft),
                ("page-keyboard-and-mouse-after-apply", Page::KeyboardAndMouse, InputFixture::AfterApply),
                ("page-keyboard-and-mouse-undo-refused", Page::KeyboardAndMouse, InputFixture::UndoRefused),
                ("page-keyboard-and-mouse-unreadable", Page::KeyboardAndMouse, InputFixture::Unreadable),
                ("page-keyboard-and-mouse-not-saved", Page::KeyboardAndMouse, InputFixture::NotSaved),
                ("page-keyboard-and-mouse-not-accepted", Page::KeyboardAndMouse, InputFixture::NotAccepted),
                ("page-keyboard-and-mouse-not-put-back", Page::KeyboardAndMouse, InputFixture::NotPutBack),
                ("page-keyboard-and-mouse-setup-required", Page::KeyboardAndMouse, InputFixture::NoLua),
                ("page-more-keyboard-and-mouse", Page::MoreKeyboardAndMouse, InputFixture::Laptop),
                ("page-more-keyboard-and-mouse-desktop", Page::MoreKeyboardAndMouse, InputFixture::Desk),
                ("page-more-keyboard-and-mouse-every-device", Page::MoreKeyboardAndMouse, InputFixture::EveryDevice),
                ("page-more-keyboard-and-mouse-unreadable", Page::MoreKeyboardAndMouse, InputFixture::Unreadable),
                // K2: a second layout and the switch key, a hand-written options
                // string, the Add a layout dialog in each of its three states, a
                // draft with the bar, and the rules that could not be read.
                ("page-keyboard-and-mouse-two-layouts", Page::KeyboardAndMouse, InputFixture::TwoLayouts),
                ("page-more-keyboard-and-mouse-two-layouts", Page::MoreKeyboardAndMouse, InputFixture::TwoLayouts),
                ("page-more-keyboard-and-mouse-hand-written-options", Page::MoreKeyboardAndMouse, InputFixture::HandWritten),
                ("page-more-keyboard-and-mouse-layouts-draft", Page::MoreKeyboardAndMouse, InputFixture::LayoutsDraft),
                ("page-keyboard-and-mouse-two-layouts", Page::KeyboardAndMouse, InputFixture::TwoLayouts),
                ("page-other-layouts", Page::KeyboardAndMouse, InputFixture::OtherLayouts),
                ("page-add-a-layout", Page::KeyboardAndMouse, InputFixture::AddLayout),
                ("page-add-a-layout-search", Page::KeyboardAndMouse, InputFixture::AddLayoutSearch),
                ("page-add-a-layout-nothing", Page::KeyboardAndMouse, InputFixture::AddLayoutNothing),
                ("page-more-keyboard-and-mouse-rules-unreadable", Page::MoreKeyboardAndMouse, InputFixture::RulesUnreadable),
            ];
            // Two gestures set, as the picture has it: the link says so.
            app.session.render_fixture_gestures(modules::session::GestureFixture::Two);
            for (name, page, fixture) in pictures {
                app.place = Place::Page(page);
                app.open_tabs();
                app.input.render_fixture(fixture);
                draw(app, shots, name, 1280.0, 800.0, 1.6);
                draw(app, shots, &format!("{name}-mock"), 1100.0, 760.0, 1.0);
                draw(app, shots, &format!("{name}-narrow"), 640.0, 700.0, 1.0);
            }
            // The whole of the long page on a laptop, in one picture tall enough
            // to need no scrolling: for reading its order top to bottom.
            app.place = Place::Page(Page::MoreKeyboardAndMouse);
            app.input.render_fixture(InputFixture::Laptop);
            draw(app, shots, "page-more-keyboard-and-mouse-whole", 1280.0, 1500.0, 1.0);
            // Advanced, whole, with Keyboard and mouse's rows on it and one of
            // them waiting.
            app.place = Place::Page(Page::Advanced);
            app.open_tabs();
            let _ = app.update(Message::Input(modules::catalog_screen::Message::Set(
                "input:follow_mouse",
                hyprforge_core::hlconfig::Value::Int(0),
            )));
            draw(app, shots, "page-advanced-with-input-whole", 1280.0, 7000.0, 1.0);
            let _ = app.update(Message::DiscardAdvanced);
            // The long page scrolled: the real window, scrolled by the shell's own
            // scroll area to the middle and to the foot — what a search result
            // that reveals a row far down it shows.
            app.place = Place::Page(Page::MoreKeyboardAndMouse);
            app.input.render_fixture(InputFixture::EveryDevice);
            for (name, at) in [("page-more-keyboard-and-mouse-scrolled", 0.5), ("page-more-keyboard-and-mouse-scrolled-foot", 1.0)] {
                let id = app.scroll_id.clone();
                let pixmap = pixels_scrolled(app, 1100.0, 760.0, 1.0, &[(id, at)]);
                pixmap.save_png(std::path::Path::new(shots).join(format!("settings-{name}-mock.png"))).unwrap();
            }
            // A long page opened after a search result scrolled another to its
            // foot: the shell snaps to the top on every change of place, the same
            // operation in the same order, and the page is at its top.
            {
                let id = app.scroll_id.clone();
                let pixmap = pixels_scrolled(app, 1100.0, 760.0, 1.0, &[(id.clone(), 1.0), (id, 0.0)]);
                pixmap.save_png(std::path::Path::new(shots).join("settings-page-more-keyboard-and-mouse-after-a-reveal-at-the-foot-mock.png")).unwrap();
            }
            // And Devices, the group page that says the layout.
            app.input.render_fixture(InputFixture::Laptop);
            app.place = Place::Group(Group::Devices);
            draw(app, shots, "group-devices", 1280.0, 800.0, 1.6);
            draw(app, shots, "group-devices-mock", 1100.0, 760.0, 1.0);
        });
    }

    #[test]
    #[ignore = "manual: draws Touchpad gestures and its dialog to $SHOTS; a tool, never run automatically"]
    fn render_touchpad_gestures() {
        rendered("render_touchpad_gestures", |app, shots| {
            use crate::modules::input::InputFixture;
            use crate::modules::session::GestureFixture as G;
            // The switch and two gestures of their own, as the approved picture
            // has it; adding one with the movement the person's config already
            // uses, and one that is free; a gesture's own dialog, with Remove, and
            // one that takes a value; a clash on a row and in a dialog; nothing set;
            // a draft with the bar, Saved with Undo, and each way an Apply can fail;
            // a config that could not be read; no touchpad; and the file that will
            // not read. At the window's own scale, at the approved pictures' size as
            // `-mock`, and narrow.
            let pictures = [
                ("page-touchpad-gestures", G::Plain, InputFixture::Laptop),
                ("page-touchpad-gestures-adding", G::AddingClash, InputFixture::Laptop),
                ("page-touchpad-gestures-adding-free", G::Adding, InputFixture::Laptop),
                ("page-touchpad-gestures-empty", G::Empty, InputFixture::Laptop),
                ("page-touchpad-gestures-editing", G::Editing, InputFixture::Laptop),
                ("page-touchpad-gestures-editing-zoom", G::EditingZoom, InputFixture::Laptop),
                ("page-touchpad-gestures-clash", G::Clash, InputFixture::Laptop),
                ("page-touchpad-gestures-editing-clash", G::EditingClash, InputFixture::Laptop),
                ("page-touchpad-gestures-draft", G::Draft, InputFixture::Laptop),
                ("page-touchpad-gestures-switch-off", G::SwitchOff, InputFixture::Laptop),
                ("page-touchpad-gestures-after-apply", G::AfterApply, InputFixture::Laptop),
                ("page-touchpad-gestures-not-saved", G::NotSaved, InputFixture::Laptop),
                ("page-touchpad-gestures-not-accepted", G::NotAccepted, InputFixture::Laptop),
                ("page-touchpad-gestures-config-unread", G::ConfigUnread, InputFixture::Laptop),
                ("page-touchpad-gestures-switch-in-config", G::SwitchInConfig, InputFixture::Laptop),
                ("page-touchpad-gestures-no-touchpad", G::NoTouchpad, InputFixture::Desk),
                ("page-touchpad-gestures-unreadable", G::Unreadable, InputFixture::Laptop),
            ];
            for (name, fixture, input) in pictures {
                app.input.render_fixture(input);
                app.place = Place::Page(Page::TouchpadGestures);
                app.open_tabs();
                app.session.render_fixture_gestures(fixture);
                draw(app, shots, name, 1280.0, 800.0, 1.6);
                draw(app, shots, &format!("{name}-mock"), 1100.0, 760.0, 1.0);
                draw(app, shots, &format!("{name}-narrow"), 640.0, 700.0, 1.0);
            }
            // With config names shown: the row's own line, and the dialog's.
            app.prefs.show_config_names = true;
            crate::prefs::set_show_config_names(true);
            app.input.render_fixture(InputFixture::Laptop);
            for (name, fixture) in [("page-touchpad-gestures-names", G::Plain), ("page-touchpad-gestures-editing-names", G::Editing)] {
                app.session.render_fixture_gestures(fixture);
                draw(app, shots, name, 1100.0, 760.0, 1.0);
            }
            app.prefs.show_config_names = false;
            crate::prefs::set_show_config_names(false);
            // Keyboard and mouse with a gesture waiting: the dot on its link.
            app.session.render_fixture_gestures(G::Draft);
            app.place = Place::Page(Page::KeyboardAndMouse);
            app.open_tabs();
            draw(app, shots, "page-keyboard-and-mouse-gesture-waiting-mock", 1100.0, 760.0, 1.0);
            app.session.render_fixture_gestures(G::Two);
            app.input.render_fixture(InputFixture::Laptop);
        });
    }

    #[test]
    #[ignore = "manual: draws Displays and Saved layouts to $SHOTS; a tool, never run automatically"]
    fn render_displays() {
        rendered("render_displays", |app, shots| {
            use crate::modules::displays::DisplaysFixture as D;
            // Every state the approved pictures and the design's empty and
            // error states cover — fed through the module's own `update`, never
            // displayd and never `systemctl`. At the window's own scale, at the
            // approved pictures' size as `-mock`, and narrow.
            let pictures = [
                // The five the spec names.
                ("page-displays", Page::Displays, D::OneScreen),
                ("page-displays-two", Page::Displays, D::TwoScreensDraft),
                ("page-displays-not-running", Page::Displays, D::NotRunning),
                ("page-saved-layouts", Page::SavedLayouts, D::SavedLayouts),
                ("page-displays-went-back", Page::Displays, D::WentBack),
                // And the rest of what the design says.
                ("page-displays-docked", Page::Displays, D::TwoScreens),
                ("page-displays-built-in-selected", Page::Displays, D::BuiltInSelected),
                ("page-displays-identical", Page::Displays, D::Identical),
                ("page-displays-identical-swapped", Page::Displays, D::IdenticalSwapped),
                ("page-displays-mirrored", Page::Displays, D::Mirrored),
                ("page-displays-config-also-sets", Page::Displays, D::ConfigAlsoSets),
                ("page-displays-modes-unreadable", Page::Displays, D::ModesUnreadable),
                ("page-displays-not-yet-known", Page::Displays, D::NotYetKnown),
                ("page-displays-no-layout-yet", Page::Displays, D::NoLayoutYet),
                ("page-displays-not-answering", Page::Displays, D::NotAnswering),
                ("page-displays-unreadable", Page::Displays, D::Unreadable),
                ("page-displays-apply-refused", Page::Displays, D::ApplyRefused),
                ("page-displays-not-running-no-unit", Page::Displays, D::NotRunningNoUnit),
                ("page-displays-start-failed", Page::Displays, D::StartFailed),
                ("page-saved-layouts-use-refused", Page::SavedLayouts, D::UseRefused),
                ("page-saved-layouts-policy-draft", Page::SavedLayouts, D::PolicyDraft),
                ("page-saved-layouts-not-running", Page::SavedLayouts, D::NotRunning),
                ("page-saved-layouts-rename", Page::SavedLayouts, D::RenameOpen),
                ("page-saved-layouts-rename-duplicate", Page::SavedLayouts, D::RenameDuplicate),
                ("page-saved-layouts-rename-empty", Page::SavedLayouts, D::RenameEmpty),
                ("page-saved-layouts-rename-refused", Page::SavedLayouts, D::RenameRefused),
            ];
            for (name, page, fixture) in pictures {
                app.place = Place::Page(page);
                app.open_tabs();
                app.displays.render_fixture(fixture);
                draw(app, shots, name, 1280.0, 800.0, 1.6);
                draw(app, shots, &format!("{name}-mock"), 1100.0, 760.0, 1.0);
                draw(app, shots, &format!("{name}-narrow"), 640.0, 700.0, 1.0);
                // The pages with an arrangement are longer than the approved
                // pictures' window: the whole of them, once.
                if matches!(fixture, D::TwoScreensDraft | D::TwoScreens | D::Identical | D::ApplyRefused | D::ConfigAlsoSets | D::ModesUnreadable) {
                    draw(app, shots, &format!("{name}-tall"), 1100.0, 1150.0, 1.0);
                }
            }
            // With config names shown: the connector, the fingerprint, the files.
            app.prefs.show_config_names = true;
            crate::prefs::set_show_config_names(true);
            for (name, page, fixture) in [
                ("page-displays-names", Page::Displays, D::TwoScreens),
                ("page-displays-config-also-sets-names", Page::Displays, D::ConfigAlsoSets),
                ("page-saved-layouts-names", Page::SavedLayouts, D::SavedLayouts),
                ("page-saved-layouts-rename-refused-names", Page::SavedLayouts, D::RenameRefused),
            ] {
                app.place = Place::Page(page);
                app.displays.render_fixture(fixture);
                draw(app, shots, name, 1100.0, 760.0, 1.0);
            }
            app.prefs.show_config_names = false;
            crate::prefs::set_show_config_names(false);
            // Devices, which says the screens in words and carries the dot.
            app.displays.render_fixture(D::TwoScreensDraft);
            app.place = Place::Group(Group::Devices);
            draw(app, shots, "group-devices-displays-waiting-mock", 1100.0, 760.0, 1.0);
            app.displays.render_fixture(D::TwoScreens);
        });
    }

    #[test]
    #[ignore = "manual: draws the Network and Bluetooth pages to $SHOTS; a tool, never run automatically"]
    fn render_networks() {
        rendered("render_networks", |app, shots| {
            // The Network page in the other states its pictures cover: the
            // radio off, a switch on the computer turning it off, NetworkManager
            // not running, and a desktop on a cable.
            app.place = Place::Page(Page::Network);
            for (name, state) in [
                ("off", NetworkFixture::Off),
                ("hard-off", NetworkFixture::HardOff),
                ("not-running", NetworkFixture::NotRunning),
                ("wired-only", NetworkFixture::WiredOnly),
            ] {
                app.network.render_fixture_state(state);
                draw(app, shots, &format!("page-network-{name}"), 1280.0, 800.0, 1.6);
                draw(app, shots, &format!("page-network-{name}-mock"), 1100.0, 760.0, 1.0);
            }
            // The list while the page is open: the pointer on a network (its
            // Connect shows), looking for networks, nothing found, and a run
            // longer than six.
            {
                use crate::modules::network::ListFixture;
                app.place = Place::Page(Page::Network);
                app.network.render_fixture();
                for (name, w, h, scale) in [("", 1280.0, 800.0, 1.6), ("-mock", 1100.0, 760.0, 1.0)] {
                    let row = label_bounds(app, w, h, "voldemort-guest");
                    let at = iced::Point::new(row.x + 120.0, row.center_y());
                    draw_at(app, shots, &format!("page-network-hover{name}"), w, h, scale, Some(at));
                }
                for (name, which) in [
                    ("looking", ListFixture::Looking),
                    ("nothing-found", ListFixture::NothingFound),
                    ("many", ListFixture::Many),
                ] {
                    app.network.render_fixture_list(which);
                    draw(app, shots, &format!("page-network-{name}"), 1280.0, 800.0, 1.6);
                    draw(app, shots, &format!("page-network-{name}-mock"), 1100.0, 760.0, 1.0);
                    app.network.render_fixture_leave();
                }
                app.network.render_fixture();
            }
            // Joining a network, in the dialog over the page: ten characters
            // typed (dots only — and a fixed, invented string, never a real
            // password), then after a refused password, after any other
            // failure, and while Connect runs; and at the width where the card
            // fills the pane.
            {
                use hyprforge_network::NetworkError;
                let typed = "zq7-ximule";
                app.place = Place::Page(Page::Network);
                let mut states: Vec<(&str, Option<Option<NetworkError>>)> = vec![
                    ("page-network-joining", None),
                    ("page-network-connecting", Some(None)),
                    ("page-network-wrong-password", Some(Some(NetworkError::BadPassphrase))),
                    (
                        "page-network-couldnt-connect",
                        Some(Some(NetworkError::TimedOut(std::time::Duration::from_secs(5)))),
                    ),
                ];
                for (name, pressed) in states.drain(..) {
                    app.network.render_fixture_joining(typed);
                    if let Some(answer) = pressed {
                        app.network.render_fixture_join_pressed(answer);
                    }
                    draw(app, shots, name, 1280.0, 800.0, 1.6);
                    draw(app, shots, &format!("{name}-mock"), 1100.0, 760.0, 1.0);
                }
                app.network.render_fixture_joining(typed);
                app.window_width = 600.0;
                draw(app, shots, "page-network-joining-narrow", 600.0, 760.0, 1.0);
                app.window_width = 1000.0;
                app.network.render_fixture();
            }
            // The two sub-pages where the answer is not all there: Saved
            // networks while NetworkManager is not running, the network's
            // page after a status read that did not answer (its addresses
            // and Forget stay), and a name saved twice (no Forget on the
            // network's page, and neither row says Connected).
            {
                use NetworkFixture::*;
                for (name, page, states) in [
                    ("page-saved-networks-not-running", Page::SavedNetworks, &[NotRunning][..]),
                    ("page-network-details-read-failed", Page::NetworkDetails, &[Details, StatusFailed][..]),
                    ("page-network-details-two-profiles", Page::NetworkDetails, &[TwoProfiles][..]),
                    ("page-saved-networks-two-profiles", Page::SavedNetworks, &[TwoProfiles][..]),
                ] {
                    for state in states {
                        app.network.render_fixture_state(*state);
                    }
                    app.place = Place::Page(page);
                    draw(app, shots, name, 1280.0, 800.0, 1.6);
                    draw(app, shots, &format!("{name}-mock"), 1100.0, 760.0, 1.0);
                }
            }
            app.network.render_fixture();
            // The Bluetooth page in the other states its pictures cover: off,
            // a switch on the computer turning it off, BlueZ not running, no
            // adapter, the reads not answering (names stay, claims go), and
            // more devices than a list shows at first.
            app.bluetooth.render_fixture_leave();
            for (name, state) in [
                ("off", BluetoothFixture::Off),
                ("hard-off", BluetoothFixture::HardOff),
                ("not-running", BluetoothFixture::NotRunning),
                ("no-adapter", BluetoothFixture::NoAdapter),
                ("not-answering", BluetoothFixture::NotAnswering),
                ("many", BluetoothFixture::Many),
            ] {
                app.place = Place::Page(Page::Bluetooth);
                app.bluetooth.render_fixture_open(state);
                draw(app, shots, &format!("page-bluetooth-{name}"), 1280.0, 800.0, 1.6);
                draw(app, shots, &format!("page-bluetooth-{name}-mock"), 1100.0, 760.0, 1.0);
                app.bluetooth.render_fixture_leave();
            }
            // Pairing, in the dialog over the page: a code to compare, a code
            // to type on the device, a device that asks on its own, Pair
            // pressed, and a pairing that failed; and at the width where the
            // card fills the pane. The code is invented.
            {
                for (name, which) in [
                    ("pairing", PairingFixture::Confirm),
                    ("typing-code", PairingFixture::Display),
                    ("wants-to-connect", PairingFixture::Wants),
                    ("pairing-in-progress", PairingFixture::Pairing),
                    ("pairing-failed", PairingFixture::Failed),
                ] {
                    app.place = Place::Page(Page::Bluetooth);
                    app.bluetooth.render_fixture_pairing(which);
                    assert!(app.dialog_open(), "{name}: the dialog is open");
                    draw(app, shots, &format!("page-bluetooth-{name}"), 1280.0, 800.0, 1.6);
                    draw(app, shots, &format!("page-bluetooth-{name}-mock"), 1100.0, 760.0, 1.0);
                    app.bluetooth.render_fixture_leave();
                }
                // Asked while the person is on Home: the band at the foot, and
                // the same question with a hostile name, cleaned.
                for (name, place, which) in [
                    ("held-band", Place::Home, PairingFixture::Held),
                    ("spoofed-name", Place::Page(Page::Bluetooth), PairingFixture::Spoofed),
                ] {
                    app.place = place;
                    app.bluetooth.render_fixture_pairing(which);
                    draw(app, shots, &format!("page-bluetooth-{name}"), 1280.0, 800.0, 1.6);
                    draw(app, shots, &format!("page-bluetooth-{name}-mock"), 1100.0, 760.0, 1.0);
                    app.bluetooth.render_fixture_leave();
                }
                app.place = Place::Page(Page::Bluetooth);
                app.bluetooth.render_fixture_pairing(PairingFixture::Confirm);
                app.window_width = 600.0;
                draw(app, shots, "page-bluetooth-pairing-narrow", 600.0, 760.0, 1.0);
                app.window_width = 1000.0;
                app.bluetooth.render_fixture_leave();
            }
            // The device's page where its read did not answer, and where
            // BlueZ is not running: never blank, never a claim.
            for (name, then) in [
                ("page-bluetooth-device-read-failed", BluetoothFixture::NotAnswering),
                ("page-bluetooth-device-not-running", BluetoothFixture::NotRunning),
            ] {
                app.bluetooth.render_fixture_device();
                app.bluetooth.render_fixture_state(then);
                app.place = Place::Page(Page::BluetoothDevice);
                draw(app, shots, name, 1280.0, 800.0, 1.6);
                draw(app, shots, &format!("{name}-mock"), 1100.0, 760.0, 1.0);
            }
            // The device's page with the adapter off (no Connect to press), and
            // after the adapter went: the shell takes the page back, to the
            // Bluetooth page saying there is none, and never leaves it blank.
            app.bluetooth.render_fixture_device();
            app.bluetooth.render_fixture_state(BluetoothFixture::Off);
            app.place = Place::Page(Page::BluetoothDevice);
            draw(app, shots, "page-bluetooth-device-adapter-off", 1280.0, 800.0, 1.6);
            draw(app, shots, "page-bluetooth-device-adapter-off-mock", 1100.0, 760.0, 1.0);
            app.bluetooth.render_fixture_device();
            app.bluetooth.render_fixture_state(BluetoothFixture::NoAdapter);
            let _ = app.update(Message::Bluetooth(modules::bluetooth::Message::OutlineEnded(std::time::Instant::now())));
            assert_eq!(app.place, Place::Page(Page::Bluetooth));
            draw(app, shots, "page-bluetooth-device-after-no-adapter", 1280.0, 800.0, 1.6);
            draw(app, shots, "page-bluetooth-device-after-no-adapter-mock", 1100.0, 760.0, 1.0);
            // A connected device's page with its battery; a new name and
            // "connect without asking" waiting for Apply; and the two
            // dialogs a device's page opens, Forget and Rename.
            app.place = Place::Page(Page::BluetoothDevice);
            for (name, set) in [
                ("page-bluetooth-device-connected", modules::bluetooth::BluetoothModule::render_fixture_device_connected as fn(&mut _)),
                ("page-bluetooth-device-drafts", modules::bluetooth::BluetoothModule::render_fixture_device_drafts),
                ("page-bluetooth-forget", modules::bluetooth::BluetoothModule::render_fixture_forget),
                ("page-bluetooth-rename", modules::bluetooth::BluetoothModule::render_fixture_rename),
            ] {
                set(&mut app.bluetooth);
                draw(app, shots, name, 1280.0, 800.0, 1.6);
                let _ = app.update(Message::Bluetooth(modules::bluetooth::Message::ForgetCancelled));
                let _ = app.update(Message::Bluetooth(modules::bluetooth::Message::RenameCancelled));
                let _ = app.update(Message::Bluetooth(modules::bluetooth::Message::DiscardDrafts));
            }
            app.bluetooth.render_fixture();
            app.place = Place::Home;

        });
    }

    #[test]
    #[ignore = "manual: draws Home, Power, the narrow shapes and search to $SHOTS; a tool, never run automatically"]
    fn render_home_power_and_narrow() {
        rendered("render_home_power_and_narrow", |app, shots| {
            // Home with Keep awake held, a group's page and the sidebar
            // with changes waiting on one page, and Home as it is drawn
            // before any service has answered.
            app.power.render_fixture(true);
            app.place = Place::Home;
            draw(app, shots, "home-kept-awake", 1280.0, 800.0, 1.6);
            draw(app, shots, "home-kept-awake-mock", 1100.0, 760.0, 1.0);
            // Battery and power in each state the pictures cover: charging,
            // held at a charge limit, no battery (titled Power mode), and
            // UPower not running. On battery is the page's own render.
            {
                use modules::power::BatteryFixture::*;
                app.place = Place::Page(Page::BatteryAndPower);
                for (name, state) in [
                    ("on-battery", OnBattery),
                    ("charging", Charging),
                    ("held-at-a-limit", HeldAtALimit),
                    ("no-battery", NoBattery),
                    ("service-not-running", ServiceNotRunning),
                    ("no-history-yet", NoHistoryYet),
                    ("mode-held", ModeHeld),
                    ("no-health", NoHealth),
                    ("history-read-failed", HistoryReadFailed),
                ] {
                    app.power.render_fixture_battery(state);
                    draw(app, shots, &format!("page-battery-and-power-{name}"), 1280.0, 800.0, 1.6);
                    draw(app, shots, &format!("page-battery-and-power-{name}-mock"), 1100.0, 760.0, 1.0);
                }
                app.power.render_fixture(false);
                // The same day under a twelve-hour clock format.
                app.power.render_fixture_battery(OnBattery);
                app.power.render_fixture_clock("%I:%M %p");
                draw(app, shots, "page-battery-and-power-12-hour", 1280.0, 800.0, 1.6);
                draw(app, shots, "page-battery-and-power-12-hour-mock", 1100.0, 760.0, 1.0);
                app.power.render_fixture_clock("%H:%M");
            }
            // Sleep and hibernate with Keep awake on, the screen switch under
            // it, and Steam also holding the machine up, then the same with
            // the screen on too and four programs (three named, the rest
            // behind "Show 2 more"), then with logind not answering.
            app.place = Place::Page(Page::SleepAndHibernate);
            for (name, screen, others) in [
                ("kept-awake", false, &["Steam"][..]),
                ("kept-awake-screen", true, &["Steam", "Game controller", "mpv", "Firefox", "Zoom"][..]),
            ] {
                app.power.render_fixture_kept_awake(screen, others);
                for collapsed in [false, true] {
                    app.prefs.sidebar_collapsed = collapsed;
                    let name = format!("page-sleep-and-hibernate-{name}{}", if collapsed { "-collapsed" } else { "" });
                    draw(app, shots, &name, 1280.0, 800.0, 1.6);
                    draw(app, shots, &format!("{name}-mock"), 1100.0, 760.0, 1.0);
                }
            }
            app.prefs.sidebar_collapsed = false;
            app.power.render_fixture(false);
            {
                use modules::session::{Field, Tab};
                let _ = app.session.update(modules::session::Message::Added(Tab::Autostart));
                let _ = app.session.update(modules::session::Message::Changed(0, Field::Command, "waybar".into()));
                for place in [Place::Home, Place::Group(Group::Apps), Place::Page(Page::Startup)] {
                    app.place = place;
                    draw(app, shots, &format!("{}-changes-waiting", slug(place)), 1280.0, 800.0, 1.6);
                    draw(app, shots, &format!("{}-changes-waiting-mock", slug(place)), 1100.0, 760.0, 1.0);
                }
            }
            // The narrow shapes: the rail at 860 (laid beside s11), the
            // rail at the least width the window may have, and nothing at 600
            // with the toggle at the corner — each as it is, with the sidebar
            // laid over the page, and with a change waiting (the dot, the
            // Apply bar). The draft from above is still there.
            app.power.render_fixture_kept_awake(false, &["Steam"]);
            for width in [860.0_f32, 760.0, 600.0] {
                app.window_width = width;
                for (place, label) in [
                    (Place::Home, "home"),
                    (Place::Page(Page::SleepAndHibernate), "sleep"),
                    (Place::Page(Page::Startup), "startup-draft"),
                ] {
                    app.place = place;
                    app.open_tabs();
                    for overlay in [false, true] {
                        if overlay && place == Place::Home {
                            continue;
                        }
                        app.sidebar_overlay = overlay;
                        let name = format!("narrow-{}-{label}{}", width as u32, if overlay { "-sidebar-over" } else { "" });
                        draw(app, shots, &name, width, 760.0, 1.0);
                    }
                }
            }
            app.sidebar_overlay = false;
            app.window_width = 1000.0;
            // The line that says the sidebar choice was not kept: alone at
            // the foot of Home, and above the Apply bar of a page with a
            // change waiting.
            app.sidebar_notice = Notice::Shown;
            for (place, name) in [(Place::Home, "home"), (Place::Page(Page::Startup), "startup-draft")] {
                app.place = place;
                app.open_tabs();
                draw(app, shots, &format!("notice-{name}"), 1280.0, 800.0, 1.6);
                draw(app, shots, &format!("notice-{name}-mock"), 1100.0, 760.0, 1.0);
            }
            app.sidebar_notice = Notice::None;
            app.place = Place::Home;
            {
                let (fresh, _) = App::new();
                draw(&fresh, shots, "home-first-draw", 1100.0, 760.0, 1.0);
            }

            // Results in place of a page: a word with page and setting
            // matches, one with nothing, and with config names shown.
            for (name, query, names) in
                [("search-lid", "lid", false), ("search-gaps", "gaps", false), ("search-gaps-names", "gaps", true), ("search-nothing", "xyz", false)]
            {
                app.place = Place::Page(Page::Network);
                app.search_query = query.into();
                app.prefs.show_config_names = names;
                draw(app, shots, name, 1280.0, 800.0, 1.6);
                draw(app, shots, &format!("{name}-mock"), 1100.0, 760.0, 1.0);
            }
            app.search_query.clear();
            app.prefs.show_config_names = false;
            app.place = Place::Home;

        });
    }

    #[test]
    #[ignore = "manual: draws the editors, dialogs and the foot bar to $SHOTS; a tool, never run automatically"]
    fn render_editors() {
        rendered("render_editors", |_, shots| {
            // The editors and forms the places above do not open, filled
            // with invented data (voldemort, Home-5G, a Dell U2723QE) fed
            // through each module's own `update`, never a service: the
            // pictures that show whether the controls swept in S1/S2 are one
            // height and one set of widths. Each is its own `App`, so one
            // fixture cannot leak into the next.
            let editor = |page: Page, name: &str, size: (f32, f32), set: &dyn Fn(&mut App)| {
                let (mut app, _) = App::new();
                let _ = app.window_rules.update(modules::window_rules::Message::AppsLoaded(std::sync::Arc::new(
                    hyprforge_mime::MimeDb::load_from(&[], &[]),
                )));
                app.place = Place::Page(page);
                app.open_tabs();
                set(&mut app);
                draw(&app, shots, name, size.0, size.1, 1.6);
            };
            // Tall, so a page that scrolls in a window is in the picture
            // from top to bottom. The least width the window is allowed
            // (`main_window_settings`) is the other thing worth drawing.
            let normal = (1280.0, 1800.0);
            let tall = (1280.0, 4600.0);
            let smallest = (760.0, 4600.0);
            editor(Page::Displays, "monitors-editor", normal, &|a| a.displays.render_fixture(modules::displays::DisplaysFixture::TwoScreensDraft));
            editor(Page::Displays, "monitors-editor-no-modes", normal, &|a| a.displays.render_fixture(modules::displays::DisplaysFixture::ModesUnreadable));
            editor(Page::WindowRules, "windowrules-editor", tall, &|a| a.window_rules.render_fixture_editor());
            editor(Page::WindowRules, "windowrules-editor-smallest", smallest, &|a| a.window_rules.render_fixture_editor());
            editor(Page::WindowRules, "windowrules-lists", (1280.0, 1100.0), &|a| a.window_rules.render_fixture_lists());
            editor(Page::WindowRules, "windowrules-lists-smallest", (760.0, 1400.0), &|a| a.window_rules.render_fixture_lists());
            editor(Page::KeyboardShortcuts, "shortcuts-editor", normal, &|a| a.shortcuts.render_fixture(false));
            editor(Page::KeyboardShortcuts, "shortcuts-editor-capturing", normal, &|a| a.shortcuts.render_fixture(true));
            editor(Page::DefaultApps, "defaultapps-rows", normal, &|a| a.default_apps.render_fixture());
            // The two states before there are rows, which every opening of
            // the page passes through: reading, and no database to read.
            editor(Page::DefaultApps, "defaultapps-reading", (1100.0, 400.0), &|_| {});
            editor(Page::DefaultApps, "defaultapps-no-database", (1100.0, 400.0), &|a| a.default_apps.render_fixture_no_database());
            editor(Page::Animations, "animations-rows", normal, &|a| {
                use hyprforge_appearance::animations::{Animation, Curve, LiveAnimation};
                let leaf = |name: &str, speed: f64, bezier: &str, overridden: bool| LiveAnimation {
                    leaf: name.into(),
                    animation: Animation { enabled: true, speed, bezier: bezier.into(), style: String::new() },
                    overridden,
                };
                let _ = a.appearance.update(modules::appearance::Message::AnimationsLoaded(
                    vec![leaf("windowsIn", 4.0, "easeOut", true), leaf("fade", 3.0, "", false), leaf("workspaces", 5.0, "easeOut", false)],
                    vec![Curve { name: "easeOut".into(), points: (0.2, 0.0, 0.0, 1.0) }],
                ));
            });
            // The shell's dialog host, with the test dialog (one field, a verb):
            // on a wide window, at the narrow width where the card fills the
            // pane, and — closed again — the narrow window's sidebar laid over
            // a dimmed page.
            {
                let (mut app, _) = App::new();
                app.started -= HOME_SETTLES_BY;
                app.main_window = Some(window::Id::unique());
                app.stub_dialog = crate::dialog::stub::StubDialog::on(Page::Startup);
                app.place = Place::Page(Page::Startup);
                let _ = app.update(Message::Stub(crate::dialog::stub::StubMessage::Open));
                let _ = app.update(Message::Stub(crate::dialog::stub::StubMessage::Typed("GTK_THEME".into())));
                for (name, width) in [("dialog-stub", 1100.0_f32), ("dialog-stub-narrow", 600.0)] {
                    app.window_width = width;
                    draw(&app, shots, name, width, 760.0, 1.0);
                }
                let _ = app.update(Message::DialogKey(hyprforge_ui::widgets::DialogKey::Cancel));
                app.window_width = 600.0;
                app.sidebar_overlay = true;
                draw(&app, shots, "sidebar-over-dimmed-page", 600.0, 760.0, 1.0);
            }
            // One finished entry per Session list, stored (not saved) by
            // the module's fixture, which also clears what this machine's
            // config put there.
            {
                use modules::session::{Field, Tab};
                let sessions = [
                    (Tab::Autostart, "autostart", Page::Startup, &[(Field::Command, "waybar"), (Field::Note, "the bar")][..]),
                    (Tab::Environment, "environment", Page::EnvironmentVariables, &[(Field::Name, "GTK_THEME"), (Field::Value, "Adwaita:dark")][..]),
                    (Tab::Permissions, "permissions", Page::Privacy, &[(Field::Binary, "/usr/bin/grim")][..]),
                ];
                for (tab, label, page, fields) in sessions {
                    editor(page, &format!("session-{label}"), normal, &|a| a.session.render_fixture(tab, fields));
                }
            }
            draw_the_foot_bar_states(shots);
        });
    }
}
