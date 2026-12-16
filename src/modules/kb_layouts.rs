//! The keyboard rows that are not one catalogue key each: the layouts, and
//! three of the XKB options.
//!
//! `input:kb_layout` and `input:kb_variant` are two comma lists that XKB
//! reads **by position** — `us,de` with `,nodeadkeys` is `us` plain and `de`
//! with `nodeadkeys` — so a layout cannot be added or taken out of one
//! without the other, and both pages that draw them read the same pair
//! ([`Layouts`]). `input:kb_options` is one comma list holding many
//! unrelated options; the three rows here each own **one kind** of them
//! ([`KbGroup`]) and every other part of the string is somebody else's:
//! a change to one row writes that row's option and leaves the rest as it
//! was, in order, including the parts none of the rows can name.
//!
//! This file is pure, apart from [`Edit`]'s handler at its foot, which is
//! the one place the staged draft is touched: the page draws, the rows send
//! an [`Edit`], and nothing is written until the bar's Apply.
//!
//! **Reading is never rewriting.** A pair of lists that do not line up (a
//! hand-written `us,de` with `dvorak`) is shown as XKB would read it, and
//! stays as it is until the person changes the layouts — the rows that edit
//! the lists are the only ones that write them, and what they write is
//! aligned. Likewise an option no row models is kept byte for byte.

use super::catalog_screen::{CatalogScreen, Catalogued};
use hyprforge_core::hlconfig::Value;
use hyprforge_input::xkb::{Catalogue, Entry};

/// XKB has four groups: a fifth layout cannot be switched to.
pub(crate) const MOST_LAYOUTS: usize = 4;
pub(crate) const LAYOUT: &str = "input:kb_layout";
pub(crate) const VARIANT: &str = "input:kb_variant";
pub(crate) const OPTIONS: &str = "input:kb_options";

// The ids a search result or a closing dialog outlines. They share the
// `Highlight(&'static str)` of the catalogue keys and cannot be one: none
// has a colon-separated config name, and `placement::anchor` says where each
// is on the page.
/// "Other layouts", the row with Add a layout.
pub(crate) const ROW_ADD: &str = "kb-add-a-layout";
/// The layout the picker added last.
pub(crate) const ROW_NEWEST: &str = "kb-newest-layout";
/// The other layouts' own rows, by their place after the first.
pub(crate) const ROW_OTHER: [&str; 8] =
    ["kb-layout-1", "kb-layout-2", "kb-layout-3", "kb-layout-4", "kb-layout-5", "kb-layout-6", "kb-layout-7", "kb-layout-8"];
pub(crate) const ROW_SWITCH: &str = "kb-switch";
pub(crate) const ROW_CAPS: &str = "kb-caps";
pub(crate) const ROW_COMPOSE: &str = "kb-compose";

/// The picker's search field, so that opening the card can ask it for focus.
pub(crate) static SEARCH_ID: std::sync::LazyLock<iced::widget::Id> =
    std::sync::LazyLock::new(|| iced::widget::Id::new("keyboard-add-a-layout-search"));

/// Words typed into the picker's search field. Its `Debug` is a length and
/// nothing else: a message carrying it is logged and printed by the shell,
/// and what a person types is not for a log.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Typed(pub(crate) String);

impl std::fmt::Debug for Typed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "<{} chars>", self.0.chars().count())
    }
}

// --- the two lists --------------------------------------------------------

/// The layouts in use, each with its variant (`""` for the default one):
/// `kb_layout` and `kb_variant` read together, the way XKB reads them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Layouts {
    pub(crate) list: Vec<(String, String)>,
}

impl Layouts {
    /// The two lists as XKB pairs them: the variant in a slot belongs to the
    /// layout in the same slot. A variant list that is shorter is padded with
    /// the default; one that is longer has variants for layouts that do not
    /// exist, and they are not shown (XKB ignores them too). A slot with no
    /// layout name has nothing to show and is left out with its variant.
    pub(crate) fn parse(layout: &str, variant: &str) -> Layouts {
        let mut variants = variant.split(',').map(str::trim);
        let list = layout
            .split(',')
            .map(str::trim)
            .map(|layout| (layout, variants.next().unwrap_or("")))
            .filter(|(layout, _)| !layout.is_empty())
            .map(|(layout, variant)| (layout.to_string(), variant.to_string()))
            .collect();
        Layouts { list }
    }

    /// `(kb_layout, kb_variant)`, aligned. When no layout has a variant the
    /// variant list is empty and not a row of bare commas: both mean the same
    /// to XKB and the empty one is what a person would have typed.
    pub(crate) fn join(&self) -> (String, String) {
        let layout = self.list.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>().join(",");
        let variant = if self.list.iter().all(|(_, v)| v.is_empty()) {
            String::new()
        } else {
            self.list.iter().map(|(_, v)| v.as_str()).collect::<Vec<_>>().join(",")
        };
        (layout, variant)
    }

    /// The first layout's code: the one that is in effect until a switch.
    pub(crate) fn first(&self) -> Option<&(String, String)> {
        self.list.first()
    }

    /// The layouts after the first.
    pub(crate) fn others(&self) -> &[(String, String)] {
        self.list.get(1..).unwrap_or(&[])
    }

    /// Whether this very layout with this very variant is in use.
    pub(crate) fn uses_pair(&self, layout: &str, variant: &str) -> bool {
        self.list.iter().any(|(l, v)| l == layout && v == variant)
    }

    /// Whether another layout can still be added: XKB has four groups.
    pub(crate) fn has_room(&self) -> bool {
        self.list.len() < MOST_LAYOUTS
    }

    /// The first layout becomes `code`. Its variant goes with the old layout
    /// unless `keep_variant`: a variant belongs to one layout, and `de` with
    /// `colemak` is a combination XKB has no file for.
    ///
    /// If that makes the first slot the same layout-and-variant as another
    /// one, the two **swap**: choosing English first when English is second
    /// is putting it first, not listing it twice.
    pub(crate) fn set_first(&mut self, code: &str, keep_variant: bool) {
        let old = self.list.first().cloned();
        match self.list.first_mut() {
            Some((layout, variant)) => {
                *layout = code.to_string();
                if !keep_variant {
                    variant.clear();
                }
            }
            None => self.list.push((code.to_string(), String::new())),
        }
        if let Some(old) = old {
            let new = self.list[0].clone();
            if let Some(at) = self.list.iter().skip(1).position(|p| *p == new) {
                self.list[at + 1] = old;
            }
        }
    }

    /// The first layout's variant.
    pub(crate) fn set_first_variant(&mut self, variant: &str) {
        if let Some((_, v)) = self.list.first_mut() {
            *v = variant.to_string();
        }
    }

    /// A layout after the others.
    pub(crate) fn add(&mut self, layout: &str, variant: &str) {
        self.list.push((layout.to_string(), variant.to_string()));
    }

    /// A layout and its variant, together. Nothing for a slot that is not
    /// there.
    pub(crate) fn remove(&mut self, at: usize) {
        if at < self.list.len() {
            self.list.remove(at);
        }
    }
}

// --- the options ----------------------------------------------------------

/// A kind of XKB option one row owns. Which option codes belong to which is
/// the whole of what these rows know about the string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KbGroup {
    /// "Switch layouts with": every `grp:` option.
    Switch,
    /// "Caps Lock key": every `caps:` option, and the two `ctrl:` options
    /// that are about the Caps Lock key (`ctrl:nocaps`, `ctrl:swapcaps`).
    Caps,
    /// "Compose key": every `compose:` option.
    Compose,
}

impl KbGroup {
    pub(crate) const ALL: [KbGroup; 3] = [KbGroup::Switch, KbGroup::Caps, KbGroup::Compose];

    /// Whether the option `code` is this row's. `grp_led:` is another kind
    /// (which lamp shows the layout) and is not.
    pub(crate) fn owns(self, code: &str) -> bool {
        match self {
            KbGroup::Switch => code.starts_with("grp:"),
            KbGroup::Caps => code.starts_with("caps:") || matches!(code, "ctrl:nocaps" | "ctrl:swapcaps"),
            KbGroup::Compose => code.starts_with("compose:"),
        }
    }
}

/// What a group's row finds in the string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Current {
    /// No option of this kind is set.
    Nothing,
    /// Exactly one (the same code twice is still one).
    One(String),
    /// More than one different option of this kind: only a hand-written
    /// string has this, and the row shows all of them rather than one.
    Several(Vec<String>),
}

/// `kb_options` as a list of options, in the order written.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct KbOptions {
    parts: Vec<String>,
}

impl KbOptions {
    pub(crate) fn parse(text: &str) -> KbOptions {
        KbOptions { parts: text.split(',').map(str::trim).filter(|p| !p.is_empty()).map(str::to_string).collect() }
    }

    pub(crate) fn join(&self) -> String {
        self.parts.join(",")
    }

    /// What `group`'s row shows.
    pub(crate) fn get(&self, group: KbGroup) -> Current {
        let mut found: Vec<String> = Vec::new();
        for part in self.parts.iter().filter(|p| group.owns(p)) {
            if !found.contains(part) {
                found.push(part.clone());
            }
        }
        match found.len() {
            0 => Current::Nothing,
            1 => Current::One(found.remove(0)),
            _ => Current::Several(found),
        }
    }

    /// `group`'s option becomes `code` (`None`: no option of its kind), and
    /// **nothing else moves**. The new option takes the place the first of the
    /// old ones had, so a string reads the way it did.
    pub(crate) fn set(&mut self, group: KbGroup, code: Option<&str>) {
        let at = self.parts.iter().position(|p| group.owns(p));
        self.parts.retain(|p| !group.owns(p));
        if let Some(code) = code {
            match at {
                Some(at) => self.parts.insert(at, code.to_string()),
                None => self.parts.push(code.to_string()),
            }
        }
    }

    /// The parts none of the three rows models — `terminate:ctrl_alt_bksp`,
    /// `lv3:ralt_switch` — in order. They are in the string and stay there.
    pub(crate) fn remainder(&self) -> Vec<&str> {
        self.parts.iter().filter(|p| !KbGroup::ALL.iter().any(|g| g.owns(p))).map(String::as_str).collect()
    }
}

/// What a dropdown entry does when chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    /// No option of this row's kind.
    Unset,
    /// This option and no other of its kind.
    Code(String),
    /// What is stored, left exactly as it is: the entry a hand-written value
    /// is shown as. Choosing it again changes nothing.
    Keep,
}

/// One entry of an option row's dropdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KbChoice {
    pub(crate) pick: Pick,
    pub(crate) label: String,
}

impl std::fmt::Display for KbChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

/// The words each row offers. `None` is "no option of this kind". The design
/// names these and no others; a stored value outside them is shown as itself.
///
/// "None" on Switch layouts with is not in the design (its row lists four
/// keys): without it a switch key once chosen could not be taken away, and a
/// row that is one-way is the defect `the_default_variant_is_selectable`
/// guards against on the variant row.
const SWITCH: &[(Option<&str>, &str)] = &[
    (None, "None"),
    (Some("grp:win_space_toggle"), "Super + Space"),
    (Some("grp:alt_shift_toggle"), "Alt + Shift"),
    (Some("grp:ctrl_shift_toggle"), "Ctrl + Shift"),
    (Some("grp:caps_toggle"), "Caps Lock"),
];
const CAPS: &[(Option<&str>, &str)] = &[
    (None, "Caps Lock"),
    (Some("ctrl:nocaps"), "Another Ctrl"),
    (Some("caps:escape"), "Another Escape"),
    (Some("caps:none"), "Nothing"),
];
const COMPOSE: &[(Option<&str>, &str)] = &[
    (None, "None"),
    (Some("compose:ralt"), "Right Alt"),
    (Some("compose:menu"), "Menu key"),
    (Some("compose:rctrl"), "Right Ctrl"),
];

fn table(group: KbGroup) -> &'static [(Option<&'static str>, &'static str)] {
    match group {
        KbGroup::Switch => SWITCH,
        KbGroup::Caps => CAPS,
        KbGroup::Compose => COMPOSE,
    }
}

/// Every option code a row can offer, for the test that holds them against
/// the machine's own list.
#[cfg(test)]
pub(crate) fn offered_codes(group: KbGroup) -> Vec<&'static str> {
    table(group).iter().filter_map(|(code, _)| *code).collect()
}

/// The words for an option's own description from the rules file: "Win+Space"
/// is "Super + Space" to anyone who has never seen a Windows key, and the
/// plus signs get room.
pub(crate) fn plain_description(description: &str) -> String {
    description
        .split('+')
        .map(|part| part.split_whitespace().map(|w| if w == "Win" { "Super" } else { w }).collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join(" + ")
}

/// What an option is called: the design's word when it is one of the four,
/// otherwise the rules file's own description, otherwise the option itself —
/// the last resort for something this machine's list does not know.
pub(crate) fn option_words(group: KbGroup, code: &str, options: &[Entry]) -> String {
    if let Some((_, label)) = table(group).iter().find(|(c, _)| *c == Some(code)) {
        return (*label).to_string();
    }
    match options.iter().find(|e| e.code == code) {
        Some(entry) => plain_description(&entry.description),
        None => code.to_string(),
    }
}

/// The entries `group`'s dropdown offers, and which one is chosen.
///
/// An option is offered **only if this machine's rules file lists it**: a
/// code XKB has no file for is accepted silently and does nothing, which
/// looks like the setting failing to save. What is stored and not on the
/// list is added as itself at the top, so the dropdown never shows a blank
/// where the string holds something — and choosing it changes nothing.
pub(crate) fn choices(group: KbGroup, current: &Current, options: &[Entry]) -> (Vec<KbChoice>, KbChoice) {
    let mut offered: Vec<KbChoice> = table(group)
        .iter()
        .filter(|(code, _)| code.is_none_or(|c| options.iter().any(|e| e.code == c)))
        .map(|(code, label)| KbChoice {
            pick: code.map_or(Pick::Unset, |c| Pick::Code(c.to_string())),
            label: (*label).to_string(),
        })
        .collect();
    let chosen = match current {
        Current::Nothing => offered.iter().find(|c| c.pick == Pick::Unset).cloned(),
        Current::One(code) => offered.iter().find(|c| c.pick == Pick::Code(code.clone())).cloned(),
        Current::Several(_) => None,
    };
    let chosen = chosen.unwrap_or_else(|| {
        let label = match current {
            Current::Nothing => table(group).first().map_or_else(String::new, |(_, l)| (*l).to_string()),
            Current::One(code) => option_words(group, code, options),
            Current::Several(codes) => codes.iter().map(|c| option_words(group, c, options)).collect::<Vec<_>>().join(" or "),
        };
        let own = KbChoice { pick: Pick::Keep, label };
        offered.insert(0, own.clone());
        own
    });
    (offered, chosen)
}

/// "Also German, switch with Super + Space": the first page's line under
/// Keyboard layout once there is more than one layout. `others` are the
/// other layouts by name; `switch` is how they are switched, if it is known.
/// The other layouts and how to switch, for the first view's Other layouts
/// row: "German, switch with Super + Space". `None` with no other layout.
/// (Keyboard layout's own hint said "Also German…" until Other layouts
/// became the row under it.)
pub(crate) fn others_phrase(others: &[String], switch: Option<&str>) -> Option<String> {
    let names = names_phrase(others)?;
    Some(match switch {
        Some(keys) => format!("{names}, switch with {keys}"),
        None => names,
    })
}

/// "German", "German and French", "German, French and Greek".
fn names_phrase(names: &[String]) -> Option<String> {
    match names {
        [] => None,
        [one] => Some(one.clone()),
        [init @ .., last] => Some(format!("{} and {last}", init.join(", "))),
    }
}

// --- the picker -----------------------------------------------------------

/// One entry of the Add a layout list: a layout, or one variant of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LayoutChoice {
    pub(crate) layout: String,
    pub(crate) variant: String,
    /// The layout's name: "German".
    pub(crate) name: String,
    /// "Standard" for the layout itself, the variant's own words ("Neo 2")
    /// for a variant.
    pub(crate) hint: String,
    /// What a search can match besides the name: the variant's whole
    /// description ("German (Neo 2)").
    searchable: String,
}

/// The variant's own words: what is in the brackets of its description.
/// `German (Neo 2)` is "Neo 2"; `English (Colemak)` — under English (US), a
/// name that is not a prefix of it — is "Colemak"; brackets inside the
/// brackets stay. A description with no brackets is its own words.
pub(crate) fn variant_words(description: &str) -> String {
    description
        .strip_suffix(')')
        .and_then(|d| d.split_once(" ("))
        .map_or_else(|| description.to_string(), |(_, inner)| inner.trim().to_string())
}

/// Every layout the machine's rules file lists, each followed by its
/// variants as choices of their own — except the layouts already in use.
pub(crate) fn picker_entries(xkb: &Catalogue, in_use: &Layouts) -> Vec<LayoutChoice> {
    let mut out = Vec::new();
    for layout in xkb.layouts.iter() {
        let variants = xkb.variants.iter().filter(|(l, _)| *l == layout.code).map(|(_, v)| Some(v));
        for variant in std::iter::once(None).chain(variants) {
            let code = variant.map_or("", |v| v.code.as_str());
            // Only the exact pair already in use is left out: English and
            // English (intl.), or German and German (Neo 2), can be used together.
            if in_use.uses_pair(&layout.code, code) {
                continue;
            }
            out.push(LayoutChoice {
                layout: layout.code.clone(),
                variant: code.to_string(),
                name: layout.description.clone(),
                hint: variant.map_or_else(|| "Standard".to_string(), |v| variant_words(&v.description)),
                searchable: variant.map_or_else(|| layout.description.clone(), |v| format!("{} {}", layout.description, v.description)),
            });
        }
    }
    out
}

/// The entries a search leaves: those whose layout or variant name holds
/// every word typed, in any case. Nothing typed leaves them all.
pub(crate) fn matching<'a>(entries: &'a [LayoutChoice], query: &str) -> Vec<&'a LayoutChoice> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    entries
        .iter()
        .filter(|e| {
            let hay = e.searchable.to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .collect()
}

/// What the three layout keys' draft held when the Other layouts dialog
/// opened: its Cancel puts exactly this back, so a layout added and one
/// removed in it, and the switch key that came with them, are all undone.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LayoutsSnapshot(Vec<(&'static str, Option<hyprforge_core::hlconfig::Value>)>);

/// The Add a layout dialog's state. Its `Debug` says how much was typed.
#[derive(Clone, Default)]
pub(crate) struct LayoutPicker {
    pub(crate) search: String,
    /// The entry that is chosen: `(layout, variant)`.
    pub(crate) chosen: Option<(String, String)>,
}

impl std::fmt::Debug for LayoutPicker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LayoutPicker")
            .field("search", &format_args!("<{} chars>", self.search.chars().count()))
            .field("chosen", &self.chosen.is_some())
            .finish()
    }
}

// --- what the rows send ---------------------------------------------------

/// A change from one of the keyboard rows. It edits the page's draft and
/// nothing else; the bar's Apply is what writes.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    /// The first page's Keyboard layout: the first layout only.
    FirstLayout(String),
    /// Layout variant: the first layout's.
    FirstVariant(String),
    /// Remove under an other layout's row (its place in the list).
    RemoveLayout(usize),
    /// Add a layout: open the picker.
    OpenPicker,
    /// The first view's Change: the Other layouts dialog.
    OpenLayouts,
    /// The Other layouts dialog's Done: what it changed waits for Apply.
    LayoutsDone,
    /// The Other layouts dialog's Cancel: the layouts as they were.
    LayoutsCancel,
    /// Typed in the picker's search field.
    Search(Typed),
    /// An entry pressed in the picker.
    Choose(String, String),
    /// The picker's Add.
    Confirm,
    /// The picker's Cancel, Escape, or a press on the dim layer.
    Cancel,
    /// One of the three option rows.
    Option(KbGroup, Pick),
}

impl<M: Catalogued> CatalogScreen<M> {
    /// The text a key shows now: the draft's, else what Hyprland is running,
    /// else the catalogue's default.
    pub(crate) fn effective_text(&self, key: &'static str) -> String {
        let Some(setting) = M::catalog().get(key) else { return String::new() };
        self.rows().effective(setting).0.as_text().unwrap_or_default().to_string()
    }

    /// The layout keys' draft now, for the Other layouts dialog.
    pub(crate) fn layouts_snapshot(&self) -> LayoutsSnapshot {
        LayoutsSnapshot([LAYOUT, VARIANT, OPTIONS].into_iter().map(|key| (key, self.staged.draft().get(key).cloned())).collect())
    }

    /// The layout keys' draft as `snapshot` held it, and nothing else touched.
    pub(crate) fn put_back(&mut self, snapshot: LayoutsSnapshot) {
        if self.layouts_snapshot() == snapshot {
            return;
        }
        self.staged.edit(|draft| {
            for (key, value) in snapshot.0 {
                match value {
                    Some(value) => draft.set(key, value),
                    None => draft.clear(key),
                }
            }
        });
        self.rebuild_choices();
    }

    /// The layouts in use as the rows show them.
    pub(crate) fn layouts(&self) -> Layouts {
        Layouts::parse(&self.effective_text(LAYOUT), &self.effective_text(VARIANT))
    }

    /// The options string as the rows show it.
    pub(crate) fn kb_options(&self) -> KbOptions {
        KbOptions::parse(&self.effective_text(OPTIONS))
    }

    /// Puts `text` in the draft under `key`, unless that is what the key
    /// already shows.
    ///
    /// **Going back to where it started is no change at all.** The starting
    /// value is what is stored, else what Hyprland is running (the person's
    /// own `hyprland.lua` may set the key, and input.toml never has), else the
    /// catalogue's default. A text equal to it puts the draft's key back to
    /// exactly what `applied` holds — set, or not set — so the bar does not
    /// count it and Apply does not take over a key the person never touched.
    fn stage_text(&mut self, key: &'static str, text: String) {
        if self.effective_text(key) == text {
            return;
        }
        let stored = self.staged.applied().get(key).cloned();
        let start = match &stored {
            Some(v) => v.as_text().map(str::to_string),
            None => self.live.get(key).and_then(|l| l.value.as_text().map(str::to_string)),
        }
        .or_else(|| M::catalog().get(key).and_then(|s| Value::default_for(&s.kind).as_text().map(str::to_string)))
        .unwrap_or_default();
        self.staged.edit(|s| {
            if text == start {
                match stored {
                    Some(v) => s.set(key, v),
                    None => s.clear(key),
                }
            } else {
                s.set(key, Value::Text(text));
            }
        });
    }

    /// Writes `layouts` into the draft: both lists, together.
    fn stage_layouts(&mut self, layouts: &Layouts) {
        let (layout, variant) = layouts.join();
        self.stage_text(LAYOUT, layout);
        self.stage_text(VARIANT, variant);
    }

    /// Whether the rules were scanned and gave no layouts: "could not read",
    /// and nothing that edits the lists may stage from it.
    pub(crate) fn rules_unreadable(&self) -> bool {
        self.xkb_scanned && self.installed.xkb.layouts.is_empty()
    }

    /// The entries the picker would list now.
    pub(crate) fn picker_list(&self) -> Vec<LayoutChoice> {
        picker_entries(&self.installed.xkb, &self.layouts())
    }

    /// Handles one [`Edit`]. The fields they touch are the keyboard's, and
    /// only the input page ever sends one.
    pub(crate) fn keyboard_edit(&mut self, edit: Edit) {
        self.status = None;
        match edit {
            Edit::FirstLayout(code) => {
                if self.rules_unreadable() {
                    return;
                }
                let mut layouts = self.layouts();
                let keep = layouts
                    .first()
                    .is_some_and(|(_, v)| v.is_empty() || self.installed.xkb.variants_for(&code).iter().any(|e| &e.code == v));
                layouts.set_first(&code, keep);
                self.stage_layouts(&layouts);
            }
            Edit::FirstVariant(code) => {
                if self.rules_unreadable() {
                    return;
                }
                let mut layouts = self.layouts();
                layouts.set_first_variant(&code);
                self.stage_layouts(&layouts);
            }
            Edit::RemoveLayout(at) => {
                if self.rules_unreadable() {
                    return;
                }
                let mut layouts = self.layouts();
                layouts.remove(at);
                self.stage_layouts(&layouts);
                // One layout left: the Switch layouts with row is not drawn, so a switch
                // key chosen along the way (the Super + Space that came with the first
                // other layout) would wait unseen. The `grp:` options go back to what the
                // starting string holds — stored, else running — and every other part
                // of the draft is kept.
                if layouts.list.len() == 1 {
                    let applied = self.staged.applied().get(OPTIONS).and_then(|v| v.as_text().map(str::to_string));
                    let running = self.live.get(OPTIONS).and_then(|l| l.value.as_text().map(str::to_string));
                    let start = KbOptions::parse(&applied.or(running).unwrap_or_default());
                    let mut options = self.kb_options();
                    match start.get(KbGroup::Switch) {
                        Current::Nothing => options.set(KbGroup::Switch, None),
                        Current::One(code) => options.set(KbGroup::Switch, Some(&code)),
                        Current::Several(codes) => {
                            options.set(KbGroup::Switch, None);
                            for code in codes {
                                options.parts.push(code);
                            }
                        }
                    }
                    self.stage_text(OPTIONS, options.join());
                }
            }
            Edit::OpenPicker => {
                // Nothing to pick from is not an empty list to pick from, and a fifth
                // layout cannot be switched to: the button is not pressable then, and a
                // stray message opens nothing.
                if !self.installed.xkb.layouts.is_empty() && self.store_unreadable.is_none() && self.layouts().has_room() {
                    self.layout_picker = Some(LayoutPicker::default());
                }
            }
            Edit::Search(Typed(text)) => {
                let entries = self.picker_list();
                if let Some(picker) = &mut self.layout_picker {
                    picker.search = text;
                    // What was chosen and is no longer in the list is not
                    // something Enter should add unseen.
                    let shown = matching(&entries, &picker.search);
                    if let Some((l, v)) = &picker.chosen {
                        if !shown.iter().any(|e| &e.layout == l && &e.variant == v) {
                            picker.chosen = None;
                        }
                    }
                }
            }
            Edit::Choose(layout, variant) => {
                if let Some(picker) = &mut self.layout_picker {
                    picker.chosen = Some((layout, variant));
                }
            }
            Edit::Confirm => {
                let Some((layout, variant)) = self.layout_picker.as_ref().and_then(|p| p.chosen.clone()) else {
                    return;
                };
                self.layout_picker = None;
                let mut layouts = self.layouts();
                // A layout chosen while it is in use (the list was left open
                // across a change) is added once; and there are four groups.
                if layouts.uses_pair(&layout, &variant) || !layouts.has_room() {
                    return;
                }
                let first_other = layouts.list.len() == 1;
                layouts.add(&layout, &variant);
                self.stage_layouts(&layouts);
                // The first other layout with no way to reach it: Super + Space comes
                // with it, in the same draft and the same count, if this machine's
                // rules have it. Taking the layout away again leaves the key alone.
                let mut options = self.kb_options();
                let wanted = "grp:win_space_toggle";
                if first_other && options.get(KbGroup::Switch) == Current::Nothing && self.installed.xkb.options.iter().any(|e| e.code == wanted) {
                    options.set(KbGroup::Switch, Some(wanted));
                    self.stage_text(OPTIONS, options.join());
                }
            }
            Edit::Cancel => self.layout_picker = None,
            Edit::OpenLayouts => {
                if self.store_unreadable.is_none() {
                    self.layouts_dialog = Some(self.layouts_snapshot());
                }
            }
            Edit::LayoutsDone => {
                self.layout_picker = None;
                self.layouts_dialog = None;
            }
            Edit::LayoutsCancel => {
                self.layout_picker = None;
                if let Some(snapshot) = self.layouts_dialog.take() {
                    self.put_back(snapshot);
                }
            }
            Edit::Option(group, pick) => {
                // Nothing is staged from a list that is not there. The rows say
                // the options could not be read and offer nothing to send; a stray
                // message from one that was drawn before the list went changes
                // nothing either — an empty list is "could not read", and
                // writing the string from it would be writing from nothing.
                if self.installed.xkb.options.is_empty() {
                    return;
                }
                // Text typed into the options row and not yet taken goes into the
                // draft first, so the choice lands on top of it and does not undo it.
                self.parse_drafts();
                let mut options = self.kb_options();
                match pick {
                    Pick::Keep => return,
                    Pick::Unset => options.set(group, None),
                    Pick::Code(code) => options.set(group, Some(&code)),
                }
                self.stage_text(OPTIONS, options.join());
            }
        }
        self.rebuild_choices();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real lines from this machine's `evdev.lst` `! option` block (public
    /// data, no rewriting): the groups the three rows own, and a few of the
    /// neighbours that look like them.
    const EVDEV_OPTIONS: &str = include_str!("../../tests/fixtures/evdev-options.lst");

    fn options() -> Vec<Entry> {
        hyprforge_input::xkb::parse(EVDEV_OPTIONS).options
    }

    // --- the two lists ---

    #[test]
    fn adding_a_layout_keeps_layouts_and_variants_aligned() {
        let mut l = Layouts::parse("us", "");
        l.add("de", "neo");
        assert_eq!(l.join(), ("us,de".to_string(), ",neo".to_string()));
        l.add("fr", "");
        assert_eq!(l.join(), ("us,de,fr".to_string(), ",neo,".to_string()), "a layout with no variant still holds its slot");
    }

    #[test]
    fn no_variant_anywhere_is_an_empty_list_and_not_a_row_of_commas() {
        let mut l = Layouts::parse("us", "");
        l.add("de", "");
        assert_eq!(l.join(), ("us,de".to_string(), String::new()));
    }

    #[test]
    fn removing_the_middle_layout_removes_its_variant_too() {
        let mut l = Layouts::parse("us,de,fr", "dvorak,neo,");
        l.remove(1);
        assert_eq!(l.join(), ("us,fr".to_string(), "dvorak,".to_string()));
    }

    #[test]
    fn removing_the_first_layout_moves_the_second_and_its_variant_up_together() {
        let mut l = Layouts::parse("us,de", ",neo");
        l.remove(0);
        assert_eq!(l.join(), ("de".to_string(), "neo".to_string()), "the variant did not stay behind with the layout that left");
        l.remove(5);
        assert_eq!(l.join(), ("de".to_string(), "neo".to_string()), "a slot that is not there is not a slot");
    }

    #[test]
    fn lists_that_do_not_line_up_are_read_as_xkb_reads_them() {
        // Fewer variants than layouts: the rest are the default.
        let l = Layouts::parse("us,de,fr", ",neo");
        assert_eq!(l.list, [("us".into(), "".into()), ("de".into(), "neo".into()), ("fr".into(), "".into())]);
        // The variant belongs to the layout in its own slot, the first.
        let l = Layouts::parse("us,de", "dvorak");
        assert_eq!(l.first(), Some(&("us".to_string(), "dvorak".to_string())));
        assert_eq!(l.others(), [("de".to_string(), String::new())]);
        // More variants than layouts: those belong to no layout.
        let l = Layouts::parse("us", ",neo,x");
        assert_eq!(l.list, [("us".to_string(), String::new())]);
        // Spaces around the commas, as a hand-written string has them.
        assert_eq!(Layouts::parse(" us , de ", " , neo ").list, [("us".into(), "".into()), ("de".into(), "neo".into())]);
        // Nothing at all is no layouts.
        assert!(Layouts::parse("", "").list.is_empty());
    }

    #[test]
    fn the_first_layout_changes_alone_and_takes_its_variant_only_when_the_new_one_has_it() {
        let mut l = Layouts::parse("us,de", "dvorak,neo");
        l.set_first("fr", false);
        assert_eq!(l.join(), ("fr,de".to_string(), ",neo".to_string()), "dvorak was the old layout's");
        l.set_first("de", true);
        assert_eq!(l.list[0], ("de".to_string(), String::new()), "kept an empty one");
    }

    // --- the options ---

    #[test]
    fn changing_the_caps_lock_key_touches_only_its_own_option() {
        let mut o = KbOptions::parse("grp:win_space_toggle,caps:escape,compose:ralt");
        o.set(KbGroup::Caps, Some("ctrl:nocaps"));
        assert_eq!(o.join(), "grp:win_space_toggle,ctrl:nocaps,compose:ralt");
        o.set(KbGroup::Caps, None);
        assert_eq!(o.join(), "grp:win_space_toggle,compose:ralt");
        o.set(KbGroup::Caps, Some("caps:escape"));
        assert_eq!(o.join(), "grp:win_space_toggle,compose:ralt,caps:escape", "a new kind of option goes last");
    }

    #[test]
    fn every_other_part_of_a_hand_written_string_survives_a_change_to_one_row() {
        let written = "terminate:ctrl_alt_bksp,grp:alt_shift_toggle,lv3:ralt_switch,caps:swapescape,altwin:swap_alt_win,compose:caps";
        for group in KbGroup::ALL {
            let before = KbOptions::parse(written);
            let mut after = before.clone();
            after.set(group, Some("probe:x"));
            let rest_before: Vec<&str> = before.parts.iter().map(String::as_str).filter(|p| !group.owns(p)).collect();
            let rest_after: Vec<&str> = after.parts.iter().map(String::as_str).filter(|p| *p != "probe:x").collect();
            assert_eq!(rest_before, rest_after, "{group:?}: the rest, in order");
        }
        let mut o = KbOptions::parse(written);
        o.set(KbGroup::Switch, Some("grp:win_space_toggle"));
        assert_eq!(
            o.join(),
            "terminate:ctrl_alt_bksp,grp:win_space_toggle,lv3:ralt_switch,caps:swapescape,altwin:swap_alt_win,compose:caps"
        );
    }

    #[test]
    fn what_no_row_models_is_the_remainder_and_stays_in_the_string() {
        let o = KbOptions::parse("terminate:ctrl_alt_bksp,grp:win_space_toggle,grp_led:scroll,lv3:ralt_switch,ctrl:swap_lalt_lctl");
        assert_eq!(o.remainder(), ["terminate:ctrl_alt_bksp", "grp_led:scroll", "lv3:ralt_switch", "ctrl:swap_lalt_lctl"]);
        assert_eq!(o.get(KbGroup::Switch), Current::One("grp:win_space_toggle".into()), "grp_led: is not a switch key");
    }

    #[test]
    fn two_options_of_one_kind_are_read_as_several_and_one_of_them_twice_is_one() {
        let o = KbOptions::parse("grp:win_space_toggle,grp:alt_shift_toggle,caps:escape,caps:escape");
        assert_eq!(o.get(KbGroup::Switch), Current::Several(vec!["grp:win_space_toggle".into(), "grp:alt_shift_toggle".into()]));
        assert_eq!(o.get(KbGroup::Caps), Current::One("caps:escape".into()));
        assert_eq!(o.get(KbGroup::Compose), Current::Nothing);
    }

    #[test]
    fn a_blank_or_spaced_string_is_no_options_and_a_spaced_one_is_read() {
        assert_eq!(KbOptions::parse("").get(KbGroup::Caps), Current::Nothing);
        assert_eq!(KbOptions::parse(" , ").join(), "");
        assert_eq!(KbOptions::parse("grp:alt_shift_toggle , caps:escape").join(), "grp:alt_shift_toggle,caps:escape");
    }

    #[test]
    fn the_caps_lock_row_owns_the_ctrl_options_about_that_key_and_no_other_ctrl_option() {
        for code in ["caps:escape", "caps:swapescape", "ctrl:nocaps", "ctrl:swapcaps"] {
            assert!(KbGroup::Caps.owns(code), "{code}");
        }
        for code in ["ctrl:ac_ctrl", "ctrl:lctrl_meta", "grp:caps_toggle", "compose:caps", "caps"] {
            assert!(!KbGroup::Caps.owns(code), "{code}");
        }
    }

    // --- the rows' words ---

    #[test]
    fn a_choice_whose_option_this_machine_does_not_have_is_not_offered() {
        let mut have = options();
        have.retain(|e| e.code != "caps:none" && e.code != "grp:ctrl_shift_toggle");
        let (caps, _) = choices(KbGroup::Caps, &Current::Nothing, &have);
        let words: Vec<&str> = caps.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(words, ["Caps Lock", "Another Ctrl", "Another Escape"], "Nothing is gone with caps:none");
        let (switch, _) = choices(KbGroup::Switch, &Current::Nothing, &have);
        assert!(!switch.iter().any(|c| c.label == "Ctrl + Shift"));
        assert!(switch.iter().any(|c| c.label == "Super + Space"));
    }

    #[test]
    fn an_option_settings_does_not_offer_is_shown_as_itself_and_kept() {
        let have = options();
        // One the machine lists, that the design does not: its own description.
        let (offered, chosen) = choices(KbGroup::Caps, &Current::One("caps:swapescape".into()), &have);
        assert_eq!(chosen.label, "Swap Esc and Caps Lock");
        assert_eq!(chosen.pick, Pick::Keep);
        assert_eq!(offered[0], chosen, "it is on the list, first");
        // One the machine does not list at all: the option itself, the last resort.
        let (_, chosen) = choices(KbGroup::Compose, &Current::One("compose:nonesuch".into()), &have);
        assert_eq!(chosen.label, "compose:nonesuch");
        // Two of one kind: both, together, and none of the offered ones is chosen.
        let several = Current::Several(vec!["grp:win_space_toggle".into(), "grp:alt_shift_toggle".into()]);
        let (offered, chosen) = choices(KbGroup::Switch, &several, &have);
        assert_eq!(chosen.label, "Super + Space or Alt + Shift");
        assert!(offered.iter().filter(|c| c.pick == Pick::Keep).count() == 1);
        // One the design offers is just selected, and nothing is added.
        let (offered, chosen) = choices(KbGroup::Caps, &Current::One("caps:escape".into()), &have);
        assert_eq!(chosen.label, "Another Escape");
        assert!(!offered.iter().any(|c| c.pick == Pick::Keep));
    }

    #[test]
    fn nothing_set_is_the_rows_own_first_word() {
        let have = options();
        assert_eq!(choices(KbGroup::Caps, &Current::Nothing, &have).1.label, "Caps Lock");
        assert_eq!(choices(KbGroup::Compose, &Current::Nothing, &have).1.label, "None");
        assert_eq!(choices(KbGroup::Switch, &Current::Nothing, &have).1.label, "None");
    }

    #[test]
    fn every_option_code_offered_is_in_the_evdev_sample() {
        let have = options();
        for group in KbGroup::ALL {
            for code in offered_codes(group) {
                assert!(have.iter().any(|e| e.code == code), "{code} is offered and the sample does not list it");
                assert!(group.owns(code), "{code} is offered by a row that does not own it");
            }
        }
    }

    #[test]
    fn the_switch_keys_words_come_from_the_rules_files_description() {
        assert_eq!(plain_description("Win+Space"), "Super + Space");
        assert_eq!(plain_description("Alt+Shift"), "Alt + Shift");
        assert_eq!(plain_description("Left Win"), "Left Super");
        assert_eq!(plain_description("Caps Lock"), "Caps Lock");
        // The same words as the dropdown's own, for the four it offers.
        let have = options();
        for (code, label) in SWITCH.iter().filter_map(|(c, l)| c.map(|c| (c, *l))) {
            let description = &have.iter().find(|e| e.code == code).expect("listed").description;
            assert_eq!(plain_description(description), label, "{code}");
        }
    }

    #[test]
    fn the_hint_names_the_others_and_the_switch_key() {
        let names = |s: &[&str]| s.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(others_phrase(&names(&["German"]), Some("Super + Space")).as_deref(), Some("German, switch with Super + Space"));
        assert_eq!(others_phrase(&names(&["German"]), None).as_deref(), Some("German"), "no key chosen, none named");
        assert_eq!(others_phrase(&names(&["German", "French"]), Some("Alt + Shift")).as_deref(), Some("German and French, switch with Alt + Shift"));
        assert_eq!(others_phrase(&names(&["German", "French", "Polish"]), None).as_deref(), Some("German, French and Polish"));
        assert_eq!(others_phrase(&[], Some("Alt + Shift")), None, "one layout has nothing to switch to");
    }

    // --- the picker ---

    fn sample() -> Catalogue {
        hyprforge_input::xkb::parse(
            "! layout\n  us  English (US)\n  de  German\n  fr  French\n\
             ! variant\n  colemak  us: English (Colemak)\n  neo  de: German (Neo 2)\n  nodeadkeys  de: German (no dead keys)\n  oss  fr: French (alt.)\n",
        )
    }

    #[test]
    fn the_picker_lists_each_layout_then_each_variant_with_the_variants_own_words() {
        let entries = picker_entries(&sample(), &Layouts::default());
        let rows: Vec<(&str, &str)> = entries.iter().map(|e| (e.name.as_str(), e.hint.as_str())).collect();
        assert_eq!(
            rows,
            [
                ("English (US)", "Standard"),
                ("English (US)", "Colemak"),
                ("German", "Standard"),
                ("German", "Neo 2"),
                ("German", "no dead keys"),
                ("French", "Standard"),
                ("French", "alt."),
            ]
        );
        let neo = entries.iter().find(|e| e.hint == "Neo 2").unwrap();
        assert_eq!((neo.layout.as_str(), neo.variant.as_str()), ("de", "neo"), "what Add writes is the codes");
    }

    #[test]
    fn a_variants_words_are_what_is_in_its_brackets() {
        for (said, words) in [
            ("German (Neo 2)", "Neo 2"),
            ("English (Colemak)", "Colemak"),
            ("Chinese (Tibetan (with ASCII numerals))", "Tibetan (with ASCII numerals)"),
            ("English (US, intl., with dead keys)", "US, intl., with dead keys"),
            ("Georgian", "Georgian"),
        ] {
            assert_eq!(variant_words(said), words, "{said}");
        }
    }

    #[test]
    fn add_a_layout_is_a_picker_whose_search_matches_layout_and_variant_names_and_leaves_out_those_in_use() {
        let in_use = Layouts::parse("us", "");
        let entries = picker_entries(&sample(), &in_use);
        assert!(entries.iter().all(|e| !(e.layout == "us" && e.variant.is_empty())), "English plain is in use, and left out");
        let hits = |q: &str| matching(&entries, q).iter().map(|e| (e.layout.clone(), e.variant.clone())).collect::<Vec<_>>();
        assert_eq!(hits("neo"), [("de".to_string(), "neo".to_string())], "a variant by its name");
        assert_eq!(hits("GERMAN").len(), 3, "a layout by its name, in any case: the layout and both variants");
        assert_eq!(hits("german dead"), [("de".to_string(), "nodeadkeys".to_string())], "every word, anywhere in the name");
        assert_eq!(hits("").len(), entries.len(), "nothing typed lists them all");
        assert!(hits("nonesuch").is_empty());
        assert_eq!(hits("colemak"), [("us".to_string(), "colemak".to_string())], "only the exact pair in use is left out: a variant of it can be added beside it");
    }

    #[test]
    fn what_is_typed_in_the_picker_is_a_length_in_every_debug_line() {
        let typed = Typed("hunter2-neo".into());
        assert_eq!(format!("{typed:?}"), "<11 chars>");
        assert!(!format!("{:?}", Edit::Search(typed.clone())).contains("hunter"));
        let picker = LayoutPicker { search: "zq7-secret".into(), chosen: Some(("de".into(), "neo".into())) };
        let shown = format!("{picker:?}");
        assert!(!shown.contains("secret") && shown.contains("<10 chars>"), "{shown}");
    }
}
