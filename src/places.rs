//! Where everything in Settings lives: Home, seven groups, and the pages
//! under them. Pure data and decisions — nothing here draws, so every
//! rule about navigation is a test over plain values.
//!
//! Three levels. **Home** is the way in. A **group** is a page that lists
//! its pages. A **page** is one subject, and a page may have **sub-pages**:
//! the rest of its subject, reached from a row at its foot. The grouping is
//! candidate `a` of `.forge/settings/grouping.json`, and the names are its
//! names, in plain words: never an ampersand.
//!
//! [`Screen`](crate::Screen) is a different question — *what draws the
//! body* — and stays in `main.rs`: several pages are one module's tabs,
//! and a page that is redesigned changes its body without moving.

use hyprforge_ui::glyph::{Mark, Page as PageMark};

/// The seven things the sidebar lists under Home, in grouping order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Group {
    Connections,
    Devices,
    Power,
    Desktop,
    Apps,
    PeopleAndPrivacy,
    System,
}

impl Group {
    pub const ALL: [Group; 7] = [
        Group::Connections,
        Group::Devices,
        Group::Power,
        Group::Desktop,
        Group::Apps,
        Group::PeopleAndPrivacy,
        Group::System,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Group::Connections => "Connections",
            Group::Devices => "Devices",
            Group::Power => "Power",
            Group::Desktop => "Desktop",
            Group::Apps => "Apps",
            Group::PeopleAndPrivacy => "People and privacy",
            Group::System => "System",
        }
    }

    /// The mark in the sidebar.
    pub fn sign(self) -> Sign {
        match self {
            Group::Connections => Sign::Mark(Mark::Wifi),
            Group::Devices => Sign::Page(PageMark::Keyboard),
            Group::Power => Sign::Mark(Mark::Power),
            Group::Desktop => Sign::Mark(Mark::Desktop),
            Group::Apps => Sign::Page(PageMark::Apps),
            Group::PeopleAndPrivacy => Sign::Mark(Mark::Person),
            Group::System => Sign::Page(PageMark::Advanced),
        }
    }

    /// The name after `group:` in `--screen group:power`. The prefix is
    /// there because `power`, `desktop` and `system` already name pages.
    pub fn cli_name(self) -> &'static str {
        match self {
            Group::Connections => "connections",
            Group::Devices => "devices",
            Group::Power => "power",
            Group::Desktop => "desktop",
            Group::Apps => "apps",
            Group::PeopleAndPrivacy => "people-and-privacy",
            Group::System => "system",
        }
    }

    /// The pages listed on this group's page — its direct children, in
    /// order. Sub-pages are not here: their parent lists them.
    pub fn pages(self) -> Vec<Page> {
        self.pages_among(Page::ALL)
    }

    /// [`pages`](Self::pages), among only the pages that exist.
    pub fn pages_among(self, built: &[Page]) -> Vec<Page> {
        built.iter().copied().filter(|p| p.parent() == Parent::Group(self)).collect()
    }
}

/// Every group that has at least one page among `built`: a group with
/// nothing in it is not drawn, because a row is drawn only once it leads
/// somewhere.
pub fn groups_among(built: &[Page]) -> Vec<Group> {
    Group::ALL.into_iter().filter(|g| built.iter().any(|p| p.group() == *g)).collect()
}

/// What a row's mark is: one of the shared page marks, one of the shared
/// small marks, or the battery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sign {
    Page(PageMark),
    Mark(Mark),
    Battery,
}

/// A page, or a sub-page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Page {
    Network,
    /// The network in use: its addresses, Disconnect, Forget. About one
    /// thing, so reached from that network's row only ([`Page::has_subject`]).
    NetworkDetails,
    SavedNetworks,
    Bluetooth,
    /// A paired device: Disconnect or Connect, whether it may connect without
    /// asking, Forget. About one thing, so reached from that device's row only
    /// ([`Page::has_subject`]).
    BluetoothDevice,
    Sharing,
    Displays,
    /// The sets of screens this computer remembers, to switch to one or
    /// forget it.
    SavedLayouts,
    NightLight,
    KeyboardAndMouse,
    /// The rest of the keyboard and the pointer, by device: generated from
    /// the catalogue (`placement.rs`). The long tail is Advanced's.
    MoreKeyboardAndMouse,
    TouchpadGestures,
    BatteryAndPower,
    SleepAndHibernate,
    MoreSleepSettings,
    Appearance,
    Animations,
    Wallpaper,
    WindowsAndTiling,
    WindowRules,
    KeyboardShortcuts,
    AppShortcuts,
    Tray,
    DefaultApps,
    Startup,
    EnvironmentVariables,
    Privacy,
    SetUp,
    /// Placeholders until each is built: General links them, and each
    /// page says only that it is not here yet.
    SystemUpdates,
    FirmwareUpdates,
    Storage,
    DateAndTime,
    Advanced,
    About,
}

/// What a page sits under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parent {
    Group(Group),
    Page(Page),
}

impl Page {
    /// In the order a group page lists them.
    pub const ALL: &'static [Page] = &[
        Page::Network,
        Page::NetworkDetails,
        Page::SavedNetworks,
        Page::Bluetooth,
        Page::BluetoothDevice,
        Page::Sharing,
        Page::Displays,
        Page::SavedLayouts,
        Page::NightLight,
        Page::KeyboardAndMouse,
        Page::MoreKeyboardAndMouse,
        Page::TouchpadGestures,
        Page::BatteryAndPower,
        Page::SleepAndHibernate,
        Page::MoreSleepSettings,
        Page::Appearance,
        Page::Animations,
        Page::Wallpaper,
        Page::WindowsAndTiling,
        Page::WindowRules,
        Page::KeyboardShortcuts,
        Page::AppShortcuts,
        Page::Tray,
        Page::DefaultApps,
        Page::Startup,
        Page::EnvironmentVariables,
        Page::Privacy,
        Page::SetUp,
        Page::SystemUpdates,
        Page::FirmwareUpdates,
        Page::Storage,
        Page::DateAndTime,
        Page::Advanced,
        Page::About,
    ];

    /// Plain words, never an ampersand.
    pub fn title(self) -> &'static str {
        match self {
            Page::Network => "Network",
            Page::NetworkDetails => "Network details",
            Page::SavedNetworks => "Saved networks",
            Page::Bluetooth => "Bluetooth",
            Page::BluetoothDevice => "Bluetooth device",
            Page::Sharing => "Sharing",
            Page::Displays => "Displays",
            Page::SavedLayouts => "Saved layouts",
            Page::NightLight => "Night light",
            Page::KeyboardAndMouse => "Keyboard and mouse",
            Page::MoreKeyboardAndMouse => "More keyboard and mouse settings",
            Page::TouchpadGestures => "Touchpad gestures",
            Page::BatteryAndPower => "Battery and power",
            Page::SleepAndHibernate => "Sleep and hibernate",
            Page::MoreSleepSettings => "More sleep settings",
            Page::Appearance => "Appearance",
            Page::Animations => "Animations",
            Page::Wallpaper => "Wallpaper",
            Page::WindowsAndTiling => "Windows and tiling",
            Page::WindowRules => "Window rules",
            Page::KeyboardShortcuts => "Keyboard shortcuts",
            Page::AppShortcuts => "App shortcuts",
            Page::Tray => "Tray",
            Page::DefaultApps => "Default apps",
            Page::Startup => "Startup",
            Page::EnvironmentVariables => "Environment variables",
            Page::Privacy => "Privacy",
            Page::SetUp => "Set up",
            Page::SystemUpdates => "System updates",
            Page::FirmwareUpdates => "Firmware updates",
            Page::Storage => "Storage",
            Page::DateAndTime => "Date and time",
            Page::Advanced => "Advanced",
            Page::About => "About",
        }
    }

    pub fn parent(self) -> Parent {
        match self {
            Page::Network | Page::Bluetooth | Page::Sharing => Parent::Group(Group::Connections),
            Page::Displays | Page::KeyboardAndMouse => Parent::Group(Group::Devices),
            Page::NetworkDetails | Page::SavedNetworks => Parent::Page(Page::Network),
            Page::BluetoothDevice => Parent::Page(Page::Bluetooth),
            Page::NightLight | Page::SavedLayouts => Parent::Page(Page::Displays),
            Page::MoreSleepSettings => Parent::Page(Page::SleepAndHibernate),
            Page::TouchpadGestures | Page::MoreKeyboardAndMouse => Parent::Page(Page::KeyboardAndMouse),
            Page::BatteryAndPower | Page::SleepAndHibernate => Parent::Group(Group::Power),
            Page::Appearance
            | Page::Wallpaper
            | Page::WindowsAndTiling
            | Page::KeyboardShortcuts
            | Page::Tray => Parent::Group(Group::Desktop),
            Page::Animations => Parent::Page(Page::Appearance),
            Page::WindowRules => Parent::Page(Page::WindowsAndTiling),
            Page::AppShortcuts => Parent::Page(Page::KeyboardShortcuts),
            Page::DefaultApps | Page::Startup => Parent::Group(Group::Apps),
            Page::EnvironmentVariables => Parent::Page(Page::Startup),
            Page::Privacy => Parent::Group(Group::PeopleAndPrivacy),
            Page::SetUp
            | Page::SystemUpdates
            | Page::FirmwareUpdates
            | Page::Storage
            | Page::DateAndTime
            | Page::Advanced
            | Page::About => Parent::Group(Group::System),
        }
    }

    /// The group at the top of this page's ancestry.
    pub fn group(self) -> Group {
        match self.parent() {
            Parent::Group(g) => g,
            Parent::Page(p) => p.group(),
        }
    }

    /// Whether this page is about one thing that is chosen elsewhere — a
    /// network, a device — so it is reached from the row that names it and
    /// from nowhere else: not a link at its parent's foot, not a search
    /// result, not a `--screen` name.
    pub fn has_subject(self) -> bool {
        matches!(self, Page::NetworkDetails | Page::BluetoothDevice)
    }

    /// The sub-pages linked from the foot of this page, in order.
    pub fn children(self) -> Vec<Page> {
        self.children_among(Page::ALL)
    }

    pub fn children_among(self, built: &[Page]) -> Vec<Page> {
        built.iter().copied().filter(|p| p.parent() == Parent::Page(self)).collect()
    }

    /// The words a person might type for this page besides its title: every
    /// name `--screen` has ever accepted for it (so a person who knew the
    /// old "Keybinds", "Idle & lock" or "Monitors" still finds it), and the
    /// everyday words for what is on it. Lower case; matched the way a
    /// title is. Never a word for something the page does not do — a word
    /// that finds a page which cannot do the thing is a promise broken.
    pub fn words(self) -> &'static [&'static str] {
        match self {
            Page::Network => &["wifi", "wi-fi", "wireless", "internet", "ethernet"],
            // Never found: it has no name until a network is chosen.
            Page::NetworkDetails => &[],
            Page::SavedNetworks => &["saved networks", "saved-networks", "forget network", "known networks"],
            Page::Bluetooth => &["bt", "pair", "headphones", "keyboard", "devices"],
            // Never found: it has no name until a device is chosen.
            Page::BluetoothDevice => &[],
            // The last four were More sharing settings' until its rows moved
            // onto Sharing (2026-12-14).
            Page::Sharing => &[
                "screen-sharing",
                "screensharing",
                "screen sharing",
                "screencast",
                "more-sharing-settings",
                "frame rate",
                "picker",
                "screen share black",
            ],
            Page::Displays => &["monitors", "monitor", "screens", "resolution", "scaling", "refresh rate"],
            Page::SavedLayouts => &["saved layouts", "saved-layouts", "profiles", "display profiles", "docked"],
            Page::NightLight => &["nightlight", "night-light", "blue light", "warmer"],
            Page::KeyboardAndMouse => &[
                "keyboard-mouse", "input", "keyboard", "mouse", "touchpad", "pointer", "scroll", "layout",
            ],
            Page::MoreKeyboardAndMouse => &[
                "more-keyboard-and-mouse", "repeat", "caps lock", "compose", "num lock", "acceleration", "tablet",
                "touchscreen", "focus follows mouse", "fine-tuning",
            ],
            Page::TouchpadGestures => &["gestures", "swipe", "touchpad"],
            Page::BatteryAndPower => &["power", "battery", "charging", "power mode", "power saver", "performance"],
            Page::SleepAndHibernate => &["keep-awake", "keep awake", "sleep", "lid"],
            // What the old Idle & lock page did, and does here: the idle
            // steps that lock, dim, turn the screen off or suspend.
            Page::MoreSleepSettings => &[
                "idle", "idle-lock", "idle & lock", "your own steps", "idle steps", "hypridle", "screensaver",
                "suspend", "lock", "screen off", "timeout",
            ],
            Page::Appearance => &["theme", "dark", "light", "dark mode", "cursor", "font", "icons", "gtk"],
            Page::Animations => &["motion", "transitions", "speed"],
            Page::Wallpaper => &["desktop", "background", "picture"],
            Page::WindowsAndTiling => &[
                "windows", "workspaces", "windows-workspaces", "windows & workspaces", "tiling", "layout", "gaps",
                "borders",
            ],
            Page::WindowRules => &["window-rules", "windowrules", "rules", "float"],
            Page::KeyboardShortcuts => &["keybinds", "shortcuts", "binds", "hotkeys"],
            Page::AppShortcuts => &["app-shortcuts", "app-keys", "app keys"],
            Page::Tray => &["tray", "status icons"],
            Page::DefaultApps => &["default-apps", "defaults", "applications", "apps", "browser", "open with"],
            Page::Startup => &["session", "autostart", "startup", "login", "run at login"],
            Page::EnvironmentVariables => &["environment", "env", "variables"],
            Page::Privacy => &["privacy", "permissions", "screen capture", "ask first"],
            Page::SetUp => &["setup", "set-up", "get-started", "get started", "finish", "install"],
            Page::Advanced => &["advanced", "system", "config names"],
            // The placeholders: only the words for what each will be, so a
            // search lands on the page that says it is not here yet rather
            // than on nothing.
            Page::SystemUpdates => &["updates", "system-updates", "upgrade", "software updates"],
            Page::FirmwareUpdates => &["firmware", "firmware-updates", "bios", "fwupd"],
            Page::Storage => &["disk", "disks", "space", "drive"],
            Page::DateAndTime => &["date-time", "date-and-time", "date & time", "time", "clock"],
            Page::About => &["about", "version", "this computer"],
        }
    }

    /// The mark beside this page on a group page and in Home.
    pub fn sign(self) -> Sign {
        match self {
            Page::Network | Page::NetworkDetails | Page::SavedNetworks => Sign::Page(PageMark::Network),
            Page::Bluetooth | Page::BluetoothDevice => Sign::Page(PageMark::Bluetooth),
            Page::Sharing => Sign::Page(PageMark::ScreenSharing),
            Page::Displays | Page::SavedLayouts => Sign::Page(PageMark::Display),
            Page::NightLight => Sign::Page(PageMark::NightLight),
            Page::KeyboardAndMouse | Page::MoreKeyboardAndMouse | Page::TouchpadGestures => Sign::Page(PageMark::Keyboard),
            Page::BatteryAndPower => Sign::Battery,
            Page::SleepAndHibernate | Page::MoreSleepSettings => Sign::Mark(Mark::Moon),
            Page::Appearance => Sign::Page(PageMark::Appearance),
            Page::Animations => Sign::Page(PageMark::Animation),
            Page::Wallpaper => Sign::Page(PageMark::Wallpaper),
            Page::WindowsAndTiling => Sign::Page(PageMark::Windows),
            Page::WindowRules => Sign::Page(PageMark::WindowRules),
            Page::KeyboardShortcuts | Page::AppShortcuts => Sign::Page(PageMark::Keybinds),
            Page::Tray => Sign::Page(PageMark::Tray),
            Page::DefaultApps => Sign::Page(PageMark::Apps),
            Page::Startup | Page::Privacy => Sign::Page(PageMark::Session),
            Page::EnvironmentVariables | Page::Advanced => Sign::Page(PageMark::Advanced),
            Page::SetUp => Sign::Page(PageMark::Setup),
            Page::SystemUpdates => Sign::Mark(Mark::Download),
            Page::FirmwareUpdates => Sign::Mark(Mark::Chip),
            Page::Storage => Sign::Mark(Mark::Drive),
            Page::DateAndTime => Sign::Mark(Mark::Clock),
            Page::About => Sign::Mark(Mark::Info),
        }
    }
}

/// Somewhere to be: Home, a group's page, or a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Home,
    Group(Group),
    Page(Page),
}

/// Which row of the sidebar is selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarRow {
    Home,
    Group(Group),
}

impl Place {
    pub fn title(self) -> &'static str {
        match self {
            Place::Home => "General",
            Place::Group(g) => g.title(),
            Place::Page(p) => p.title(),
        }
    }

    /// One level up: a page to its parent; Home and a group's page to
    /// nothing. This is what Back does, wherever the page was reached from
    /// — a page opened from Home goes back to its group.
    pub fn up(self) -> Option<Place> {
        match self {
            Place::Home | Place::Group(_) => None,
            Place::Page(p) => Some(match p.parent() {
                Parent::Group(g) => Place::Group(g),
                Parent::Page(parent) => Place::Page(parent),
            }),
        }
    }

    /// Which sidebar row is selected: Home on Home, and on everything else
    /// the group that holds it, at every level below.
    pub fn sidebar_selection(self) -> SidebarRow {
        match self {
            Place::Home => SidebarRow::Home,
            Place::Group(g) => SidebarRow::Group(g),
            Place::Page(p) => SidebarRow::Group(p.group()),
        }
    }

    /// The places above this one, outermost first — what the line above the
    /// title says. Empty on Home and on a group's page, which have nothing
    /// above them.
    pub fn crumbs(self) -> Vec<Place> {
        let mut above = Vec::new();
        let mut here = self;
        while let Some(up) = here.up() {
            above.push(up);
            here = up;
        }
        above.reverse();
        above
    }
}

/// The pages among `built` that `query` finds, best first: by title, then
/// by [`Page::words`]. A title that starts with the query beats one that
/// merely contains it, and a title beats a word at the same tier, so
/// Enter's first result is the obvious one. Within a tier the pages keep
/// their order.
pub fn find(query: &str, built: &[Page]) -> Vec<Page> {
    use crate::search::score;
    let mut hits: Vec<((u8, u8, usize), Page)> = built
        .iter()
        .enumerate()
        .filter_map(|(at, page)| {
            let by_title = score(query, page.title()).map(|s| (s, 0));
            let by_word = page.words().iter().filter_map(|w| score(query, w)).min().map(|s| (s, 1));
            let best = [by_title, by_word].into_iter().flatten().min()?;
            Some(((best.0, best.1, at), *page))
        })
        .collect();
    hits.sort_by_key(|(rank, _)| *rank);
    hits.into_iter().map(|(_, page)| page).collect()
}

/// What `--screen` and the control socket's `show-screen` accept: every
/// name the app has ever answered to, every page's own name, `home`, and
/// `group:<name>`. Anything else is `None`, so a typo is refused rather
/// than opening somewhere.
pub fn place_from_cli(name: &str) -> Option<Place> {
    let name = name.trim().to_ascii_lowercase().replace('_', "-");
    if let Some(group) = name.strip_prefix("group:") {
        return Group::ALL
            .into_iter()
            .find(|g| g.cli_name() == group || (*g == Group::PeopleAndPrivacy && group == "people"))
            .map(Place::Group);
    }
    let page = match name.as_str() {
        // General was Home; the old name keeps working.
        "general" | "home" => return Some(Place::Home),
        "network" | "wifi" | "wi-fi" => Page::Network,
        "saved-networks" => Page::SavedNetworks,
        "bluetooth" | "bt" => Page::Bluetooth,
        // More sharing settings was a page of its own until its rows moved
        // onto Sharing; its name still opens where they are.
        "screen-sharing" | "screensharing" | "sharing" | "more-sharing-settings" => Page::Sharing,
        "displays" | "monitors" => Page::Displays,
        "saved-layouts" => Page::SavedLayouts,
        "night-light" | "nightlight" => Page::NightLight,
        "keyboard-mouse" | "input" | "keyboard" | "mouse" => Page::KeyboardAndMouse,
        "more-keyboard-and-mouse" => Page::MoreKeyboardAndMouse,
        "gestures" => Page::TouchpadGestures,
        "power" | "battery" => Page::BatteryAndPower,
        // `keep-awake` is the tray's name for it, and has been since
        // before idle was a page of its own.
        "keep-awake" | "sleep" => Page::SleepAndHibernate,
        // Not §3.3's table, which sent every Idle name to Sleep and
        // hibernate: `idle` and `idle-lock` named the Idle page, and its
        // body now lives on More sleep settings, so they follow it. The
        // tray sends `keep-awake`, which stays.
        "idle" | "idle-lock" | "more-sleep-settings" => Page::MoreSleepSettings,
        "appearance" | "theme" => Page::Appearance,
        "animations" => Page::Animations,
        // `desktop` was the screen the wallpaper, night light, idle and
        // sharing pages were tabs of, and it always opened on its first —
        // so it still opens there.
        "wallpaper" | "desktop" => Page::Wallpaper,
        "windows" | "workspaces" | "windows-workspaces" => Page::WindowsAndTiling,
        "window-rules" | "windowrules" | "rules" => Page::WindowRules,
        "keybinds" | "shortcuts" => Page::KeyboardShortcuts,
        "app-shortcuts" | "app-keys" => Page::AppShortcuts,
        "tray" => Page::Tray,
        "default-apps" | "defaults" | "applications" => Page::DefaultApps,
        // `session` was the one page Startup, Environment variables,
        // Touchpad gestures and Privacy were tabs of; procman's button
        // sends it.
        "session" | "autostart" | "startup" => Page::Startup,
        "environment" => Page::EnvironmentVariables,
        "privacy" | "permissions" => Page::Privacy,
        // What `--setup` hands a running window when it finds one open,
        // so the wording matches the flag rather than the page title.
        "setup" | "set-up" | "get-started" => Page::SetUp,
        "advanced" | "system" => Page::Advanced,
        "updates" | "system-updates" => Page::SystemUpdates,
        "firmware" | "firmware-updates" => Page::FirmwareUpdates,
        "storage" => Page::Storage,
        "date-time" | "date-and-time" => Page::DateAndTime,
        "about" => Page::About,
        _ => return None,
    };
    Some(Place::Page(page))
}

/// A page's, a mark's or the battery's sign, drawn `side` square.
pub(crate) fn sign_view<'a, M: 'a>(sign: Sign, side: f32, color: iced::Color) -> iced::Element<'a, M> {
    match sign {
        Sign::Page(page) => hyprforge_ui::glyph::page(page, side, color),
        Sign::Mark(mark) => hyprforge_ui::glyph::mark(mark, side, color),
        // A battery is drawn twice as wide as it is tall: half the height
        // makes it as wide as the other marks, in the same square.
        Sign::Battery => iced::widget::container(hyprforge_ui::glyph::battery(0.5, side * 0.5, color, color))
            .width(iced::Length::Fixed(side))
            .height(iced::Length::Fixed(side))
            .center(iced::Length::Fixed(side))
            .into(),
    }
}

/// A Bluetooth device's sign: the mark for what it is, and Bluetooth's own
/// for a kind that has none.
pub(crate) fn device_sign(kind: hyprforge_bluetooth::DeviceKind) -> Sign {
    use hyprforge_bluetooth::DeviceKind;
    match kind {
        DeviceKind::Keyboard => Sign::Page(PageMark::Keyboard),
        DeviceKind::Headphones | DeviceKind::Headset => Sign::Mark(Mark::Headphones),
        DeviceKind::Mouse => Sign::Mark(Mark::Mouse),
        DeviceKind::Phone => Sign::Mark(Mark::Phone),
        DeviceKind::Speaker => Sign::Mark(Mark::Speaker),
        DeviceKind::Gamepad => Sign::Mark(Mark::Gamepad),
        DeviceKind::Computer | DeviceKind::Watch | DeviceKind::Printer | DeviceKind::Unknown => Page::Bluetooth.sign(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_belongs_to_one_group_and_its_crumbs_end_there() {
        for page in Page::ALL.iter().copied() {
            let crumbs = Place::Page(page).crumbs();
            assert_eq!(crumbs.first(), Some(&Place::Group(page.group())), "{page:?} starts at its group");
            // Each crumb is the parent of the next, down to the page.
            let mut chain = crumbs.clone();
            chain.push(Place::Page(page));
            for pair in chain.windows(2) {
                assert_eq!(pair[1].up(), Some(pair[0]), "{pair:?}");
            }
            // And nothing is its own ancestor.
            assert!(!crumbs.contains(&Place::Page(page)));
        }
        assert_eq!(Place::Home.crumbs(), vec![]);
        assert_eq!(Place::Group(Group::Power).crumbs(), vec![]);
        assert_eq!(
            Place::Page(Page::NightLight).crumbs(),
            vec![Place::Group(Group::Devices), Place::Page(Page::Displays)]
        );
    }

    #[test]
    fn there_are_thirty_four_pages_and_each_is_listed_once() {
        assert_eq!(Page::ALL.len(), 34);
        for (i, page) in Page::ALL.iter().enumerate() {
            assert!(!Page::ALL[i + 1..].contains(page), "{page:?} is listed twice");
        }
    }

    #[test]
    fn page_titles_are_unique_and_never_use_an_ampersand() {
        let mut titles: Vec<&str> = Page::ALL.iter().map(|p| p.title()).collect();
        titles.extend(Group::ALL.iter().map(|g| g.title()));
        titles.push("General");
        for (i, t) in titles.iter().enumerate() {
            assert!(!t.contains('&'), "{t:?} uses an ampersand");
            assert!(!titles[i + 1..].contains(t), "{t:?} names two places");
        }
    }

    #[test]
    fn every_sub_page_is_linked_from_the_foot_of_its_parent() {
        for page in Page::ALL.iter().copied() {
            if let Parent::Page(parent) = page.parent() {
                assert!(parent.children().contains(&page), "{parent:?} does not link {page:?}");
                assert!(
                    !page.group().pages().contains(&page),
                    "{page:?} is a sub-page and must not also be on its group's page"
                );
            } else {
                assert!(page.group().pages().contains(&page), "{page:?} is not on its group's page");
            }
        }
        // No sub-page has sub-pages of its own below the second level here.
        for page in Page::ALL.iter().copied() {
            for child in page.children() {
                assert!(child.children().is_empty(), "{child:?} nests a third level");
            }
        }
    }

    #[test]
    fn a_group_with_no_built_page_is_not_in_the_sidebar() {
        assert_eq!(groups_among(Page::ALL), Group::ALL.to_vec());
        let only_power = [Page::BatteryAndPower, Page::SleepAndHibernate];
        assert_eq!(groups_among(&only_power), vec![Group::Power]);
        // A sub-page alone keeps its group: its ancestry reaches it.
        assert_eq!(groups_among(&[Page::NightLight]), vec![Group::Devices]);
        assert_eq!(groups_among(&[]), vec![]);
    }

    #[test]
    fn the_sidebar_order_is_the_groupings() {
        let titles: Vec<&str> = Group::ALL.iter().map(|g| g.title()).collect();
        assert_eq!(
            titles,
            ["Connections", "Devices", "Power", "Desktop", "Apps", "People and privacy", "System"]
        );
    }

    #[test]
    fn the_group_of_whatever_is_on_screen_stays_selected_at_every_level() {
        assert_eq!(Place::Home.sidebar_selection(), SidebarRow::Home);
        assert_eq!(Place::Group(Group::Power).sidebar_selection(), SidebarRow::Group(Group::Power));
        for page in Page::ALL.iter().copied() {
            assert_eq!(Place::Page(page).sidebar_selection(), SidebarRow::Group(page.group()), "{page:?}");
        }
        // The deepest level there is.
        assert_eq!(
            Place::Page(Page::EnvironmentVariables).sidebar_selection(),
            SidebarRow::Group(Group::Apps)
        );
    }

    #[test]
    fn back_goes_up_one_level_and_a_page_opened_from_home_goes_back_to_its_group() {
        // Where the page was reached from is not recorded, so Home's
        // "Sleep and hibernate" row goes back to Power, not Home.
        assert_eq!(Place::Page(Page::SleepAndHibernate).up(), Some(Place::Group(Group::Power)));
        assert_eq!(Place::Page(Page::NightLight).up(), Some(Place::Page(Page::Displays)));
        assert_eq!(Place::Page(Page::Displays).up(), Some(Place::Group(Group::Devices)));
    }

    #[test]
    fn back_on_home_or_a_group_page_goes_nowhere() {
        assert_eq!(Place::Home.up(), None);
        for group in Group::ALL {
            assert_eq!(Place::Group(group).up(), None);
        }
    }

    #[test]
    fn every_name_a_group_has_opens_its_page() {
        for group in Group::ALL {
            assert_eq!(place_from_cli(&format!("group:{}", group.cli_name())), Some(Place::Group(group)));
        }
        assert_eq!(place_from_cli("group:nowhere"), None);
        assert_eq!(place_from_cli("home"), Some(Place::Home));
        assert_eq!(place_from_cli("general"), Some(Place::Home));
    }

    /// The whole table of what `--screen` and `show-screen` accept: the
    /// tray's names, procman's, `--setup`'s, and every name the app
    /// answered to before the regroup — each still opening the page its
    /// setting moved to.
    #[test]
    fn every_old_screen_name_still_opens_the_page_its_setting_moved_to() {
        let table: &[(&[&str], Page)] = &[
            (&["network", "wifi", "wi-fi"], Page::Network),
            (&["saved-networks"], Page::SavedNetworks),
            (&["bluetooth", "bt"], Page::Bluetooth),
            (&["screen-sharing", "screensharing", "sharing", "more-sharing-settings"], Page::Sharing),
            (&["displays", "monitors"], Page::Displays),
            (&["saved-layouts"], Page::SavedLayouts),
            (&["night-light", "nightlight"], Page::NightLight),
            (&["keyboard-mouse", "input", "keyboard", "mouse"], Page::KeyboardAndMouse),
            (&["more-keyboard-and-mouse"], Page::MoreKeyboardAndMouse),
            (&["gestures"], Page::TouchpadGestures),
            (&["power", "battery"], Page::BatteryAndPower),
            (&["keep-awake", "sleep"], Page::SleepAndHibernate),
            // Not §3.3's table: the Idle page's names go where its body went.
            (&["idle", "idle-lock", "more-sleep-settings"], Page::MoreSleepSettings),
            (&["appearance", "theme"], Page::Appearance),
            (&["animations"], Page::Animations),
            (&["wallpaper", "desktop"], Page::Wallpaper),
            (&["windows", "workspaces", "windows-workspaces"], Page::WindowsAndTiling),
            (&["window-rules", "windowrules", "rules"], Page::WindowRules),
            (&["keybinds", "shortcuts"], Page::KeyboardShortcuts),
            (&["app-shortcuts", "app-keys"], Page::AppShortcuts),
            (&["tray"], Page::Tray),
            (&["default-apps", "defaults", "applications"], Page::DefaultApps),
            (&["session", "autostart", "startup"], Page::Startup),
            (&["environment"], Page::EnvironmentVariables),
            (&["privacy", "permissions"], Page::Privacy),
            (&["setup", "set-up", "get-started"], Page::SetUp),
            (&["advanced", "system"], Page::Advanced),
            (&["updates", "system-updates"], Page::SystemUpdates),
            (&["firmware", "firmware-updates"], Page::FirmwareUpdates),
            (&["storage"], Page::Storage),
            (&["date-time", "date-and-time"], Page::DateAndTime),
            (&["about"], Page::About),
        ];
        for (names, page) in table {
            for name in *names {
                assert_eq!(place_from_cli(name), Some(Place::Page(*page)), "--screen {name}");
            }
        }
        // Case, spaces and underscores never mattered.
        assert_eq!(place_from_cli(" Night_Light "), Some(Place::Page(Page::NightLight)));
        // Every page can be named by something — except one about a single
        // thing (a network, a device): there is nothing to open it on by
        // name, so it is reached from its row.
        for page in Page::ALL.iter().filter(|p| !p.has_subject()) {
            assert!(table.iter().any(|(_, p)| p == page), "{page:?} has no --screen name");
        }
        for page in Page::ALL.iter().filter(|p| p.has_subject()) {
            assert!(!table.iter().any(|(_, p)| p == page), "{page:?} must not have a --screen name");
        }
    }

    /// A person who launched a page by a name finds it by the same name in
    /// search, so no old name stops working when its page is renamed or
    /// moves. The table is `place_from_cli`'s own, walked name by name.
    #[test]
    fn every_alias_a_page_can_be_launched_by_also_finds_it_in_search() {
        let mut names: Vec<&str> = vec![
            "network", "wifi", "wi-fi", "saved-networks", "bluetooth", "bt", "screen-sharing", "screensharing", "sharing",
            "more-sharing-settings", "displays", "monitors", "night-light", "nightlight", "keyboard-mouse", "input", "keyboard",
            "mouse", "more-keyboard-and-mouse", "gestures", "power", "battery", "idle", "keep-awake", "idle-lock", "sleep",
            "appearance", "theme", "animations", "wallpaper", "desktop", "windows", "workspaces",
            "windows-workspaces", "window-rules", "windowrules", "rules", "keybinds", "shortcuts",
            "app-shortcuts", "app-keys", "tray", "default-apps", "defaults", "applications", "session",
            "autostart", "startup", "environment", "privacy", "permissions", "setup", "set-up",
            "get-started", "advanced", "system", "updates", "system-updates", "firmware", "firmware-updates",
            "storage", "date-time", "date-and-time", "about",
        ];
        names.sort_unstable();
        for name in names {
            let Some(Place::Page(page)) = place_from_cli(name) else { panic!("{name} opens no page") };
            assert!(find(name, Page::ALL).contains(&page), "searching {name:?} does not find {page:?}");
        }
    }

    #[test]
    fn an_everyday_word_finds_its_page() {
        assert_eq!(find("lid", Page::ALL).first(), Some(&Page::SleepAndHibernate));
        // The idle steps are on More sleep settings, so the words for what
        // they do find it, and not the page above it.
        assert_eq!(find("screensaver", Page::ALL).first(), Some(&Page::MoreSleepSettings));
        assert!(!find("timeout", Page::ALL).contains(&Page::SleepAndHibernate));
        assert_eq!(find("dark mode", Page::ALL).first(), Some(&Page::Appearance));
    }

    #[test]
    fn a_title_that_starts_with_the_query_comes_before_a_word_that_does() {
        // "keyboard" starts both Keyboard and mouse's title and Keyboard
        // shortcuts'; "wifi" is only a word of Network's.
        let found = find("keyboard", Page::ALL);
        assert_eq!(found[0], Page::KeyboardAndMouse);
        assert!(found.contains(&Page::KeyboardShortcuts));
        assert_eq!(find("wifi", Page::ALL), vec![Page::Network]);
        assert!(find("", Page::ALL).is_empty(), "an empty query finds nothing");
        assert!(find("zzzz", Page::ALL).is_empty());
    }

    #[test]
    fn an_unknown_name_is_refused_rather_than_falling_back() {
        assert_eq!(place_from_cli("bogus"), None);
        assert_eq!(place_from_cli(""), None);
    }

    /// Every name Sharing answered to still opens it — More sharing
    /// settings' too, since its rows are on Sharing now (the owner's call,
    /// 2026-12-14) — and the search finds Sharing by any of them.
    #[test]
    fn every_screen_sharing_name_old_and_new_opens_the_one_sharing_page() {
        for name in ["screen-sharing", "screensharing", "sharing", "Screen_Sharing", "more-sharing-settings"] {
            assert_eq!(place_from_cli(name), Some(Place::Page(Page::Sharing)), "--screen {name}");
        }
        assert!(Page::Sharing.children().is_empty(), "nothing is under it");
        for word in ["frame rate", "picker", "screen share black"] {
            assert_eq!(find(word, Page::ALL).first(), Some(&Page::Sharing), "{word}");
        }
    }

    /// A page about one network is reached from that network's row. It has
    /// no words of its own to be found by, and nothing to be named by.
    #[test]
    fn a_page_about_one_thing_has_no_words_and_no_screen_name() {
        assert!(Page::NetworkDetails.has_subject() && Page::BluetoothDevice.has_subject());
        assert!(Page::NetworkDetails.words().is_empty() && Page::BluetoothDevice.words().is_empty());
        assert!(!Page::SavedNetworks.has_subject(), "the list of them is an ordinary sub-page");
        for page in Page::ALL.iter().filter(|p| p.has_subject()) {
            assert!(place_from_cli(page.title()).is_none(), "{page:?} opens by its title");
        }
    }

}
