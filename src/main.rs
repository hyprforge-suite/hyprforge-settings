mod ipc;
mod look;
mod module;
mod modules;
mod places;
mod prefs;
mod search;
mod setup_cli;
mod singleton;

use hyprforge_ui::density;
use hyprforge_ui::theme::{app_theme, spacing, surface, text, text_dim, FontScale};
use hyprforge_ui::widgets::{
    config_line, countdown_ring, hint_text, page_heading, pending_bar, primary_button, scaled_text, search_field, secondary_button,
    section_label, selectable_row_style, setting_list, setting_row, toggle, Crumb, LinkRow,
};
use crate::module::{Pending, SearchEntry, SettingsModule};
use crate::places::{
    groups_among, home_rows, place_from_cli, Group, Page, Place, SidebarRow, Sign,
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
    "home",
    "group:connections",
    "group:devices",
    "group:power",
    "group:desktop",
    "group:apps",
    "group:people-and-privacy",
    "group:system",
    "setup",
    "displays",
    "power",
    "keyboard-mouse",
    "default-apps",
    "network",
    "bluetooth",
    "windows",
    "keybinds",
    "animations",
    "window-rules",
    "idle",
    "session",
    "startup",
    "environment",
    "gestures",
    "privacy",
    "advanced",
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

/// The most pages the palette lists, and the most rows in each of its
/// other two groups. Enough to find what you meant; past this the query
/// wants another letter rather than the palette wanting a scrollbar.
const PALETTE_PAGES: usize = 4;
const PALETTE_ROWS: usize = 6;

/// How wide the palette grows at most — wide enough for a label and its
/// page side by side, narrow enough to read as a panel over the page
/// rather than a second page.
const PALETTE_WIDTH: f32 = 640.0;

/// What the palette found, in the order Enter would take it.
struct Palette {
    pages: Vec<Page>,
    settings: Vec<(Page, SearchEntry<Message>)>,
    keys: Vec<(Page, SearchEntry<Message>)>,
}

impl Palette {
    /// What Enter does: the first page, else the first setting, else the
    /// first key — the same order the palette draws them in, so the
    /// highlighted row is always the one that gets taken.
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
/// field, palette showing.
///
/// For the same reason `--screen` exists — making a state reviewable by
/// screenshot. The palette only exists while there is a query, and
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
    Monitors,
    Power,
    Input,
    DefaultApps,
    Network,
    Bluetooth,
    WindowsWorkspaces,
    Shortcuts,
    Animations,
    WindowRules,
    Idle,
    Startup,
    Environment,
    Gestures,
    Permissions,
    System,
    Appearance,
    Wallpaper,
    NightLight,
    Sharing,
    Tray,
    AppShortcuts,
    Setup,
}

impl Screen {
    /// Every screen, for tests that walk them. Kept honest by an
    /// exhaustive `match` in `every_old_screen_is_drawn_by_exactly_one_page`.
    #[cfg(test)]
    const ALL: [Screen; 23] = [
        Screen::Monitors,
        Screen::Power,
        Screen::Input,
        Screen::DefaultApps,
        Screen::Network,
        Screen::Bluetooth,
        Screen::WindowsWorkspaces,
        Screen::Shortcuts,
        Screen::Animations,
        Screen::WindowRules,
        Screen::Idle,
        Screen::Startup,
        Screen::Environment,
        Screen::Gestures,
        Screen::Permissions,
        Screen::System,
        Screen::Appearance,
        Screen::Wallpaper,
        Screen::NightLight,
        Screen::Sharing,
        Screen::Tray,
        Screen::AppShortcuts,
        Screen::Setup,
    ];

    /// The module that holds this page's state and draws its body.
    fn host(self) -> Host {
        match self {
            Screen::Monitors => Host::Displays,
            Screen::Power => Host::Power,
            Screen::Input => Host::Input,
            Screen::DefaultApps => Host::DefaultApps,
            Screen::Network => Host::Network,
            Screen::Bluetooth => Host::Bluetooth,
            Screen::Shortcuts => Host::Shortcuts,
            Screen::WindowRules => Host::WindowRules,
            Screen::Startup | Screen::Environment | Screen::Gestures | Screen::Permissions => Host::Session,
            Screen::System => Host::System,
            Screen::Tray => Host::Tray,
            Screen::AppShortcuts => Host::AppKeys,
            Screen::Setup => Host::Setup,
            Screen::Appearance | Screen::WindowsWorkspaces | Screen::Animations => Host::Appearance,
            Screen::Wallpaper | Screen::NightLight | Screen::Idle | Screen::Sharing => {
                Host::Desktop
            }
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

    /// Which of Session's four lists this page is, if it is one.
    fn session_tab(self) -> Option<modules::session::Tab> {
        use modules::session::Tab;
        match self {
            Screen::Startup => Some(Tab::Autostart),
            Screen::Environment => Some(Tab::Environment),
            Screen::Gestures => Some(Tab::Gestures),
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
            Screen::Sharing => Some(Tab::ScreenSharing),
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
/// a redesigned page that the shell assembles from a module's pieces gets
/// a second kind then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Body {
    Old(Screen),
}

/// What draws `page`. Every old screen is drawn by exactly one page —
/// nothing from before the regroup is lost, and nothing is drawn twice.
fn body(page: Page) -> Body {
    Body::Old(match page {
        Page::Network => Screen::Network,
        Page::Bluetooth => Screen::Bluetooth,
        Page::Sharing => Screen::Sharing,
        Page::Displays => Screen::Monitors,
        Page::NightLight => Screen::NightLight,
        Page::KeyboardAndMouse => Screen::Input,
        Page::TouchpadGestures => Screen::Gestures,
        Page::BatteryAndPower => Screen::Power,
        Page::SleepAndHibernate => Screen::Idle,
        Page::Appearance => Screen::Appearance,
        Page::Animations => Screen::Animations,
        Page::Wallpaper => Screen::Wallpaper,
        Page::WindowsAndTiling => Screen::WindowsWorkspaces,
        Page::WindowRules => Screen::WindowRules,
        Page::KeyboardShortcuts => Screen::Shortcuts,
        Page::AppShortcuts => Screen::AppShortcuts,
        Page::Tray => Screen::Tray,
        Page::DefaultApps => Screen::DefaultApps,
        Page::Startup => Screen::Startup,
        Page::EnvironmentVariables => Screen::Environment,
        Page::Privacy => Screen::Permissions,
        Page::SetUp => Screen::Setup,
        Page::Advanced => Screen::System,
    })
}

#[derive(Debug, Clone)]
enum Message {
    /// Open a place: Home, a group's page or a page.
    Go(Place),
    /// One level up — see [`Place::up`]. Alt+Left, Backspace outside a
    /// field, and the mouse's back button.
    Back,
    SearchChanged(String),
    /// Enter in the search field: take the palette's first result.
    SearchSubmit,
    /// A setting picked in the palette: go to its page, then send the
    /// page what it needs to bring that setting into view.
    Reveal(Page, Vec<Message>),
    FocusSearch,
    ClearOrCancel,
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
    Noop,
}

struct App {
    place: Place,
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
    search_query: String,
    search_id: Id,
    font_scale: FontScale,
    /// The app's own preferences; [`prefs`] holds the copy rows read.
    prefs: prefs::Prefs,
    /// Why the last change to `prefs` could not be saved, under the
    /// switch that made it.
    prefs_error: Option<String>,
    main_window: Option<window::Id>,
    /// The pinned countdown prompt, while a display change is provisional.
    revert_popup: Option<window::Id>,
}

impl App {
    fn new() -> (Self, Task<Message>) {
        // Settings draws at the generous sizes. Chosen here, the first
        // thing `new` does, rather than only in `main`, so a test or the
        // offscreen render that builds an `App` gets the same density a
        // window does: there is no other way for them to ask for it.
        // `init` keeps the first choice, so a second `App::new` is
        // harmless.
        density::init(density::Density::Comfortable);
        let (displays, displays_task) = DisplaysModule::new();
        let (window_rules, window_rules_task) = WindowRulesModule::new();
        let (shortcuts, shortcuts_task) = ShortcutsModule::new();
        let (input, input_task) = InputModule::new();
        let (network, network_task) =
            NetworkModule::new(std::sync::Arc::new(LazyNetworkManagerBackend::new()));
        let (bluetooth, bluetooth_task) =
            BluetoothModule::new(std::sync::Arc::new(LazyBlueZBackend::new()));
        let (power, power_task) = PowerModule::new(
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
        let place = INITIAL_PLACE.get().copied().unwrap_or(Place::Home);
        let screen = App::screen_of(place);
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
                search_query: INITIAL_SEARCH.get().cloned().unwrap_or_default(),
                search_id: Id::unique(),
                font_scale: FontScale(hyprforge_ui::theme::active().font_scale),
                prefs: prefs::load(),
                prefs_error: None,
                main_window: None,
                revert_popup: None,
            },
            Task::batch([
                window::open(main_window_settings()).1.map(Message::WindowOpened),
                displays_task.map(Message::Displays),
                window_rules_task.map(Message::WindowRules),
                shortcuts_task.map(Message::Shortcuts),
                input_task.map(Message::Input),
                network_task.map(Message::Network),
                bluetooth_task.map(Message::Bluetooth),
                power_task.map(Message::Power),
                tray_task.map(Message::Tray),
                app_keys_task.map(Message::AppKeys),
                appearance_task.map(Message::Appearance),
                desktop_task.map(Message::Desktop),
                default_apps_task.map(Message::DefaultApps),
                session_task.map(Message::Session),
                system_task.map(Message::System),
                setup_task.map(Message::Setup),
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
        match message {
            Message::Go(place) => {
                self.place = place;
                self.open_tabs();
                // Going somewhere closes the palette, whether it was the
                // palette that sent you or the sidebar.
                self.search_query.clear();
                Task::none()
            }
            // One level up, and nowhere from Home or a group's page — which
            // have no level above them.
            Message::Back => match self.place.up() {
                Some(place) => self.update(Message::Go(place)),
                None => Task::none(),
            },
            Message::SearchSubmit => match self.palette().first() {
                Some(pick) => self.update(pick),
                None => Task::none(),
            },
            Message::Reveal(page, messages) => {
                self.place = Place::Page(page);
                self.open_tabs();
                self.search_query.clear();
                let mut tasks = Vec::with_capacity(messages.len());
                for message in messages {
                    tasks.push(self.update(message));
                }
                Task::batch(tasks)
            }
            Message::SearchChanged(query) => {
                self.search_query = query;
                Task::none()
            }
            Message::FocusSearch => operation::focus(self.search_id.clone()),
            Message::ClearOrCancel => {
                if !self.search_query.is_empty() {
                    self.search_query.clear();
                    Task::none()
                } else {
                    // Harmless no-ops when nothing's open: RenameCancelled
                    // clears a rename that may not be in progress,
                    // DraftCancel/CancelSetup close forms/dialogs that may
                    // already be closed. Cheaper and more robust than
                    // tracking "is anything open" at the App level.
                    Task::batch([
                        self.displays
                            .update(modules::displays::Message::RenameCancelled)
                            .map(Message::Displays),
                        self.displays
                            .update(modules::displays::Message::DeleteCancel)
                            .map(Message::Displays),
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
                let task = self.displays.update(msg).map(Message::Displays);
                Task::batch([task, self.sync_revert_popup()])
            }
            Message::Input(msg) => self.input.update(msg).map(Message::Input),
            Message::Network(msg) => self.network.update(msg).map(Message::Network),
            Message::Bluetooth(msg) => self.bluetooth.update(msg).map(Message::Bluetooth),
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
            Message::WindowClosed(id) => {
                if Some(id) == self.revert_popup {
                    self.revert_popup = None;
                    // Closing the prompt is not an answer. The daemon keeps
                    // its own countdown and still reverts, so the change
                    // can't be silently kept by dismissing the window.
                    return Task::none();
                }
                if Some(id) == self.main_window {
                    return iced::exit();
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
                        self.open_tabs();
                    }
                }
                Task::perform(focus_self(), |()| Message::Noop)
            }
            Message::ShowConfigNames(on) => {
                self.prefs.show_config_names = on;
                self.prefs_error = prefs::save(&self.prefs).err().map(|e| format!("Couldn't save this: {e}"));
                Task::none()
            }
            Message::SearchFromRail => {
                // The rail has no field: open the sidebar, which has one.
                self.prefs.sidebar_collapsed = false;
                if let Err(e) = prefs::save(&self.prefs) {
                    tracing::warn!(error = %e, "couldn't save whether the sidebar is collapsed");
                }
                operation::focus(self.search_id.clone())
            }
            Message::ToggleSidebar => {
                self.prefs.sidebar_collapsed = !self.prefs.sidebar_collapsed;
                // Collapsed for this session even if it can't be kept;
                // a sidebar button is no place for an error, so it is
                // logged rather than shown.
                if let Err(e) = prefs::save(&self.prefs) {
                    tracing::warn!(error = %e, "couldn't save whether the sidebar is collapsed");
                }
                Task::none()
            }
            Message::Noop => Task::none(),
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
            Place::Page(page) => match body(page) {
                Body::Old(screen) => Some(screen),
            },
            Place::Home | Place::Group(_) => None,
        }
    }

    fn screen(&self) -> Option<Screen> {
        App::screen_of(self.place)
    }

    fn host(&self) -> Option<Host> {
        self.screen().map(Screen::host)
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
        match self.host()? {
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

    /// Points Appearance, Desktop and Session at the tab the current page is.
    ///
    /// Called wherever the page changes. Their tabs are pages of their
    /// own now, and the module still draws whichever tab it was last
    /// told — so a page that forgot to say which would show its sibling.
    fn open_tabs(&mut self) {
        // Through the modules' own `TabSelected`, which only sets the tab
        // and returns no task — the same message their tab rows sent
        // before the tabs became pages.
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

    /// Every setting any page offers the palette, tagged with its page.
    fn search_entries(&self) -> Vec<(Page, SearchEntry<Message>)> {
        let tag = |page: Page| move |e: SearchEntry<Message>| (page, e);
        let mut all: Vec<(Page, SearchEntry<Message>)> = Vec::new();
        all.extend(
            self.input
                .search_entries()
                .into_iter()
                .map(|e| e.map(Message::Input))
                .map(tag(Page::KeyboardAndMouse)),
        );
        all.extend(
            self.appearance
                .search_entries()
                .into_iter()
                .map(|e| e.map(Message::Appearance))
                .map(tag(Page::WindowsAndTiling)),
        );
        all.extend(
            self.system.search_entries().into_iter().map(|e| e.map(Message::System)).map(tag(Page::Advanced)),
        );
        all.extend(
            self.setup.search_entries().into_iter().map(|e| e.map(Message::Setup)).map(tag(Page::SetUp)),
        );
        all
    }

    /// What the palette shows for the current query.
    fn palette(&self) -> Palette {
        let query = &self.search_query;
        let pages: Vec<Page> = Page::ALL.to_vec();
        let entries = self.search_entries();
        let mut settings: Vec<(Page, SearchEntry<Message>)> =
            search::best(query, entries.iter(), |(_, e)| e.label, PALETTE_ROWS)
                .into_iter()
                .cloned()
                .collect();
        let mut keys: Vec<(Page, SearchEntry<Message>)> =
            search::best(query, entries.iter(), |(_, e)| e.key, PALETTE_ROWS)
                .into_iter()
                .cloned()
                .collect();
        // A config name still finds its setting with names hidden — someone
        // pasting `gaps_in` from a guide should land on "Gaps between
        // windows" — but as the setting, by its name, not as a key = value
        // line.
        if !prefs::show_config_names() {
            for found in keys.drain(..) {
                if settings.len() < PALETTE_ROWS && !settings.iter().any(|(_, e)| e.key == found.1.key) {
                    settings.push(found);
                }
            }
        }
        Palette {
            pages: search::best(query, pages.iter(), |p| p.title(), PALETTE_PAGES)
                .into_iter()
                .copied()
                .collect(),
            settings,
            keys,
        }
    }

    /// The search palette, over the page while the search field has text.
    ///
    /// The first result is drawn selected because it is what Enter
    /// takes — the highlight is the answer to "what happens if I press
    /// Enter now", which a palette otherwise leaves you to guess.
    fn palette_view(&self, scale: FontScale) -> Element<'_, Message> {
        let palette = self.palette();
        let total = palette.pages.len() + palette.settings.len() + palette.keys.len();
        let mut first = true;
        let mut take_first = || std::mem::replace(&mut first, false);

        let row_button = |content: Element<'static, Message>, selected: bool, on_press: Message| {
            iced::widget::button(content)
                .width(Length::Fill)
                .padding([spacing::SM - 2.0, spacing::SM + 2.0])
                .style(move |t: &Theme, status| selectable_row_style(t, status, selected))
                .on_press(on_press)
        };

        let mut body = column![row![
            section_label("Search", scale),
            Space::new().width(Length::Fill),
            config_line(
                match total {
                    1 => "1 match".to_string(),
                    n => format!("{n} matches"),
                },
                scale
            ),
        ]
        .align_y(iced::Alignment::Center)]
        .spacing(2.0);

        if !palette.pages.is_empty() {
            body = body.push(container(section_label("Pages", scale)).padding([spacing::SM, 0.0]));
            for page in palette.pages {
                let selected = take_first();
                let mark = if selected { text() } else { text_dim() };
                let line = row![
                    sign_view(page.sign(), scale.apply(NAV_MARK_BASE), mark),
                    scaled_text(page.title(), density::ROW_TEXT_BASE * 0.9, scale).color(text()),
                ]
                .spacing(spacing::SM + 2.0)
                .align_y(iced::Alignment::Center);
                body = body.push(row_button(line.into(), selected, Message::Go(Place::Page(page))));
            }
        }
        if !palette.settings.is_empty() {
            body = body.push(container(section_label("Settings", scale)).padding([spacing::SM, 0.0]));
            for (page, entry) in palette.settings {
                let selected = take_first();
                // The page name in the text colour on the selected row,
                // where dim text on the accent fill could not be read.
                let crumb = hint_text(page.title(), scale);
                let crumb = if selected { crumb.color(text()) } else { crumb };
                let line = row![
                    scaled_text(entry.label, density::ROW_TEXT_BASE * 0.9, scale).color(text()),
                    Space::new().width(Length::Fill),
                    crumb,
                ]
                .spacing(spacing::SM)
                .align_y(iced::Alignment::Center);
                body = body.push(row_button(line.into(), selected, Message::Reveal(page, entry.reveal)));
            }
        }
        if !palette.keys.is_empty() {
            body = body.push(container(section_label("Config keys", scale)).padding([spacing::SM, 0.0]));
            for (page, entry) in palette.keys {
                let selected = take_first();
                // The stored value in the plain text colour, not the
                // mockup's green-for-true and red-for-false: a setting
                // being off is not an error, and red is reserved for one.
                let mut line = row![
                    config_line(entry.key, scale).color(text()),
                    Space::new().width(Length::Fill),
                ]
                .spacing(spacing::SM)
                .align_y(iced::Alignment::Center);
                let value = match entry.value {
                    Some(v) => config_line(v, scale),
                    None => hint_text("not set here", scale),
                };
                line = line.push(if selected { value.color(text()) } else { value });
                body = body.push(row_button(line.into(), selected, Message::Reveal(page, entry.reveal)));
            }
        }
        if total == 0 {
            body = body.push(
                container(
                    scaled_text(
                        format!("Nothing matches \u{201c}{}\u{201d}.", self.search_query.trim()),
                        density::META_TEXT_BASE,
                        scale,
                    )
                    .color(text_dim()),
                )
                .padding([spacing::SM, 0.0]),
            );
        }
        body = body.push(
            container(config_line("⏎ go to the first result   esc dismiss", scale))
                .padding(iced::Padding { top: spacing::SM, ..iced::Padding::default() }),
        );

        let card = container(body)
            .padding(spacing::MD)
            .max_width(PALETTE_WIDTH)
            .width(Length::Fill)
            .style(|_t: &Theme| container::Style {
                background: Some(Background::Color(surface::card())),
                border: iced::Border {
                    radius: density::outer_radius().into(),
                    width: 1.0,
                    color: surface::card_border(),
                },
                shadow: iced::Shadow {
                    color: iced::Color { a: 0.45, ..iced::Color::BLACK },
                    offset: iced::Vector::new(0.0, 8.0),
                    blur_radius: 28.0,
                },
                ..container::Style::default()
            });
        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(iced::alignment::Horizontal::Center)
            .padding([spacing::SM, spacing::LG])
            .into()
    }

    /// The main window: a sidebar of Home and seven groups, and a pane
    /// holding one place — Home, a group's page, or a page — under its
    /// breadcrumb and title. The pane is one scroll area; the Apply bar is
    /// pinned under it.
    fn settings_view(&self) -> Element<'_, Message> {
        let scale = self.font_scale;

        let pending = self.pending();
        let sidebar = self.sidebar(scale);

        // The crumb line is there on every place, empty on Home and on a
        // group's page, so a title sits at the same height on all of them.
        let crumbs: Vec<Crumb<Message>> = self
            .place
            .crumbs()
            .into_iter()
            .map(|above| Crumb { label: above.title().to_string(), on_press: Some(Message::Go(above)) })
            .collect();
        let mut title_row = row![page_heading(crumbs, self.place.title(), scale)].align_y(iced::Alignment::End);
        // Whatever acts on the whole page — Refresh, Scan — ends on the
        // column's right edge, level with the title.
        if let Some(actions) = self.header_actions(scale) {
            title_row = title_row.push(Space::new().width(Length::Fill)).push(actions);
        }
        let mut top = column![title_row].spacing(spacing::XS).width(Length::Fill);
        // The program a page talks to is for someone who asked to see
        // config names, as one dim mono line under the title.
        if let Some(names) = self.program_line() {
            top = top.push(container(config_line(names, scale)).padding(iced::Padding {
                left: density::row_gutter(scale),
                ..iced::Padding::ZERO
            }));
        }

        let content: Element<'_, Message> = match self.place {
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
        .width(Length::Fill)
        .height(Length::Fill);

        let mut page = column![body].width(Length::Fill);
        // Pinned under the scroll area rather than inside it: changes
        // waiting to be written are the one thing on a page that must
        // never be scrolled out of sight.
        if let Some(p) = pending {
            page = page.push(pending_bar(p.summary, p.preview, p.discard, p.apply, scale));
        }

        // The palette floats over the page while there is a query, so the
        // page it would take you away from stays visible behind it.
        let page: Element<'_, Message> = match self.search_query.trim().is_empty() {
            true => page.into(),
            false => iced::widget::stack![page, self.palette_view(scale)].into(),
        };

        container(row![sidebar, page].height(Length::Fill))
            .style(|_theme: &Theme| container::Style {
                background: Some(Background::Color(surface::root())),
                ..container::Style::default()
            })
            .into()
    }

    /// The program a page talks to, under its title — only while **Show
    /// config names** is on. Plain words are the rule otherwise: a page
    /// is not headed by the name of a daemon.
    fn program_line(&self) -> Option<String> {
        if !self.prefs.show_config_names {
            return None;
        }
        self.subtitle_for(self.host()?)
    }

    /// Home: a link to each place most people come for, and nothing else —
    /// no switch, no slider, no button. A row opens the page itself.
    fn home_view(&self, scale: FontScale) -> Element<'_, Message> {
        let rows = home_rows(self.setup.steps_left()).into_iter().map(|row| {
            LinkRow::new(row.label, Message::Go(Place::Page(row.opens)), scale)
                .mark(sign_view(row.sign, scale.apply(ROW_MARK_BASE), text()))
                .into()
        });
        setting_list(rows).into()
    }

    /// A group's page: its pages as link rows. Sub-pages are not here —
    /// their own page links them.
    fn group_view(&self, group: Group, scale: FontScale) -> Element<'_, Message> {
        let rows = group.pages().into_iter().map(|page| {
            LinkRow::new(page.title(), Message::Go(Place::Page(page)), scale)
                .mark(sign_view(page.sign(), scale.apply(ROW_MARK_BASE), text()))
                .into()
        });
        setting_list(rows).into()
    }

    /// A page: its module's body as it has always been, and under it one
    /// link row for each sub-page.
    fn page_view(&self, page: Page, scale: FontScale) -> Element<'_, Message> {
        let Some(screen) = App::screen_of(Place::Page(page)) else { return Space::new().into() };
        let body = self.screen_body(screen, scale);
        let children = page.children();
        if children.is_empty() {
            return body;
        }
        let links = setting_list(
            children
                .into_iter()
                .map(|child| LinkRow::new(child.title(), Message::Go(Place::Page(child)), scale).into()),
        );
        column![body, container(links).padding(iced::Padding { top: scale.apply(24.0), ..iced::Padding::ZERO })]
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
                self.system.view(scale).map(Message::System),
            ]
            .into(),
            Host::Setup => self.setup.view(scale).map(Message::Setup),
        }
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
    /// Not filtered by the search field: the palette answers searches, and
    /// a sidebar that emptied itself while you typed would take away the
    /// one map of the app that stays put.
    fn sidebar(&self, scale: FontScale) -> Element<'_, Message> {
        let selected = self.place.sidebar_selection();
        let item = |row: SidebarRow| {
            let (label, sign) = match row {
                SidebarRow::Home => ("Home", Sign::Mark(hyprforge_ui::glyph::Mark::Home)),
                SidebarRow::Group(group) => (group.title(), group.sign()),
            };
            let on = row == selected;
            // The text colour on the current row, dim elsewhere. Not the
            // accent: the row's own fill already says "selected" in it,
            // and an accent mark on an accent fill disappeared into it.
            hyprforge_ui::widgets::NavItem {
                label: label.to_string(),
                mark: Some(sign_view(sign, scale.apply(NAV_MARK_BASE), if on { text() } else { text_dim() })),
                badge: None,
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
        let toggle = hyprforge_ui::widgets::sidebar_toggle(!self.prefs.sidebar_collapsed, Message::ToggleSidebar, scale);
        if self.prefs.sidebar_collapsed {
            let side = density::glyph_button(scale);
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
            let top: Element<'_, Message> = column![toggle, magnifier].spacing(spacing::XS).into();
            hyprforge_ui::widgets::nav_rail_with(top, groups, scale)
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
            let top: Element<'_, Message> = row![toggle, search].spacing(spacing::SM).align_y(iced::Alignment::Center).into();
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
        // While the Shortcuts module is recording a chord, every key on the
        // keyboard belongs to it — including Ctrl+F and Escape. Binding
        // Ctrl+F would otherwise navigate to the search box instead of being
        // recorded, and there'd be no way to bind it at all.
        if self.shortcuts.is_capturing() || self.app_keys.is_capturing() {
            return Subscription::batch([
                self.displays.subscription().map(Message::Displays),
                self.shortcuts.subscription().map(Message::Shortcuts),
                self.app_keys.subscription().map(Message::AppKeys),
                self.network.subscription().map(Message::Network),
                self.bluetooth.subscription().map(Message::Bluetooth),
                self.power.subscription().map(Message::Power),
                window::close_events().map(Message::WindowClosed),
                Subscription::run(ipc_stream),
            ]);
        }

        // `listen`, not `listen_with`: it delivers only the key presses no
        // widget took. A Backspace in a focused field is the field's — it
        // deletes a character — so it never arrives here and never goes
        // Back, with no focus tracking of ours to get wrong.
        let shortcuts = keyboard::listen().filter_map(|event| {
            let keyboard::Event::KeyPressed { key, modifiers, .. } = event else {
                return None;
            };
            key_message(&key, modifiers)
        });
        // The mouse's back button, wherever the pointer is.
        let back = iced::event::listen_with(mouse_message);

        Subscription::batch([
            self.displays.subscription().map(Message::Displays),
            self.shortcuts.subscription().map(Message::Shortcuts),
            self.network.subscription().map(Message::Network),
            self.bluetooth.subscription().map(Message::Bluetooth),
            self.power.subscription().map(Message::Power),
            shortcuts,
            back,
            window::close_events().map(Message::WindowClosed),
            Subscription::run(ipc_stream),
        ])
    }
}

/// What a key press nobody else took means to the shell. A pure function
/// of the key and modifiers so the grammar is a table in a test.
///
/// Only `key` is read, and only to recognise keys that produce no text of
/// their own: Escape, Backspace, the arrow, digits and letters under
/// Ctrl. Nothing typed ever reaches here — a letter with no Ctrl is not a
/// shortcut — and nothing derived from a press is logged.
fn key_message(key: &Key, modifiers: keyboard::Modifiers) -> Option<Message> {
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

/// The mouse's back button goes back, as it does in every browser and file
/// manager. Any window, whatever else saw the press.
fn mouse_message(event: iced::Event, _status: iced::event::Status, _window: window::Id) -> Option<Message> {
    match event {
        iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Back)) => Some(Message::Back),
        _ => None,
    }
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
fn sign_view<'a>(sign: Sign, side: f32, color: iced::Color) -> Element<'a, Message> {
    match sign {
        Sign::Page(page) => hyprforge_ui::glyph::page(page, side, color),
        Sign::Mark(mark) => hyprforge_ui::glyph::mark(mark, side, color),
        // A battery is drawn twice as wide as it is tall: half the height
        // makes it as wide as the other marks, in the same square.
        Sign::Battery => container(hyprforge_ui::glyph::battery(0.5, side * 0.5, color, color))
            .width(Length::Fixed(side))
            .height(Length::Fixed(side))
            .center(Length::Fixed(side))
            .into(),
    }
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
            ("idle", Page::SleepAndHibernate),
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
        for page in Page::ALL {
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
        let drawn: Vec<Screen> = Page::ALL
            .iter()
            .map(|p| match body(*p) {
                Body::Old(screen) => screen,
            })
            .collect();
        for screen in Screen::ALL {
            // Compile-time: a new `Screen` variant has to be added to
            // `ALL` and to this match before the suite builds.
            match screen {
                Screen::Monitors | Screen::Power | Screen::Input | Screen::DefaultApps | Screen::Network
                | Screen::Bluetooth | Screen::WindowsWorkspaces | Screen::Shortcuts | Screen::Animations
                | Screen::WindowRules | Screen::Idle | Screen::Startup | Screen::Environment
                | Screen::Gestures | Screen::Permissions | Screen::System | Screen::Appearance
                | Screen::Wallpaper | Screen::NightLight | Screen::Sharing | Screen::Tray
                | Screen::AppShortcuts | Screen::Setup => {}
            }
            let times = drawn.iter().filter(|d| **d == screen).count();
            assert_eq!(times, 1, "{screen:?} is drawn by {times} pages");
        }
        assert_eq!(Screen::ALL.len(), 23);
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
            let Body::Old(screen) = body(*page);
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
    /// same list and the other two would be unreachable.
    #[test]
    fn each_session_list_is_a_page_and_names_its_tab() {
        use modules::session::{Field, Tab};
        let pages = [Screen::Startup, Screen::Environment, Screen::Gestures, Screen::Permissions];
        let tabs: Vec<Tab> = pages.iter().map(|p| p.session_tab().expect("a Session page names its list")).collect();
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
            assert!(!app.setup.steps_left(), "nothing is known before the check answers");
            let todo = |item| (item, hyprforge_setup::State::Todo { what: "x".into() });
            let report = modules::setup::Report {
                states: hyprforge_setup::ITEMS.iter().map(todo).collect(),
                record: Err("none".into()),
            };
            let _ = app.update(Message::Setup(modules::setup::Message::Checked(Box::new(report))));
            assert_eq!(app.place, Place::Home, "the check answered; the window stays where it is");
            assert!(app.setup.steps_left());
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
        key_message(&key, modifiers)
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
        assert!(matches!(mouse_message(button(iced::mouse::Button::Back), status, id), Some(Message::Back)));
        assert!(mouse_message(button(iced::mouse::Button::Left), status, id).is_none());
        assert!(mouse_message(button(iced::mouse::Button::Forward), status, id).is_none());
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
mod palette_tests {
    use super::*;

    fn entry(label: &'static str, key: &'static str) -> SearchEntry<Message> {
        SearchEntry { label, key, value: None, reveal: vec![Message::Noop] }
    }

    /// Enter takes the row drawn highlighted, and that is the first page,
    /// then the first setting, then the first key — the order the palette
    /// draws its groups in. If the two orders ever disagreed, Enter would
    /// go somewhere other than where the highlight said.
    /// Someone pasting a config name from a guide lands on the setting,
    /// shown by its name, with config names hidden; with them shown it is
    /// listed as the key it is.
    #[test]
    fn a_config_name_finds_its_setting_by_name_unless_names_are_shown() {
        crate::modules::with_temp_env(|_dir| {
            let (mut app, _) = App::new();
            app.search_query = "gaps_in".into();

            prefs::set_show_config_names(false);
            let hidden = app.palette();
            assert!(hidden.keys.is_empty(), "no key = value lines with names hidden");
            assert!(
                hidden.settings.iter().any(|(_, e)| e.key == "general:gaps_in"),
                "{:?}",
                hidden.settings.iter().map(|(_, e)| e.key).collect::<Vec<_>>()
            );

            prefs::set_show_config_names(true);
            assert!(app.palette().keys.iter().any(|(_, e)| e.key == "general:gaps_in"));
            prefs::set_show_config_names(false);
        });
    }

    /// `App::new` is where Settings chooses Comfortable, so a window and
    /// the offscreen render, which both build their `App` there, draw at
    /// the same sizes. A Compact `App` would draw the old sizes without
    /// any test noticing: the render also asserts it, and any other test
    /// that draws must build its `App` the same way.
    #[test]
    fn settings_draws_comfortable_from_its_first_frame() {
        crate::modules::with_temp_env(|_dir| {
            let (_app, _) = App::new();
            assert_eq!(density::active(), density::Density::Comfortable);
        });
    }

    #[test]
    fn enter_takes_the_row_the_palette_highlights() {
        let with_page = Palette {
            pages: vec![Page::Network],
            settings: vec![(Page::KeyboardAndMouse, entry("Natural scroll", "input:natural_scroll"))],
            keys: vec![],
        };
        assert!(matches!(with_page.first(), Some(Message::Go(Place::Page(Page::Network)))));

        let settings_first = Palette {
            pages: vec![],
            settings: vec![(Page::KeyboardAndMouse, entry("Natural scroll", "input:natural_scroll"))],
            keys: vec![(Page::Advanced, entry("Other", "misc:other"))],
        };
        assert!(matches!(settings_first.first(), Some(Message::Reveal(Page::KeyboardAndMouse, _))));

        let keys_only = Palette {
            pages: vec![],
            settings: vec![],
            keys: vec![(Page::Advanced, entry("Other", "misc:other"))],
        };
        assert!(matches!(keys_only.first(), Some(Message::Reveal(Page::Advanced, _))));

        let empty = Palette { pages: vec![], settings: vec![], keys: vec![] };
        assert!(empty.first().is_none());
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
    use iced::{Color, Rectangle};
    use iced_runtime::core::renderer::Style;
    use iced_runtime::user_interface::{Cache, UserInterface};

    /// One screen of `app`, drawn offscreen through the software renderer at
    /// `size` logical pixels and `scale`, to `$SHOTS/settings-<name>.png`.
    fn draw(app: &App, shots: &str, name: &str, w: f32, h: f32, scale: f32) {
        let (pw, ph) = ((w * scale) as u32, (h * scale) as u32);
        let theme = hyprforge_ui::theme::active();
        let font = iced::Font::with_name(Box::leak(theme.font.clone().into_boxed_str()));
        let mut renderer = iced::Renderer::Secondary(iced_tiny_skia::Renderer::new(font, iced::Pixels(theme.font_size)));
        let size = Size::new(w, h);
        let mut ui = UserInterface::build(app.settings_view(), size, Cache::default(), &mut renderer);
        // One redraw event before drawing, as a window always has:
        // a button learns its status from that event and draws as
        // *disabled* until it has seen one, so every button in a
        // render was faded — enabled or not.
        let _ = ui.update(
            &[iced::Event::Window(window::Event::RedrawRequested(std::time::Instant::now()))],
            iced::mouse::Cursor::Unavailable,
            &mut renderer,
            &mut iced_runtime::core::clipboard::Null,
            &mut Vec::new(),
        );
        ui.draw(&mut renderer, &app.theme(window::Id::unique()), &Style { text_color: Color::WHITE }, iced::mouse::Cursor::Unavailable);
        let iced::Renderer::Secondary(mut skia) = renderer else { unreachable!() };
        let mut pixmap = tiny_skia::Pixmap::new(pw, ph).unwrap();
        let mut mask = tiny_skia::Mask::new(pw, ph).unwrap();
        skia.draw(&mut pixmap.as_mut(), &mut mask, &iced_tiny_skia::graphics::Viewport::with_physical_size(Size::new(pw, ph), scale), &[Rectangle::with_size(size)], Color::BLACK);
        // Drawn text borrows from the tree: only now may it go.
        drop(ui);
        for px in pixmap.data_mut().chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        pixmap.save_png(std::path::Path::new(shots).join(format!("settings-{name}.png"))).unwrap();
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

    #[test]
    #[ignore = "manual: draws every place to $SHOTS; a tool, never run automatically"]
    fn render_every_screen() {
        let Ok(shots) = std::env::var("SHOTS") else {
            eprintln!("HYPRFORGE-SKIP: render_every_screen draws only with $SHOTS set");
            return;
        };
        // Nothing from this machine: an empty config home (the modules
        // write their `require` lines into it as they start), no dconf,
        // no Hyprland config, and a theme made here. What a module would
        // load in a background task arrives as a fixture instead.
        crate::modules::with_temp_env(|_dir| {
            hyprforge_ui::theme::init(fixture_theme());
            let (mut app, _) = App::new();
            // The render is only of any use if it draws what a window
            // draws: Compact here would silently show the old sizes.
            assert_eq!(density::active(), density::Density::Comfortable, "the render drew at Compact");
            // Home's first row exists once Set up's first check says steps
            // are left: told so here, from the catalogue's own items.
            let todo = |item| (item, hyprforge_setup::State::Todo { what: "to do".into() });
            let _ = app.update(Message::Setup(modules::setup::Message::Checked(Box::new(modules::setup::Report {
                states: hyprforge_setup::ITEMS.iter().map(todo).collect(),
                record: Ok(Default::default()),
            }))));
            // App shortcuts asks the installed apps in a task, which a
            // render does not run; answered with none installed.
            let _ = app.app_keys.update(modules::app_keys::Message::Loaded(Vec::new()));
            // Window rules name apps from the installed entries: none.
            let _ = app.window_rules.update(modules::window_rules::Message::AppsLoaded(std::sync::Arc::new(
                hyprforge_mime::MimeDb::load_from(&[], &[]),
            )));
            app.displays.render_fixture(true);
            app.network.render_fixture();
            app.default_apps.render_fixture();
            app.window_rules.render_fixture_lists();

            // Every place, at the window's own size on this screen's scale,
            // and again at the approved pictures' size, 1100 x 760 at 1,
            // as `-mock`, so a render can be laid over `s01`..`s11`.
            // Two with the sidebar collapsed to its icons.
            let places = every_place();
            let collapsed_too = [Place::Home, Place::Page(Page::WindowRules), Place::Page(Page::Displays)];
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
                    let name = format!("{}{}", slug(place), if collapsed { "-collapsed" } else { "" });
                    draw(&app, &shots, &name, 1280.0, 800.0, 1.6);
                    draw(&app, &shots, &format!("{name}-mock"), 1100.0, 760.0, 1.0);
                }
            }
            app.prefs.sidebar_collapsed = false;
            app.place = Place::Home;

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
                draw(&app, &shots, name, size.0, size.1, 1.6);
            };
            // Tall, so a page that scrolls in a window is in the picture
            // from top to bottom. The least width the window is allowed
            // (`main_window_settings`) is the other thing worth drawing.
            let normal = (1280.0, 1800.0);
            let tall = (1280.0, 4600.0);
            let smallest = (760.0, 4600.0);
            editor(Page::Displays, "monitors-editor", normal, &|a| a.displays.render_fixture(true));
            editor(Page::Displays, "monitors-editor-no-modes", normal, &|a| a.displays.render_fixture(false));
            editor(Page::WindowRules, "windowrules-editor", tall, &|a| a.window_rules.render_fixture_editor());
            editor(Page::WindowRules, "windowrules-editor-smallest", smallest, &|a| a.window_rules.render_fixture_editor());
            editor(Page::WindowRules, "windowrules-lists", (1280.0, 1100.0), &|a| a.window_rules.render_fixture_lists());
            editor(Page::WindowRules, "windowrules-lists-smallest", (760.0, 1400.0), &|a| a.window_rules.render_fixture_lists());
            editor(Page::KeyboardShortcuts, "shortcuts-editor", normal, &|a| a.shortcuts.render_fixture(false));
            editor(Page::KeyboardShortcuts, "shortcuts-editor-capturing", normal, &|a| a.shortcuts.render_fixture(true));
            editor(Page::Network, "network-list", normal, &|a| a.network.render_fixture());
            editor(Page::Network, "network-join", normal, &|a| a.network.render_fixture_join());
            editor(Page::DefaultApps, "defaultapps-rows", normal, &|a| a.default_apps.render_fixture());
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
            // One finished entry per Session list, stored (not saved) by
            // the module's fixture, which also clears what this machine's
            // config put there.
            {
                use modules::session::{Field, Tab};
                let sessions = [
                    (Tab::Autostart, "autostart", Page::Startup, &[(Field::Command, "waybar"), (Field::Note, "the bar")][..]),
                    (Tab::Environment, "environment", Page::EnvironmentVariables, &[(Field::Name, "GTK_THEME"), (Field::Value, "Adwaita:dark")][..]),
                    (Tab::Gestures, "gestures", Page::TouchpadGestures, &[(Field::Fingers, "3"), (Field::Mods, "SUPER")][..]),
                    (Tab::Permissions, "permissions", Page::Privacy, &[(Field::Binary, "/usr/bin/grim")][..]),
                ];
                for (tab, label, page, fields) in sessions {
                    editor(page, &format!("session-{label}"), normal, &|a| a.session.render_fixture(tab, fields));
                }
            }
        });
    }
}
