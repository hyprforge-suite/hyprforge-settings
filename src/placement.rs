//! Where every input catalogue key is drawn.
//!
//! Pure, no iced. Neither of the two input pages is laid out by hand: this
//! module says which page and section each catalogue key belongs on, and
//! the pages ask it for their rows. A key the catalogue gains has no entry
//! here and lands in Advanced's Keyboard and mouse group, the long tail,
//! so a setting added to `hyprforge-input` is drawn without a code change in
//! Settings — and a key that is in no table can never be drawn nowhere.
//!
//! Advanced draws two kinds of input key among System's rows (the owner's
//! call, 2026-12-15): Focus follows the pointer in its Behaviour group,
//! beside the other focus settings, and the keys that were More keyboard and
//! mouse settings' Fine-tuning — and Keyboard model — in a group of their
//! own at its foot. They are still stored in `input.toml` and written by the
//! input module; Advanced's bar counts them with its own.
//!
//! **A key is drawn on exactly one page.** That includes the two mouse
//! rows, which move: on a computer with no touchpad Natural scrolling and
//! Swap left and right buttons are the first view's (the mouse is what is
//! being set), and on a laptop they are on the deeper page, because there
//! the first view's Natural scrolling is the touchpad's. Where a device list
//! is not known, the answer is the laptop's — see [`has_device`].
//!
//! **What is plugged in only hides rows when it was read and said so.**
//! `Pending` and `Silent` (the udev database could not be read) draw every
//! device row, as the page always has: "could not tell" is not "no
//! touchpad".

use crate::places::Page;
use crate::states::Reading;
use hyprforge_input::devices::Plugged;

/// A section of the More page, in the order the page draws them — and the
/// two places on Advanced an input key is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    Keyboard,
    Mouse,
    Touchpad,
    Touchscreen,
    /// "Drawing tablet and pen".
    TabletAndPen,
    /// Advanced's Behaviour group, beside System's own focus rows.
    Focus,
    /// Advanced's Keyboard and mouse group, at its foot: every input key
    /// placed nowhere else, one row each.
    FineTuning,
}

impl Section {
    /// The More page's sections, in order.
    pub(crate) const ALL: [Section; 5] =
        [Section::Keyboard, Section::Mouse, Section::Touchpad, Section::Touchscreen, Section::TabletAndPen];

    /// What the section's label says.
    pub(crate) fn title(self) -> &'static str {
        match self {
            Section::Keyboard => "Keyboard",
            Section::Mouse => "Mouse",
            Section::Touchpad => "Touchpad",
            Section::Touchscreen => "Touchscreen",
            Section::TabletAndPen => "Drawing tablet and pen",
            Section::Focus => "Behavior",
            Section::FineTuning => "Keyboard and mouse",
        }
    }

    /// The device that has to be plugged in for this section to be drawn.
    fn needs(self) -> Option<Device> {
        match self {
            Section::Touchpad => Some(Device::Touchpad),
            Section::Touchscreen => Some(Device::Touchscreen),
            Section::TabletAndPen => Some(Device::Tablet),
            Section::Keyboard | Section::Mouse | Section::Focus | Section::FineTuning => None,
        }
    }
}

/// A kind of device a row is only for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Device {
    Touchpad,
    Touchscreen,
    /// A drawing tablet, and the pen that goes with it.
    Tablet,
}

/// Where one key is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Place {
    pub page: Page,
    /// `None` on the first view, which has no sections.
    pub section: Option<Section>,
    /// The device that has to be there for the row to be drawn at all.
    pub needs: Option<Device>,
}

/// The first view's rows, in order. The two mouse rows are not here: they
/// move with the touchpad ([`MOUSE_PAIR`]).
const FIRST_VIEW: &[(&str, Option<Device>)] = &[
    ("input:kb_layout", None),
    ("input:sensitivity", None),
    ("input:touchpad:tap_to_click", Some(Device::Touchpad)),
    ("input:touchpad:natural_scroll", Some(Device::Touchpad)),
    ("input:touchpad:disable_while_typing", Some(Device::Touchpad)),
    ("input:touchpad:clickfinger_behavior", Some(Device::Touchpad)),
];

/// The wheel and the buttons: the first view's last two rows with no
/// touchpad, the Mouse section's last two with one.
const MOUSE_PAIR: [&str; 2] = ["input:natural_scroll", "input:left_handed"];

/// The More page's rows by section, in order.
const MORE: &[(Section, &[&str])] = &[
    (
        Section::Keyboard,
        &[
            // K2: these two are not catalogue rows. `kb_variant` is where Layout
            // variant, the other layouts and Add a layout are drawn, and
            // `kb_options` is where Switch layouts with, Caps Lock key and
            // Compose key are — each a part of one key's value, read and
            // written by `modules::kb_layouts`. They are named here so that every
            // key is drawn on exactly one page, and so that neither is
            // Advanced's raw text row.
            //
            // The other layouts are the first view's now, under Keyboard layout;
            // what is left is the first layout's variant, then what the keys do,
            // then how they repeat. Keyboard model is Advanced's.
            "input:kb_variant",
            "input:kb_options",
            "input:repeat_delay",
            "input:repeat_rate",
            "input:numlock_by_default",
        ],
    ),
    (Section::Mouse, &["input:accel_profile", "input:scroll_factor", "input:natural_scroll", "input:left_handed"]),
    (
        Section::Touchpad,
        &[
            "input:touchpad:scroll_factor",
            "input:touchpad:tap_and_drag",
            "input:touchpad:drag_lock",
            "input:touchpad:drag_3fg",
            "input:touchpad:middle_button_emulation",
        ],
    ),
    (Section::Touchscreen, &["input:touchdevice:enabled", "input:touchdevice:output"]),
    (
        Section::TabletAndPen,
        &[
            "input:tablet:output",
            "input:tablet:relative_input",
            "input:tablet:active_area_size",
            "input:tablettool:eraser_button_mode",
            "input:tablettool:pressure_range_min",
            "input:tablettool:pressure_range_max",
        ],
    ),
];

/// The input keys Advanced draws in its Behaviour group: which window gets
/// the keyboard is not a mouse setting, and its siblings are there.
const FOCUS: &[&str] = &["input:follow_mouse"];

/// Every input key Advanced draws, in catalogue order: the input module's
/// [`crate::modules::catalog_screen::Catalogued::elsewhere`]. None of them
/// is for a device, so the list does not depend on what is plugged in.
pub(crate) static ON_ADVANCED: std::sync::LazyLock<Vec<&'static str>> = std::sync::LazyLock::new(|| {
    hyprforge_input::catalog::SETTINGS
        .iter()
        .map(|s| s.key)
        .filter(|k| input_place(k, &Reading::Pending).page == Page::Advanced)
        .collect()
});

/// Whether a row that needs `needs` is drawn, given what was read.
///
/// `true` for anything not yet known: a device list that is still being
/// read, or that could not be read, never hides a row. Only an answer of
/// "no touchpad" does — and `mouse` is deliberately not asked, because
/// udev types the companion pointer of most built-in touchpads a mouse.
pub(crate) fn has_device(needs: Option<Device>, plugged: &Reading<Plugged>) -> bool {
    let (Some(device), Reading::Ready(plugged)) = (needs, plugged) else {
        return true;
    };
    match device {
        Device::Touchpad => plugged.touchpad,
        Device::Touchscreen => plugged.touchscreen,
        Device::Tablet => plugged.tablet,
    }
}

/// Whether the machine is known to have no touchpad: the one answer that
/// moves the mouse rows to the first view and drops the gestures link.
pub(crate) fn known_to_have_no_touchpad(plugged: &Reading<Plugged>) -> bool {
    matches!(plugged, Reading::Ready(p) if !p.touchpad)
}

/// Where `key` is drawn. Total: a key in no table goes to Advanced's
/// Keyboard and mouse group.
pub(crate) fn input_place(key: &str, plugged: &Reading<Plugged>) -> Place {
    if FOCUS.contains(&key) {
        return Place { page: Page::Advanced, section: Some(Section::Focus), needs: None };
    }
    if let Some((_, needs)) = FIRST_VIEW.iter().find(|(k, _)| *k == key) {
        return Place { page: Page::KeyboardAndMouse, section: None, needs: *needs };
    }
    if MOUSE_PAIR.contains(&key) && known_to_have_no_touchpad(plugged) {
        return Place { page: Page::KeyboardAndMouse, section: None, needs: None };
    }
    for (section, keys) in MORE {
        if keys.contains(&key) {
            return Place { page: Page::MoreKeyboardAndMouse, section: Some(*section), needs: section.needs() };
        }
    }
    Place { page: Page::Advanced, section: Some(Section::FineTuning), needs: None }
}

/// The keys of `page`'s `section`, in drawing order: the tables', then
/// Advanced's Keyboard and mouse group in catalogue order. Every key, drawn or not — which of
/// them are shown is [`has_device`]'s question.
pub(crate) fn input_keys(page: Page, section: Option<Section>, plugged: &Reading<Plugged>) -> Vec<&'static str> {
    let mut keys: Vec<&'static str> = Vec::new();
    match (page, section) {
        (Page::KeyboardAndMouse, None) => {
            keys.extend(FIRST_VIEW.iter().map(|(k, _)| *k));
            if known_to_have_no_touchpad(plugged) {
                keys.extend(MOUSE_PAIR);
            }
        }
        (Page::Advanced, Some(Section::FineTuning)) => {
            keys.extend(
                hyprforge_input::catalog::SETTINGS
                    .iter()
                    .map(|s| s.key)
                    .filter(|k| input_place(k, plugged).section == Some(Section::FineTuning)),
            );
        }
        (Page::Advanced, Some(Section::Focus)) => keys.extend(FOCUS),
        (Page::MoreKeyboardAndMouse, Some(section)) => {
            if let Some((_, table)) = MORE.iter().find(|(s, _)| *s == section) {
                keys.extend(table.iter().copied().filter(|k| input_place(k, plugged).section == Some(section)));
            }
        }
        _ => {}
    }
    keys
}

/// [`input_keys`] without the rows whose device is known to be absent: what
/// the page actually draws, in order.
pub(crate) fn drawn_keys(page: Page, section: Option<Section>, plugged: &Reading<Plugged>) -> Vec<&'static str> {
    input_keys(page, section, plugged)
        .into_iter()
        .filter(|key| has_device(input_place(key, plugged).needs, plugged))
        .collect()
}

/// The sections the More page draws, in order: a device's only while that
/// device is not known to be absent, and any section with no row left out.
pub(crate) fn sections_drawn(plugged: &Reading<Plugged>) -> Vec<Section> {
    Section::ALL
        .into_iter()
        .filter(|s| has_device(s.needs(), plugged))
        .filter(|s| !input_keys(Page::MoreKeyboardAndMouse, Some(*s), plugged).is_empty())
        .collect()
}

/// The catalogue key whose place on the page a row is at. Most rows are their
/// own key; the rows the keyboard section draws from one key's value
/// (`modules::kb_layouts`) are named by what they are, and sit where that key
/// does.
fn anchor(id: &str) -> &str {
    use crate::modules::kb_layouts as kb;
    // Other layouts is a row of the first view, under Keyboard layout.
    if id == kb::ROW_ADD || id == kb::ROW_NEWEST || kb::ROW_OTHER.contains(&id) {
        "input:kb_layout"
    } else if [kb::ROW_SWITCH, kb::ROW_CAPS, kb::ROW_COMPOSE].contains(&id) {
        "input:kb_options"
    } else {
        id
    }
}

/// Where on the page a revealed row is, as a fraction of the way down it:
/// its place among the rows the page draws, first row `0.0`, last `1.0`. The
/// shell scrolls to this (`iced::widget::operation::snap_to` takes a
/// relative offset) so the row is in the window: with rows of one pitch, a row
/// at index `i` of `n` is `i / (n - 1)` of the way down the content, and
/// that offset of a scroll range of `content - window` puts it
/// `i / (n - 1) * (window - pitch)` below the window's top — inside it.
/// `None` for a key the page does not draw.
pub(crate) fn reveal_fraction(page: Page, key: &str, plugged: &Reading<Plugged>) -> Option<f32> {
    let key = anchor(key);
    let drawn: Vec<&str> = match page {
        Page::KeyboardAndMouse => drawn_keys(page, None, plugged),
        _ => sections_drawn(plugged).into_iter().flat_map(|s| drawn_keys(page, Some(s), plugged)).collect(),
    };
    let at = drawn.iter().position(|k| *k == key)?;
    Some(if drawn.len() < 2 { 0.0 } else { at as f32 / (drawn.len() - 1) as f32 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyprforge_input::catalog::SETTINGS;

    fn with(touchpad: bool, touchscreen: bool, tablet: bool) -> Reading<Plugged> {
        Reading::Ready(Plugged { keyboard: true, mouse: true, touchpad, touchscreen, tablet })
    }

    /// Every state the page can be in: a laptop, a desk, the lot, and the
    /// three that say nothing.
    fn every_state() -> Vec<Reading<Plugged>> {
        vec![
            with(true, false, false),
            with(false, false, false),
            with(true, true, true),
            with(false, true, true),
            Reading::Pending,
            Reading::Silent,
        ]
    }

    /// The keys a state draws on a page, section by section, shown or not.
    fn placed_on(page: Page, plugged: &Reading<Plugged>) -> Vec<&'static str> {
        match page {
            Page::KeyboardAndMouse => input_keys(page, None, plugged),
            Page::Advanced => [Section::Focus, Section::FineTuning].iter().flat_map(|s| input_keys(page, Some(*s), plugged)).collect(),
            _ => Section::ALL.iter().flat_map(|s| input_keys(page, Some(*s), plugged)).collect(),
        }
    }

    #[test]
    fn every_input_key_is_drawn_on_exactly_one_page() {
        let pages = [Page::KeyboardAndMouse, Page::MoreKeyboardAndMouse, Page::Advanced];
        for plugged in every_state() {
            let drawn: Vec<Vec<&str>> = pages.iter().map(|p| placed_on(*p, &plugged)).collect();
            for setting in SETTINGS {
                let on: Vec<usize> = drawn.iter().map(|keys| keys.iter().filter(|k| **k == setting.key).count()).collect();
                assert_eq!(on.iter().sum::<usize>(), 1, "{} in {plugged:?}: {on:?}", setting.key);
                let place = input_place(setting.key, &plugged);
                let at = on.iter().position(|n| *n == 1).unwrap();
                assert_eq!(place.page, pages[at], "{} says where it is", setting.key);
            }
            let total: usize = drawn.iter().map(Vec::len).sum();
            assert_eq!(total, SETTINGS.len(), "nothing is drawn that the catalog lacks: {plugged:?}");
        }
    }

    /// The owner's call, 2026-12-15: which window gets the keyboard is not a
    /// mouse setting, and the long tail is Advanced's — Keyboard model with it.
    #[test]
    fn focus_follows_the_pointer_and_the_long_tail_are_advanceds_and_nothing_of_a_device_is() {
        let p = Reading::Pending;
        assert_eq!(input_place("input:follow_mouse", &p), Place { page: Page::Advanced, section: Some(Section::Focus), needs: None });
        assert_eq!(input_place("input:kb_model", &p).page, Page::Advanced);
        assert_eq!(input_place("input:kb_model", &p).section, Some(Section::FineTuning));
        for key in ON_ADVANCED.iter() {
            assert_eq!(input_place(key, &p).needs, None, "{key}: Advanced hides nothing for want of a device");
            for plugged in every_state() {
                assert_eq!(input_place(key, &plugged).page, Page::Advanced, "{key} in {plugged:?}");
            }
        }
        assert!(ON_ADVANCED.contains(&"input:follow_mouse") && ON_ADVANCED.contains(&"input:kb_rules"));
        assert!(!ON_ADVANCED.contains(&"input:accel_profile") && !ON_ADVANCED.contains(&"input:repeat_delay"));
        assert!(!sections_drawn(&p).contains(&Section::FineTuning), "the More page has no Fine-tuning now");
    }

    /// `input_place` looks a key up in the tables in order, so a key named in
    /// two of them is silently placed by the first and the second is dead
    /// text. The mouse pair is the one deliberate exception: named in the
    /// Mouse section, because that is where it is on a laptop, and moved by
    /// [`input_place`] when there is known to be no touchpad.
    #[test]
    fn a_key_is_named_in_one_table_only_and_the_mouse_pair_only_where_it_lives_on_a_laptop() {
        let mut named: Vec<&str> = FIRST_VIEW.iter().map(|(k, _)| *k).collect();
        named.extend(MORE.iter().flat_map(|(_, keys)| keys.iter().copied()));
        for (at, key) in named.iter().enumerate() {
            assert!(!named[at + 1..].contains(key), "{key} is named twice in the tables");
        }
        let mouse = MORE.iter().find(|(s, _)| *s == Section::Mouse).map(|(_, keys)| *keys).unwrap();
        for key in MOUSE_PAIR {
            assert!(mouse.contains(&key), "{key} is in the Mouse section, where a laptop draws it");
            assert!(!FIRST_VIEW.iter().any(|(k, _)| *k == key), "{key} is not in the first view's own table");
        }
    }

    /// The counts the owner reads the page by: six keys on a laptop's first
    /// view and four on a desk's; every key drawn on one page — or, for a
    /// device that is not there, on none. Never lost, never twice.
    #[test]
    fn the_first_view_holds_six_keys_on_a_laptop_and_four_on_a_desk_and_the_rest_are_on_the_other_page() {
        let total = SETTINGS.len() - ON_ADVANCED.len();
        let counts = |p: &Reading<Plugged>| {
            let first = drawn_keys(Page::KeyboardAndMouse, None, p).len();
            let more: usize =
                Section::ALL.iter().map(|s| drawn_keys(Page::MoreKeyboardAndMouse, Some(*s), p).len()).sum();
            (first, more)
        };
        // Everything plugged in, and the states that do not know: all of it is drawn.
        for plugged in [with(true, true, true), Reading::Pending, Reading::Silent] {
            let (first, more) = counts(&plugged);
            assert_eq!((first, more, first + more), (6, total - 6, total), "{plugged:?}");
        }
        // A laptop with nothing else: the touchscreen's and the tablet's rows are not drawn.
        let (first, more) = counts(&with(true, false, false));
        assert_eq!(first, 6);
        assert_eq!(more, total - 6 - 2 - 6, "less the touchscreen's two and the tablet's six");
        // A desk: four on the first view, and the touchpad's nine rows not drawn.
        let (first, more) = counts(&with(false, false, false));
        assert_eq!(first, 4);
        assert_eq!(first + more, total - 4 - 5 - 2 - 6, "less the touchpad's four and five, the touchscreen's two, the tablet's six");
    }

    #[test]
    fn a_revealed_row_is_scrolled_to_in_proportion_to_its_place_on_the_page() {
        let laptop = with(true, false, false);
        let first = |k: &str| reveal_fraction(Page::KeyboardAndMouse, k, &laptop);
        assert_eq!(first("input:kb_layout"), Some(0.0), "the top row leaves the title where it is");
        assert_eq!(first("input:touchpad:clickfinger_behavior"), Some(1.0));
        assert_eq!(first("input:repeat_rate"), None, "a key the page does not draw has no place on it");
        let more = |k: &str| reveal_fraction(Page::MoreKeyboardAndMouse, k, &laptop).unwrap();
        assert_eq!(more("input:kb_variant"), 0.0);
        assert_eq!(more("input:touchpad:middle_button_emulation"), 1.0, "a laptop's last row is the touchpad's");
        assert!(more("input:accel_profile") > 0.0 && more("input:accel_profile") < more("input:touchpad:tap_and_drag"), "in page order");
        assert_eq!(reveal_fraction(Page::MoreKeyboardAndMouse, "input:kb_rules", &laptop), None, "Advanced's");
    }

    #[test]
    fn the_layout_and_option_keys_are_the_keyboard_sections_and_never_fine_tunings_raw_rows() {
        for key in ["input:kb_variant", "input:kb_options"] {
            for plugged in every_state() {
                let place = input_place(key, &plugged);
                assert_eq!((place.page, place.section), (Page::MoreKeyboardAndMouse, Some(Section::Keyboard)), "{key}");
                assert!(!input_keys(Page::MoreKeyboardAndMouse, Some(Section::FineTuning), &plugged).contains(&key));
            }
        }
        let keyboard = input_keys(Page::MoreKeyboardAndMouse, Some(Section::Keyboard), &Reading::Pending);
        let at = |k: &str| keyboard.iter().position(|x| *x == k).unwrap();
        assert!(at("input:kb_variant") < at("input:kb_options") && at("input:kb_options") < at("input:repeat_delay"), "the design's order");
    }

    #[test]
    fn a_keyboard_row_is_scrolled_to_where_its_key_is() {
        use crate::modules::kb_layouts as kb;
        let p = with(true, false, false);
        let at = |id: &str| reveal_fraction(Page::MoreKeyboardAndMouse, id, &p).unwrap();
        // Other layouts is the first view's, under Keyboard layout, at its top.
        for id in [kb::ROW_ADD, kb::ROW_NEWEST] {
            assert_eq!(reveal_fraction(Page::KeyboardAndMouse, id, &p), Some(0.0), "{id}");
            assert_eq!(reveal_fraction(Page::MoreKeyboardAndMouse, id, &p), None, "{id}");
        }
        for id in [kb::ROW_SWITCH, kb::ROW_CAPS, kb::ROW_COMPOSE] {
            assert_eq!(at(id), at("input:kb_options"), "{id}");
        }
        assert!(at("input:kb_variant") < at(kb::ROW_CAPS) && at(kb::ROW_CAPS) < at("input:repeat_delay"));
    }

    #[test]
    fn every_key_the_tables_name_exists_in_the_catalogue() {
        let known = |k: &str| SETTINGS.iter().any(|s| s.key == k);
        for (key, _) in FIRST_VIEW {
            assert!(known(key), "{key} is in no catalog");
        }
        for key in MOUSE_PAIR {
            assert!(known(key), "{key} is in no catalog");
        }
        for (_, keys) in MORE {
            for key in *keys {
                assert!(known(key), "{key} is in no catalog");
            }
        }
    }

    #[test]
    fn a_key_the_catalogue_gains_lands_in_advanceds_keyboard_and_mouse_group() {
        let place = input_place("input:a_setting_hyprland_gains_next_year", &Reading::Pending);
        assert_eq!(place.page, Page::Advanced);
        assert_eq!(place.section, Some(Section::FineTuning));
        assert_eq!(place.needs, None, "and it is never hidden for want of a device");
    }


    #[test]
    fn no_drawn_label_is_a_config_name() {
        for setting in SETTINGS {
            for bad in [':', '_', '&'] {
                assert!(!setting.label.contains(bad), "{:?} reads as config", setting.label);
            }
        }
        for section in Section::ALL.into_iter().chain([Section::Focus, Section::FineTuning]) {
            assert!(!section.title().contains([':', '_', '&']), "{:?}", section.title());
        }
    }

    #[test]
    fn the_two_mouse_rows_move_to_the_first_view_only_when_there_is_known_to_be_no_touchpad() {
        let first = |p: &Reading<Plugged>| drawn_keys(Page::KeyboardAndMouse, None, p);
        // A desk: the wheel and the buttons are the first view's, after the speed.
        assert_eq!(
            first(&with(false, false, false)),
            ["input:kb_layout", "input:sensitivity", "input:natural_scroll", "input:left_handed"],
            "four rows and no touchpad's"
        );
        // A laptop, and every state that does not know: they are the deeper page's.
        for plugged in [with(true, false, false), Reading::Pending, Reading::Silent] {
            assert!(!first(&plugged).contains(&MOUSE_PAIR[0]), "{plugged:?}");
        }
    }

    #[test]
    fn a_device_row_is_hidden_only_by_an_answer_that_the_device_is_absent() {
        assert!(has_device(Some(Device::Touchpad), &Reading::Pending));
        assert!(has_device(Some(Device::Touchpad), &Reading::Silent));
        assert!(has_device(Some(Device::Touchpad), &with(true, false, false)));
        assert!(!has_device(Some(Device::Touchpad), &with(false, false, false)));
        // `mouse` is true on most laptops and decides nothing about a touchpad.
        let mouse_only = Reading::Ready(Plugged { mouse: true, ..Plugged::default() });
        assert!(!has_device(Some(Device::Touchpad), &mouse_only));
        assert!(has_device(None, &mouse_only), "a row for no device is always drawn");
    }
}
