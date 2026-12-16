//! The pure half of the Touchpad gestures page: how a gesture is said in
//! words, which one the page's switch stands for, the form that edits one, and
//! what two lists of them differ by.
//!
//! No iced and no I/O, so every rule here is a table in a test. The page
//! itself — the rows, the dialog and the write — is `modules::session`.
//!
//! **The switch is one gesture and no more.** "Swipe with three fingers to
//! switch workspaces" is on exactly when a gesture equal to
//! [`Gesture::default`] (three fingers, left or right, switches workspaces,
//! no modifier) exists and is enabled: the library's own default *is* the
//! everyday swipe. Every other gesture in the file is a row of its own, which
//! is why a three-finger swipe that does something else, or holds a modifier,
//! is a row and not the switch.

use super::kb_layouts::Typed;
use hyprforge_session::gestures::{self, Gesture};

/// The rows a search result or a closing dialog can outline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GestureRow {
    /// The three-finger switch.
    Switch,
    /// "Add a gesture".
    Add,
    /// The gesture at this place in the list.
    Gesture(usize),
    /// Whatever row the dialog that has just closed came from: the module
    /// knows which, and says so when the outline is drawn.
    Closed,
}

/// What the page's controls send. Every one edits the draft or the form and
/// nothing else: the bar's Apply is what writes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Edit {
    /// The three-finger switch.
    Switch(bool),
    /// A gesture's row was pressed (its place), or Add a gesture (`None`).
    Open(Option<usize>),
    Fingers(u32),
    /// A movement, by the library's name for it (`pinchin`).
    Movement(String),
    /// An action, by the library's name for it (`cursor_zoom`).
    Does(String),
    /// Typed into the action's one value. Its `Debug` is a length.
    Argument(Typed),
    /// The modifier held, as stored (`SUPER`; empty for none).
    Holding(String),
    /// The dialog's verb: Add or Done.
    Confirm,
    /// Cancel, Escape, or a press on the dim layer.
    Cancel,
    /// The dialog's Remove, at the foot's left.
    Remove,
    /// A removed gesture's Put back: the applied gesture, back in the draft
    /// where it was.
    PutBack(Gesture),
}

/// The dialog's state while it is open: a **working copy** of one gesture, so
/// that nothing the person does in it is in the page's draft until the verb.
#[derive(Clone)]
pub(crate) struct Form {
    /// Which gesture of the draft this edits; `None` is Add a gesture.
    pub(crate) editing: Option<usize>,
    /// What the dialog is titled: the gesture as it was when the card opened,
    /// not as it is being changed.
    pub(crate) title: String,
    pub(crate) gesture: Gesture,
    /// For a gesture that is already there: what it was when the card opened,
    /// which is how the card finds it again if the list is read anew under it.
    pub(crate) original: Option<Gesture>,
    /// Something has been typed in the action's value: its field stays while it is
    /// emptied, rather than vanishing under the cursor.
    pub(crate) typed: bool,
}

impl std::fmt::Debug for Form {
    /// Where it is and how much was typed — never the value: the one value an
    /// action takes is typed text, and nothing typed is printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Form")
            .field("editing", &self.editing)
            .field("argument", &format_args!("<{} chars>", self.gesture.argument.chars().count()))
            .finish_non_exhaustive()
    }
}

// --- words ------------------------------------------------------------------

/// "Four fingers": a count in words, as a person says it.
pub(crate) fn fingers_words(fingers: u32) -> String {
    const WORDS: [&str; 10] = ["One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine", "Ten"];
    match fingers {
        1 => "One finger".to_string(),
        2..=10 => format!("{} fingers", WORDS[fingers as usize - 1]),
        n => format!("{n} fingers"),
    }
}

/// What a movement is called: "Swipe up", "Pinch in". A name the library does
/// not know (a hand-written file) is shown as itself.
pub(crate) fn movement_label(direction: &str) -> String {
    let direction = direction.trim();
    gestures::DIRECTIONS
        .iter()
        .find(|(d, _)| *d == direction)
        .map_or_else(|| direction.to_string(), |(_, label)| (*label).to_string())
}

/// What an action is called: "Fullscreen the active window".
pub(crate) fn does_label(action: &str) -> String {
    let action = action.trim();
    gestures::ACTIONS
        .iter()
        .find(|(a, _, _)| *a == action)
        .map_or_else(|| action.to_string(), |(_, label, _)| (*label).to_string())
}

/// The modifiers a gesture can hold, as the dropdown offers them: the stored
/// word and what it is called. Nothing is first.
pub(crate) const HOLDING: [(&str, &str); 5] =
    [("", "Nothing"), ("SUPER", "Super"), ("ALT", "Alt"), ("CTRL", "Ctrl"), ("SHIFT", "Shift")];

/// What holding `mods` is called. A hand-written combination the dropdown does
/// not offer is shown as itself.
pub(crate) fn holding_label(mods: &str) -> String {
    let mods = mods.trim();
    HOLDING
        .iter()
        .find(|(m, _)| m.eq_ignore_ascii_case(mods))
        .map_or_else(|| mods.to_string(), |(_, label)| (*label).to_string())
}

/// "Four fingers, swipe up" — and, when a modifier is held, ", holding Super":
/// without it two gestures that differ only by that would read the same.
pub(crate) fn name(gesture: &Gesture) -> String {
    let movement = movement_label(&gesture.direction);
    let mut chars = movement.chars();
    let movement = match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect::<String>(),
        None => movement,
    };
    let mut name = format!("{}, {movement}", fingers_words(gesture.fingers));
    if !gesture.mods.trim().is_empty() {
        name.push_str(&format!(", holding {}", holding_label(&gesture.mods)));
    }
    name
}

/// What an action's one value is called in the dialog, if it takes one.
pub(crate) fn argument_label(action: &str) -> Option<&'static str> {
    match gestures::action_argument(action)? {
        "zoom_level" => Some("How far"),
        "mode" => Some("Mode"),
        "workspace_name" => Some("Workspace"),
        // A value the library gains later is shown as the library names it:
        // it is not an error to have one this page has no word for.
        other => Some(other),
    }
}

// --- the switch -------------------------------------------------------------

/// Whether `gesture` is the one the switch stands for.
pub(crate) fn is_switch(gesture: &Gesture) -> bool {
    *gesture == Gesture::default()
}

/// Whether the switch is on: the everyday swipe exists, and is enabled (which
/// is part of being equal to the default).
pub(crate) fn switch_on(list: &[Gesture]) -> bool {
    list.iter().any(is_switch)
}

/// Turns the switch on or off in `list`. Off takes every copy of it away; on
/// adds it where `applied` had it — or at the front, where the switch's own
/// gesture reads first — so that switching on and off again leaves the list
/// exactly as it was and nothing waits for Apply.
pub(crate) fn set_switch(list: &mut Vec<Gesture>, on: bool, applied: &[Gesture]) {
    if !on {
        list.retain(|g| !is_switch(g));
    } else if !switch_on(list) {
        let at = applied.iter().position(is_switch).unwrap_or(0).min(list.len());
        list.insert(at, Gesture::default());
    }
}

// --- clashes ----------------------------------------------------------------

/// Whether the person's own Hyprland config already declares a gesture that
/// `gesture` would shadow — which Hyprland refuses, taking the whole generated
/// file's chunk with it. A disabled gesture is not written and so cannot.
pub(crate) fn clashes_with_config(gesture: &Gesture, config: &[Gesture]) -> bool {
    gesture.enabled && config.iter().any(|c| c.shadow_key() == gesture.shadow_key())
}

/// Whether the person's own config declares the switch's swipe **and does what the
/// switch does with it** — so the swipe works, and is theirs.
pub(crate) fn config_sets_the_switch(config: &[Gesture]) -> bool {
    let default = Gesture::default();
    config.iter().any(|c| c.shadow_key() == default.shadow_key() && c.action.trim() == default.action)
}

/// Whether `gesture` is the same as one already in `list` besides the one at
/// `skip` — or would be shadowed by an enabled one there. Adding it again
/// would write two for Hyprland to refuse.
pub(crate) fn repeats_another(list: &[Gesture], skip: Option<usize>, gesture: &Gesture) -> bool {
    list.iter().enumerate().filter(|(i, _)| Some(*i) != skip).any(|(_, other)| {
        other == gesture || (other.enabled && gesture.enabled && other.shadow_key() == gesture.shadow_key())
    })
}

/// The first movement for `fingers` that neither the person's config nor the
/// list uses: where a new gesture starts, so the card does not open already
/// refusing its own verb.
pub(crate) fn first_free(list: &[Gesture], config: &[Gesture], fingers: u32) -> Gesture {
    for (direction, _) in gestures::DIRECTIONS {
        let candidate = Gesture { fingers, direction: (*direction).to_string(), ..Gesture::default() };
        if !clashes_with_config(&candidate, config) && !repeats_another(list, None, &candidate) {
            return candidate;
        }
    }
    Gesture { fingers, direction: gestures::DIRECTIONS[0].0.to_string(), ..Gesture::default() }
}

// --- the value an action takes ----------------------------------------------

/// Whether an action is nothing without its value, so its field is always drawn:
/// how far to zoom, which special workspace. `mode` (fullscreen, float) is an
/// option on an action that stands on its own, and its field is drawn only when
/// a value is already set or config names are shown.
///
/// This is this page's judgement and not the library's: `gestures::render_one`
/// leaves every empty argument out of the file, so by the library's data none is
/// required. What the library does tell us is the key each action reads
/// (`action_argument`), and that the live test hands Hyprland a number for
/// `zoom_level`, a name for `workspace_name` and `'maximize'` for `mode`.
pub(crate) fn needs_value(action: &str) -> bool {
    matches!(gestures::action_argument(action), Some("zoom_level" | "workspace_name"))
}

/// Whether the value typed for `gesture`'s action is a number where the action
/// takes one and it is not. Nothing typed is fine (the file leaves it out), and
/// the test is the one the file's writer uses: what it would write bare.
pub(crate) fn bad_number(gesture: &Gesture) -> bool {
    let value = gesture.argument.trim();
    gestures::action_argument(&gesture.action) == Some("zoom_level")
        && !value.is_empty()
        && hyprforge_core::lua::lua_scalar(value) != value
}

/// How far a pinch can zoom, as the dialog offers it: stored as Hyprland's
/// number, shown as "2×". A hand-written value besides these is shown as
/// itself, and kept.
pub(crate) const ZOOMS: &[&str] = &["1.5", "2", "3", "4"];
/// Where a zoom starts.
pub(crate) const DEFAULT_ZOOM: &str = "2";

/// `2` → "2×".
pub(crate) fn zoom_label(value: &str) -> String {
    format!("{}×", value.trim())
}

// --- what is waiting ---------------------------------------------------------

/// How the draft stands against what is applied, row by row, for the page's
/// waiting dots — the list itself keeps no record of where a row came from.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Waiting {
    /// One per draft gesture: added or changed since Apply.
    pub(crate) rows: Vec<bool>,
    /// Applied gestures the draft no longer has, in applied order. The page
    /// keeps them in view, marked, until Apply — so Discard visibly brings
    /// them back.
    pub(crate) removed: Vec<Gesture>,
}

/// Pairs the draft with `applied`. An exact match is unchanged. Of what is
/// left, an applied gesture the person **removed** (`removed`, as the page's
/// Remove recorded it) is shown as removed; any other is paired, in order,
/// with a draft gesture that has no match — the same gesture edited — and
/// only one left over with nothing to pair is removed. Every draft gesture
/// without an exact match is added or changed.
///
/// The record is needed because the lists alone cannot tell "removed one and
/// added another" from "edited one": both are one gone and one arrived. The
/// switch's gesture is never shown removed — the switch says that itself.
pub(crate) fn waiting(applied: &[Gesture], draft: &[Gesture], removed: &[Gesture]) -> Waiting {
    let mut left: Vec<Option<&Gesture>> = applied.iter().map(Some).collect();
    let mut rows = vec![true; draft.len()];
    for (i, g) in draft.iter().enumerate() {
        if let Some(slot) = left.iter_mut().find(|a| a.is_some_and(|a| a == g)) {
            *slot = None;
            rows[i] = false;
        }
    }
    let mut unpaired = rows.iter().filter(|new| **new).count();
    let mut gone = Vec::new();
    for a in left.into_iter().flatten() {
        if !removed.contains(a) && unpaired > 0 {
            unpaired -= 1;
        } else if !is_switch(a) {
            gone.push(a.clone());
        }
    }
    Waiting { rows, removed: gone }
}

// --- the dialog's own rules -------------------------------------------------

impl Form {
    /// The card for adding one: four fingers, on the first movement that is free.
    pub(crate) fn adding(list: &[Gesture], config: &[Gesture]) -> Form {
        Form { editing: None, title: "Add a gesture".to_string(), gesture: first_free(list, config, 4), original: None, typed: false }
    }

    /// The card for the gesture at `at`, titled with it.
    pub(crate) fn editing(list: &[Gesture], at: usize) -> Option<Form> {
        let gesture = list.get(at)?.clone();
        Some(Form { editing: Some(at), title: name(&gesture), typed: !gesture.argument.trim().is_empty(), original: Some(gesture.clone()), gesture })
    }

    /// Whether the card draws the action's value: when the action needs one, or
    /// one has been set, or config names are shown.
    pub(crate) fn shows_value(&self, names: bool) -> bool {
        gestures::action_argument(&self.gesture.action).is_some()
            && (needs_value(&self.gesture.action) || self.typed || !self.gesture.argument.trim().is_empty() || names)
    }

    /// The verb: "Add", or "Done" for a gesture that is already there. Not
    /// "Save": the dialog stages its change for the bar's Apply, and nothing
    /// is saved until then.
    pub(crate) fn verb(&self) -> &'static str {
        if self.editing.is_some() {
            "Done"
        } else {
            "Add"
        }
    }

    /// One edit of the card's fields. Not Confirm, Cancel or Remove: those
    /// are the page's, because they reach the draft.
    pub(crate) fn change(&mut self, edit: &Edit) {
        match edit {
            Edit::Fingers(n) => self.gesture.fingers = *n,
            Edit::Movement(direction) => self.gesture.direction = direction.clone(),
            Edit::Does(action) => {
                // The value belongs to the action it was typed for: carried to
                // another that takes a different one, it would be written as a
                // setting that action never reads (or ignores). The same kind
                // keeps what was typed.
                if gestures::action_argument(&self.gesture.action) != gestures::action_argument(action) {
                    self.gesture.argument.clear();
                    self.typed = false;
                }
                self.gesture.action = action.clone();
                // Zoom is chosen from a list, not typed, so it starts on one of
                // its places rather than on nothing.
                if gestures::action_argument(action) == Some("zoom_level") && self.gesture.argument.trim().is_empty() {
                    self.gesture.argument = DEFAULT_ZOOM.to_string();
                }
            }
            Edit::Argument(Typed(text)) => {
                self.typed |= !text.is_empty();
                self.gesture.argument = text.clone();
            }
            Edit::Holding(mods) => self.gesture.mods = mods.clone(),
            Edit::Switch(_) | Edit::Open(_) | Edit::Confirm | Edit::Cancel | Edit::Remove | Edit::PutBack(_) => {}
        }
    }
}

/// Why the verb cannot be pressed, if it cannot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Hyprland would refuse it: the person's own config has it.
    Config,
    /// The list already has it.
    Repeat,
    /// The value typed for an action that takes a number is not one.
    Number,
}

/// Whether `form`'s gesture can be put in `list`.
pub(crate) fn refusal(form: &Form, list: &[Gesture], config: &[Gesture]) -> Option<Refusal> {
    if clashes_with_config(&form.gesture, config) {
        Some(Refusal::Config)
    } else if repeats_another(list, form.editing, &form.gesture) {
        Some(Refusal::Repeat)
    } else if bad_number(&form.gesture) {
        Some(Refusal::Number)
    } else {
        None
    }
}

// --- counting and carrying --------------------------------------------------

/// How many changes the bar says, counted the way the page dots them: each
/// added or changed gesture, each removed one, and the switch turned off
/// (which has no row in the list). An edit is one change; a removal and an
/// addition are two, as they are two rows.
pub(crate) fn changes(applied: &[Gesture], draft: &[Gesture], removed: &[Gesture]) -> usize {
    let w = waiting(applied, draft, removed);
    let switch_off = usize::from(switch_on(applied) && !switch_on(draft));
    w.rows.iter().filter(|new| **new).count() + w.removed.len() + switch_off
}

/// Lays what the person changed, `old` → `draft`, over `new`, which something
/// else has since written: what the draft removed goes from `new`, what it
/// added is put there. So an outside write survives the page's next Apply and
/// so does every change waiting.
pub(crate) fn replay(old: &[Gesture], draft: &[Gesture], new: &mut Vec<Gesture>) {
    for gone in old.iter().filter(|g| !draft.contains(g)) {
        if let Some(at) = new.iter().position(|n| n == gone) {
            new.remove(at);
        }
    }
    for added in draft.iter().filter(|g| !old.contains(g)) {
        if !new.contains(added) {
            new.push(added.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(fingers: u32, direction: &str, action: &str) -> Gesture {
        Gesture { fingers, direction: direction.into(), action: action.into(), ..Gesture::default() }
    }

    #[test]
    fn a_gesture_is_said_as_its_fingers_and_its_movement() {
        assert_eq!(name(&g(4, "up", "fullscreen")), "Four fingers, swipe up");
        assert_eq!(name(&g(4, "pinchin", "cursor_zoom")), "Four fingers, pinch in");
        assert_eq!(name(&g(3, "swipe", "workspace")), "Three fingers, any swipe");
        assert_eq!(name(&g(2, "horizontal", "workspace")), "Two fingers, swipe left or right");
        assert_eq!(name(&g(12, "up", "workspace")), "12 fingers, swipe up");
    }

    #[test]
    fn a_held_modifier_tells_two_gestures_apart_and_nothing_held_says_nothing() {
        let mut held = g(3, "up", "workspace");
        held.mods = "SUPER".into();
        assert_eq!(name(&held), "Three fingers, swipe up, holding Super");
        assert_eq!(name(&g(3, "up", "workspace")), "Three fingers, swipe up");
        held.mods = "SUPER_ALT".into();
        assert_eq!(name(&held), "Three fingers, swipe up, holding SUPER_ALT", "a hand-written combination is shown as itself");
    }

    #[test]
    fn words_the_library_does_not_know_are_shown_as_themselves() {
        assert_eq!(movement_label("sideways"), "sideways");
        assert_eq!(does_label("teleport"), "teleport");
    }

    #[test]
    fn the_switch_is_on_exactly_when_the_default_gesture_is_there_and_enabled() {
        assert!(!switch_on(&[]));
        assert!(switch_on(&[Gesture::default()]));
        assert!(!switch_on(&[Gesture { enabled: false, ..Gesture::default() }]));
        assert!(!switch_on(&[Gesture { mods: "SUPER".into(), ..Gesture::default() }]), "holding a modifier is a gesture of its own");
        assert!(!switch_on(&[g(3, "horizontal", "move")]), "doing something else is a gesture of its own");
    }

    #[test]
    fn switching_on_and_off_again_leaves_the_list_as_it_was_wherever_the_gesture_sat() {
        let other = g(4, "up", "fullscreen");
        for applied in [vec![], vec![other.clone()], vec![Gesture::default(), other.clone()], vec![other.clone(), Gesture::default()]] {
            let mut list = applied.clone();
            let on = switch_on(&list);
            set_switch(&mut list, !on, &applied);
            set_switch(&mut list, on, &applied);
            assert_eq!(list, applied);
        }
    }

    #[test]
    fn a_new_gesture_starts_on_a_movement_nothing_else_uses() {
        let list = [g(4, "swipe", "workspace")];
        let config = [g(4, "horizontal", "workspace")];
        let start = first_free(&list, &config, 4);
        assert_eq!(start.fingers, 4);
        assert_eq!(start.direction, "vertical", "any swipe is in the list, left or right is in the config");
        assert!(!clashes_with_config(&start, &config) && !repeats_another(&list, None, &start));
    }

    #[test]
    fn the_same_fingers_movement_and_modifier_is_a_repeat_whatever_it_does() {
        let list = [g(4, "up", "fullscreen")];
        assert!(repeats_another(&list, None, &g(4, "up", "close")));
        assert!(!repeats_another(&list, None, &g(4, "down", "fullscreen")));
        assert!(!repeats_another(&list, Some(0), &g(4, "up", "close")), "a gesture is not a repeat of itself");
        let off = [Gesture { enabled: false, ..g(4, "up", "fullscreen") }];
        assert!(!repeats_another(&off, None, &g(4, "up", "close")), "a switched-off one is not written, so cannot shadow");
        assert!(repeats_another(&off, None, &Gesture { enabled: false, ..g(4, "up", "fullscreen") }), "but the very same one is not added twice");
    }

    #[test]
    fn a_gesture_switched_off_cannot_clash_with_your_config_because_it_is_never_written() {
        let config = [g(4, "up", "workspace")];
        assert!(clashes_with_config(&g(4, "up", "fullscreen"), &config));
        assert!(!clashes_with_config(&Gesture { enabled: false, ..g(4, "up", "fullscreen") }, &config));
        assert!(!clashes_with_config(&g(4, "down", "fullscreen"), &config));
        let held = Gesture { mods: "SUPER".into(), ..g(4, "up", "fullscreen") };
        assert!(!clashes_with_config(&held, &config), "holding a modifier is another gesture to Hyprland");
    }

    #[test]
    fn the_bar_counts_an_edit_an_addition_and_a_removal_as_one_each() {
        let a = g(4, "up", "fullscreen");
        let b = g(4, "down", "close");
        assert_eq!(changes(&[a.clone(), b.clone()], &[a.clone(), b.clone()], &[]), 0);
        assert_eq!(changes(std::slice::from_ref(&a), &[a.clone(), b.clone()], &[]), 1);
        assert_eq!(changes(&[a.clone(), b.clone()], std::slice::from_ref(&b), &[]), 1, "a removal from the front is one change");
        assert_eq!(changes(std::slice::from_ref(&a), &[g(5, "up", "fullscreen")], &[]), 1, "an edit is one gone and one arrived");
        assert_eq!(changes(&[a.clone(), b.clone()], &[b.clone(), a.clone()], &[]), 0, "the same gestures in another order are not a change");
        // Removed by Remove, and another added: two rows, two changes.
        assert_eq!(changes(std::slice::from_ref(&a), std::slice::from_ref(&b), std::slice::from_ref(&a)), 2);
    }

    #[test]
    fn what_the_draft_changed_is_laid_over_what_someone_else_wrote() {
        let (a, b, c) = (g(4, "up", "fullscreen"), g(4, "down", "close"), g(5, "left", "move"));
        let mut new = vec![a.clone(), c.clone()];
        // The draft removed `a` and added `b`; the file gained `c` meanwhile.
        replay(&[a], std::slice::from_ref(&b), &mut new);
        assert_eq!(new, vec![c, b]);
    }

    #[test]
    fn choosing_another_action_drops_a_value_typed_for_the_first() {
        let mut form = Form::adding(&[], &[]);
        form.change(&Edit::Does("cursor_zoom".into()));
        form.change(&Edit::Argument(Typed("2".into())));
        form.change(&Edit::Does("cursor_zoom".into()));
        assert_eq!(form.gesture.argument, "2", "the same action keeps it");
        form.change(&Edit::Does("fullscreen".into()));
        assert_eq!(form.gesture.argument, "", "a different value is not the one typed for zoom");
    }

    #[test]
    fn a_value_is_drawn_when_the_action_needs_one_or_one_is_set_and_never_for_an_optional_empty_one() {
        let mut form = Form::adding(&[], &[]);
        form.change(&Edit::Does("cursor_zoom".into()));
        assert!(form.shows_value(false), "zoom is nothing without its amount");
        form.change(&Edit::Does("special".into()));
        assert!(form.shows_value(false), "and so is a special workspace without its name");
        form.change(&Edit::Does("fullscreen".into()));
        assert!(!form.shows_value(false), "an optional value that is empty is not drawn");
        assert!(form.shows_value(true), "unless config names are shown");
        form.change(&Edit::Argument(Typed("m".into())));
        form.change(&Edit::Argument(Typed(String::new())));
        assert!(form.shows_value(false), "and a field being emptied does not vanish under the cursor");
        form.change(&Edit::Does("close".into()));
        assert!(!form.shows_value(true), "an action with no value has no field at all");
        let set = Form::editing(&[Gesture { argument: "maximize".into(), ..g(4, "up", "fullscreen") }], 0).unwrap();
        assert!(set.shows_value(false), "one that is already set is shown");
    }

    #[test]
    fn a_zoom_that_is_not_a_number_is_refused_and_a_name_is_not_checked() {
        let zoom = |v: &str| Gesture { argument: v.into(), ..g(4, "pinchin", "cursor_zoom") };
        for good in ["", "2", " 1.5 ", "-1"] {
            assert!(!bad_number(&zoom(good)), "{good:?}");
        }
        for bad in ["abc", "inf", "+5", "2x", "NaN"] {
            assert!(bad_number(&zoom(bad)), "{bad:?}");
        }
        let name = Gesture { argument: "abc".into(), ..g(4, "up", "special") };
        assert!(!bad_number(&name), "a workspace name may be anything");
        let mut form = Form::adding(&[], &[]);
        form.change(&Edit::Does("cursor_zoom".into()));
        form.change(&Edit::Argument(Typed("abc".into())));
        assert_eq!(refusal(&form, &[], &[]), Some(Refusal::Number));
    }

    #[test]
    fn the_config_sets_the_switch_only_with_the_same_swipe_and_the_same_action() {
        assert!(config_sets_the_switch(&[g(3, "horizontal", "workspace")]));
        assert!(!config_sets_the_switch(&[g(3, "horizontal", "move")]), "the swipe is theirs, doing something else");
        assert!(!config_sets_the_switch(&[g(3, "vertical", "workspace")]));
        assert!(!config_sets_the_switch(&[Gesture { mods: "SUPER".into(), ..g(3, "horizontal", "workspace") }]));
    }

    #[test]
    fn the_form_prints_how_much_was_typed_and_never_what() {
        let mut form = Form::adding(&[], &[]);
        form.change(&Edit::Does("special".into()));
        form.change(&Edit::Argument(Typed("hunter2".into())));
        let shown = format!("{form:?} {:?}", Edit::Argument(Typed("hunter2".into())));
        assert!(!shown.contains("hunter") && shown.contains("<7 chars>"), "{shown}");
    }
}
