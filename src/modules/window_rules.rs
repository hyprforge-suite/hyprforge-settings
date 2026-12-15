use hyprforge_core::lua_setup;
use hyprforge_ui::theme::{spacing, FontScale, BASE_TEXT_SIZE};
use hyprforge_ui::widgets::{
    config_line, danger_button, dropdown, dropdown_saying, meta_text, primary_button, row_field, scaled_text,
    secondary_button, section, section_label, setting_list, setting_row, text_field, toggle, tri_state,
};
use crate::module::SettingsModule;
use hyprforge_windowrules::clients::Client;
use hyprforge_windowrules::model::{
    generate_rule_name, Effects, Matcher, Opacity, Workspace, WorkspaceRule,
};
use hyprforge_windowrules::monitors::Monitor;
use hyprforge_windowrules::setup::{HyprConfig, SetupPlan};
use hyprforge_windowrules::Rule;
use hyprforge_ui::density::ControlWidth;
use iced::widget::{checkbox, column, container, row, scrollable};
use iced::{Element, Length, Task};

/// The edit form's state.
///
/// Everything is kept as a `String` while editing — including the numeric
/// and expression fields — so a half-typed value stays on screen instead of
/// being silently dropped by a failed parse. Conversion happens once, in
/// [`RuleDraft::into_matcher_effects`].
///
/// Every field here must round-trip through [`RuleDraft::from_rule`]: a
/// field that can be written but not read back gets silently erased the next
/// time the user edits the rule.
#[derive(Debug, Clone, Default)]
struct RuleDraft {
    editing_index: Option<usize>,
    /// The rule is switched off. Negative so a new draft (`Default`) is a
    /// rule that is on. The switch lives here, in the editor, rather than
    /// on every row of the list.
    disabled: bool,
    class: String,
    title: String,
    initial_class: String,
    initial_title: String,
    /// Tri-state: `None` means "don't match on this at all", which is
    /// distinct from `Some(false)` — `floating = false` is a real matcher
    /// that selects tiled windows.
    fullscreen: Option<bool>,
    floating: Option<bool>,
    xwayland: Option<bool>,
    match_tag: String,
    content: String,
    workspace: String,
    workspace_silent: bool,
    tag: String,
    float: bool,
    no_blur: bool,
    rounding: String,
    border_color: String,
    move_x: String,
    move_y: String,
    size_w: String,
    size_h: String,
    opacity_active: String,
    opacity_inactive: String,
    opacity_fullscreen: String,
    opacity_override: bool,
    opaque: bool,
    no_anim: bool,
    no_focus: bool,
    stay_focused: bool,
    dim_around: bool,
    keep_aspect_ratio: bool,
    border_size: String,
    min_w: String,
    min_h: String,
    max_w: String,
    max_h: String,
    animation: String,
    /// Empty means "don't set it". Never free text in the view — Hyprland
    /// rejects an unknown mode and that aborts the whole generated file.
    idle_inhibit: String,
    tile: bool,
    fullscreen_effect: bool,
    maximize: bool,
    pin: bool,
    center: bool,
    no_initial_focus: bool,
    /// A `desc:`-style selector, empty for "wherever it would open anyway".
    monitor: String,
    suppress_event: String,
    group: String,
    no_close_for: String,
    /// The effects this draft was opened with.
    ///
    /// Consulted only for the boolean effects, and only to answer one
    /// question: was this stored as an explicit `false`? A checkbox has two
    /// states and the model has three (`Some(true)`, `Some(false)`, `None`),
    /// so unchecked would otherwise mean "unset" and quietly destroy a
    /// `float = false` that came in from a user's own config. `false` is not
    /// the same as absent to Hyprland — rules are ordered, and an explicit
    /// `false` is how a later rule cancels an earlier one.
    ///
    /// The matchers already model this properly, as tri-states; the effects
    /// can't without turning thirteen checkboxes into dropdowns for a case
    /// almost nobody authors by hand. This preserves what's stored without
    /// making the common path worse.
    stored_effects: Effects,
}

impl RuleDraft {
    fn from_rule(index: usize, rule: &Rule) -> Self {
        let m = &rule.matcher;
        let e = &rule.effects;
        let pair = |v: &Option<[String; 2]>| match v {
            Some([a, b]) => (a.clone(), b.clone()),
            None => (String::new(), String::new()),
        };
        let (move_x, move_y) = pair(&e.r#move);
        let (size_w, size_h) = pair(&e.size);
        let opacity = |v: Option<f32>| v.map(|f| f.to_string()).unwrap_or_default();

        RuleDraft {
            editing_index: Some(index),
            disabled: !rule.enabled,
            class: m.class.clone().unwrap_or_default(),
            title: m.title.clone().unwrap_or_default(),
            initial_class: m.initial_class.clone().unwrap_or_default(),
            initial_title: m.initial_title.clone().unwrap_or_default(),
            fullscreen: m.fullscreen,
            floating: m.floating,
            xwayland: m.xwayland,
            match_tag: m.tag.clone().unwrap_or_default(),
            content: m.content.clone().unwrap_or_default(),
            workspace: e.workspace.name.clone(),
            workspace_silent: e.workspace.silent,
            tag: e.tag.clone().unwrap_or_default(),
            float: e.float.unwrap_or(false),
            no_blur: e.no_blur.unwrap_or(false),
            rounding: e.rounding.map(|r| r.to_string()).unwrap_or_default(),
            border_color: e.border_color.clone().unwrap_or_default(),
            move_x,
            move_y,
            size_w,
            size_h,
            opacity_active: opacity(e.opacity.active),
            opacity_inactive: opacity(e.opacity.inactive),
            opacity_fullscreen: opacity(e.opacity.fullscreen),
            opacity_override: e.opacity.is_override,
            opaque: e.opaque.unwrap_or(false),
            no_anim: e.no_anim.unwrap_or(false),
            no_focus: e.no_focus.unwrap_or(false),
            stay_focused: e.stay_focused.unwrap_or(false),
            dim_around: e.dim_around.unwrap_or(false),
            keep_aspect_ratio: e.keep_aspect_ratio.unwrap_or(false),
            border_size: e.border_size.map(|v| v.to_string()).unwrap_or_default(),
            min_w: int_pair(&e.min_size).0,
            min_h: int_pair(&e.min_size).1,
            max_w: int_pair(&e.max_size).0,
            max_h: int_pair(&e.max_size).1,
            animation: e.animation.clone().unwrap_or_default(),
            idle_inhibit: e.idle_inhibit.clone().unwrap_or_default(),
            tile: e.tile.unwrap_or(false),
            fullscreen_effect: e.fullscreen.unwrap_or(false),
            maximize: e.maximize.unwrap_or(false),
            pin: e.pin.unwrap_or(false),
            center: e.center.unwrap_or(false),
            no_initial_focus: e.no_initial_focus.unwrap_or(false),
            monitor: e.monitor.clone().unwrap_or_default(),
            suppress_event: e.suppress_event.clone().unwrap_or_default(),
            group: e.group.clone().unwrap_or_default(),
            no_close_for: e.no_close_for.map(|v| v.to_string()).unwrap_or_default(),
            stored_effects: e.clone(),
        }
    }

    fn into_matcher_effects(self) -> (Matcher, Effects) {
        let matcher = Matcher {
            class: non_empty(self.class),
            title: non_empty(self.title),
            initial_class: non_empty(self.initial_class),
            initial_title: non_empty(self.initial_title),
            fullscreen: self.fullscreen,
            floating: self.floating,
            xwayland: self.xwayland,
            tag: non_empty(self.match_tag),
            content: non_empty(self.content),
        };
        let effects = Effects {
            // The silent flag is meaningless without a workspace, so it's
            // dropped along with a blank one rather than persisting as a
            // setting with nothing to apply to.
            workspace: Workspace {
                name: non_empty(self.workspace).unwrap_or_default(),
                silent: self.workspace_silent,
            },
            tag: non_empty(self.tag),
            float: keep_false(self.float, self.stored_effects.float),
            no_blur: keep_false(self.no_blur, self.stored_effects.no_blur),
            rounding: self.rounding.trim().parse().ok(),
            border_color: non_empty(self.border_color),
            // move/size are two-part; a half-filled pair isn't expressible
            // in Hyprland's `{ x, y }` form, so it's dropped rather than
            // guessed at. Values pass through as typed — the codegen decides
            // literal-vs-expression quoting.
            r#move: pair_or_none(self.move_x, self.move_y),
            size: pair_or_none(self.size_w, self.size_h),
            opacity: Opacity {
                active: parse_opacity(&self.opacity_active),
                inactive: parse_opacity(&self.opacity_inactive),
                fullscreen: parse_opacity(&self.opacity_fullscreen),
                is_override: self.opacity_override,
            },
            opaque: keep_false(self.opaque, self.stored_effects.opaque),
            no_anim: keep_false(self.no_anim, self.stored_effects.no_anim),
            no_focus: keep_false(self.no_focus, self.stored_effects.no_focus),
            stay_focused: keep_false(self.stay_focused, self.stored_effects.stay_focused),
            dim_around: keep_false(self.dim_around, self.stored_effects.dim_around),
            keep_aspect_ratio: keep_false(self.keep_aspect_ratio, self.stored_effects.keep_aspect_ratio),
            border_size: self.border_size.trim().parse().ok(),
            min_size: int_pair_or_none(&self.min_w, &self.min_h),
            max_size: int_pair_or_none(&self.max_w, &self.max_h),
            animation: non_empty(self.animation),
            idle_inhibit: non_empty(self.idle_inhibit),
            tile: keep_false(self.tile, self.stored_effects.tile),
            fullscreen: keep_false(self.fullscreen_effect, self.stored_effects.fullscreen),
            maximize: keep_false(self.maximize, self.stored_effects.maximize),
            pin: keep_false(self.pin, self.stored_effects.pin),
            center: keep_false(self.center, self.stored_effects.center),
            no_initial_focus: keep_false(self.no_initial_focus, self.stored_effects.no_initial_focus),
            monitor: non_empty(self.monitor),
            suppress_event: non_empty(self.suppress_event),
            group: non_empty(self.group),
            no_close_for: self.no_close_for.trim().parse().ok(),
            // Not on this form: Sharing's list of hidden apps edits it.
            // Carried through, so editing a rule here never drops it.
            no_screen_share: self.stored_effects.no_screen_share,
        };
        (matcher, effects)
    }

    /// Whether any match field is set, without consuming the draft.
    ///
    /// Hyprland requires a rule to match on something, and
    /// [`codegen::generate`](hyprforge_windowrules::codegen::generate) skips
    /// a rule whose matcher is empty — so a rule saved without one is stored,
    /// listed, and silently never applied.
    fn matches_nothing(&self) -> bool {
        [&self.class, &self.title, &self.initial_class, &self.initial_title, &self.match_tag, &self.content]
            .iter()
            .all(|f| f.trim().is_empty())
            && self.fullscreen.is_none()
            && self.floating.is_none()
            && self.xwayland.is_none()
    }

    /// The exact line this draft will write, for the preview.
    ///
    /// Rendered by the same codegen the real file gets, so it can't drift
    /// into being a plausible-looking lie. A rule matching nothing renders
    /// as a line codegen would skip, so callers should check
    /// [`matches_nothing`](Self::matches_nothing) first.
    fn preview(&self, name: &str) -> String {
        let (matcher, effects) = self.clone().into_matcher_effects();
        hyprforge_windowrules::codegen::render_one(&Rule {
            name: name.to_string(),
            enabled: true,
            matcher,
            effects,
        })
    }

    /// Everything stopping this draft from being saved, in the order a user
    /// would fix them. Empty means Save is live.
    ///
    /// This exists because every conversion in
    /// [`into_matcher_effects`](Self::into_matcher_effects) is lossy on bad
    /// input by design — `parse().ok()` drops what it can't read, and a
    /// half-filled pair drops both halves. That's the right behaviour for
    /// *storage* (never write a field Hyprland would reject) and a terrible
    /// one for a user, who typed something and watched it disappear without
    /// a word. Naming the problem here is what turns a silent drop into a
    /// fixable message.
    fn blockers(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.matches_nothing() {
            out.push(
                "Match at least one window property — a rule that matches nothing never applies."
                    .to_string(),
            );
        }
        for (label, text) in [
            ("Rounding", &self.rounding),
            ("Border size", &self.border_size),
            ("Refuse close for", &self.no_close_for),
        ] {
            if !text.trim().is_empty() && text.trim().parse::<i32>().is_err() {
                out.push(format!("{label} must be a whole number."));
            }
        }
        for (label, text) in [
            ("Active opacity", &self.opacity_active),
            ("Inactive opacity", &self.opacity_inactive),
            ("Fullscreen opacity", &self.opacity_fullscreen),
        ] {
            if !text.trim().is_empty() && parse_opacity(text).is_none() {
                out.push(format!("{label} must be a number, e.g. 0.9."));
            }
        }
        // Hyprland's `{ a, b }` can't express one half without the other, so
        // a half-filled pair is dropped entirely on save. Say so rather than
        // letting the typed half vanish.
        for (label, a, b) in [
            ("Position", &self.move_x, &self.move_y),
            ("Size", &self.size_w, &self.size_h),
        ] {
            if a.trim().is_empty() != b.trim().is_empty() {
                out.push(format!("{label} needs both values, or neither."));
            }
        }
        for (label, a, b) in [
            ("Minimum size", &self.min_w, &self.min_h),
            ("Maximum size", &self.max_w, &self.max_h),
        ] {
            let typed = !a.trim().is_empty() || !b.trim().is_empty();
            if typed && int_pair_or_none(a, b).is_none() {
                out.push(format!("{label} needs a whole number for both width and height."));
            }
        }
        out
    }
}

/// A checkbox's value as the model's tri-state.
///
/// On is always `Some(true)`. Off is `None` — *unless* the value was stored
/// as an explicit `false`, which a checkbox has no way to show and no way to
/// re-enter once lost, so leaving it alone preserves it. See
/// [`RuleDraft::stored_effects`].
fn keep_false(on: bool, stored: Option<bool>) -> Option<bool> {
    match (on, stored) {
        (true, _) => Some(true),
        (false, Some(false)) => Some(false),
        (false, _) => None,
    }
}

fn non_empty(s: String) -> Option<String> {
    let s = s.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

/// Splits a stored integer pair back into two draft strings.
fn int_pair(v: &Option<[i32; 2]>) -> (String, String) {
    match v {
        Some([a, b]) => (a.to_string(), b.to_string()),
        None => (String::new(), String::new()),
    }
}

/// Both halves or neither: Hyprland's `{ w, h }` can't express one without
/// the other, same as `move`/`size`.
fn int_pair_or_none(a: &str, b: &str) -> Option<[i32; 2]> {
    match (a.trim().parse().ok(), b.trim().parse().ok()) {
        (Some(a), Some(b)) => Some([a, b]),
        _ => None,
    }
}

fn pair_or_none(a: String, b: String) -> Option<[String; 2]> {
    match (non_empty(a), non_empty(b)) {
        (Some(a), Some(b)) => Some([a, b]),
        _ => None,
    }
}

fn parse_opacity(s: &str) -> Option<f32> {
    s.trim().parse().ok()
}

/// One entry in the idle-inhibit dropdown.
///
/// A dropdown rather than a text field because Hyprland validates this one:
/// an unrecognised mode is rejected outright, and a rejected field aborts the
/// whole generated file, taking every other rule down with it. The empty
/// `mode` is the "leave it unset" entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdleInhibitChoice {
    mode: String,
}

impl std::fmt::Display for IdleInhibitChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.mode.is_empty() {
            write!(f, "(not set)")
        } else {
            write!(f, "{}", self.mode)
        }
    }
}

impl IdleInhibitChoice {
    fn all() -> Vec<IdleInhibitChoice> {
        std::iter::once(String::new())
            .chain(
                hyprforge_windowrules::model::IDLE_INHIBIT_MODES
                    .iter()
                    .map(|m| m.to_string()),
            )
            .map(|mode| IdleInhibitChoice { mode })
            .collect()
    }
}

/// One entry in a pin's monitor dropdown.
///
/// Carries the `desc:`-style selector that gets stored alongside the label
/// that gets shown, so the widget never has to reconstruct one from the
/// other — reconstructing is where a description that Hyprland won't
/// recognise would creep in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorChoice {
    label: String,
    selector: String,
}

impl std::fmt::Display for MonitorChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.label)
    }
}

impl MonitorChoice {
    fn from_monitor(m: &Monitor) -> Self {
        MonitorChoice {
            label: m.label(),
            selector: m.rule_selector(),
        }
    }

    /// "Wherever it would open anyway" — the absence of a monitor rule,
    /// which has to be selectable so a chosen monitor can be un-chosen.
    fn any() -> Self {
        MonitorChoice {
            label: "(any monitor)".to_string(),
            selector: String::new(),
        }
    }

    /// A selector already stored in a pin, for a monitor that isn't connected
    /// right now. Shown as-is so unplugging a display doesn't make its pin
    /// look empty — or worse, let an edit silently clear it.
    fn from_stored(selector: &str) -> Self {
        MonitorChoice {
            label: format!("{selector} (not connected)"),
            selector: selector.to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    // --- Hidden when sharing: drawn on Sharing, stored as window rules.
    /// Sharing's "Manage": the dialog opens over the list as it stands and
    /// the open windows are read.
    OpenHide,
    HideClientsLoaded(Result<Vec<Client>, String>),
    /// An open app chosen in the dialog: it joins the dialog's list.
    HideChosen(OpenApp),
    /// An app's Remove in the dialog: it leaves the dialog's list.
    Unhide(String),
    /// Cancel: the dialog's changes are dropped.
    HideCancel,
    /// Done: the dialog's list becomes Sharing's, waiting for Apply.
    HideConfirm,
    /// Sharing's Apply, for this list.
    ApplyHidden,
    /// Sharing's Discard, for this list.
    DiscardHidden,
    Add,
    Edit(usize),
    /// Arms the confirm on a row; the delete itself is [`Message::DeleteConfirm`].
    Delete(usize),
    DeleteConfirm(usize),
    /// Arms the confirm on a workspace pin.
    DeleteWorkspacePinConfirm(usize),
    DeleteCancel,
    /// A press on a rule's row: the start of a drag, or of a click.
    RowPressed(usize),
    /// The pointer, mid-drag, came onto a rule's row.
    RowEntered(usize),
    /// The button came up over the list: a drop, or a click if it never
    /// left the row it went down on.
    RowsReleased,
    /// The pointer left the list: whatever drag was going on is off.
    RowsLeft,
    DraftEnabled(bool),
    DraftClass(String),
    DraftTitle(String),
    DraftInitialClass(String),
    DraftInitialTitle(String),
    DraftFullscreen(Option<bool>),
    DraftFloating(Option<bool>),
    DraftXwayland(Option<bool>),
    DraftMatchTag(String),
    DraftContent(String),
    DraftWorkspace(String),
    DraftWorkspaceSilent(bool),
    DraftTag(String),
    DraftFloat(bool),
    DraftNoBlur(bool),
    DraftRounding(String),
    DraftBorderColor(String),
    DraftMoveX(String),
    DraftMoveY(String),
    DraftSizeW(String),
    DraftSizeH(String),
    DraftOpacityActive(String),
    DraftOpacityInactive(String),
    DraftOpacityFullscreen(String),
    DraftOpacityOverride(bool),
    DraftOpaque(bool),
    DraftNoAnim(bool),
    DraftNoFocus(bool),
    DraftStayFocused(bool),
    DraftDimAround(bool),
    DraftKeepAspectRatio(bool),
    DraftBorderSize(String),
    DraftMinW(String),
    DraftMinH(String),
    DraftMaxW(String),
    DraftMaxH(String),
    DraftAnimation(String),
    DraftIdleInhibit(IdleInhibitChoice),
    DraftTile(bool),
    DraftFullscreenEffect(bool),
    DraftMaximize(bool),
    DraftPin(bool),
    DraftCenter(bool),
    DraftNoInitialFocus(bool),
    DraftMonitor(MonitorChoice),
    DraftSuppressEvent(String),
    DraftGroup(String),
    DraftNoCloseFor(String),
    ToggleAdvanced,
    OpenPicker,
    ClosePicker,
    ClientsLoaded(Result<Vec<Client>, String>),
    /// Index into `picker`'s loaded list — the class is taken from there
    /// rather than carried in the message, so a stale click can't inject a
    /// class that isn't on screen.
    PickClass(usize),
    PickTitle(usize),
    AddWorkspacePin,
    DeleteWorkspacePin(usize),
    PinWorkspace(usize, String),
    PinMonitor(usize, MonitorChoice),
    PinDefault(usize, bool),
    PinPersistent(usize, bool),
    AddLayerRule,
    /// Arms the confirm on a layer rule; the delete is the `Confirm`.
    DeleteLayerRule(usize),
    DeleteLayerRuleConfirm(usize),
    LayerNamespace(usize, String),
    LayerBlur(usize, bool),
    LayerEnabled(usize, bool),
    MonitorsLoaded(Vec<Monitor>),
    AppsLoaded(std::sync::Arc<hyprforge_mime::MimeDb>),
    DraftSave,
    DraftCancel,
    Reloaded(Result<(), String>),
    ImportFromConfig,
    ImportEvaluated(hyprforge_lua_import::ImportResult),
    ImportToggleRule(usize, bool),
    ImportToggleWorkspaceRule(usize, bool),
    ImportConfirm,
    ImportCancel,
}

/// A window rule found in the user's own `hyprland.lua`, pending review
/// before it's added to the store. Kept separate from `Rule` — it has no
/// name yet (never trusted from the captured call; always freshly
/// generated on confirm, same as any other new rule) and carries the
/// checkbox state the review list needs.
struct ImportCandidateRule {
    matcher: Matcher,
    effects: Effects,
    enabled: bool,
    checked: bool,
    /// Keys of the original call this importer does not model.
    ///
    /// Non-empty means regenerating the rule would *widen* it — a rule
    /// that matched `class` and `workspace` comes back matching `class`
    /// alone. Such a rule is still worth importing, but its hand-written
    /// source line must survive, or the narrower rule is gone and the
    /// broader one replaces it everywhere.
    dropped: Vec<String>,
    /// A rule with this exact matcher is already stored.
    ///
    /// This matters more here than it looks: a `hl.window_rule` is usually
    /// written across several lines, and a multi-line call can never have
    /// its source line removed (by design — see `remove_matched_lines`), so
    /// it comes back in every subsequent import. Pre-checking it would add
    /// another copy each time, and duplicate rules don't merely clutter the
    /// list — they re-apply, with later ones overriding earlier ones.
    already_imported: bool,
    /// Where the original call came from — kept so a checked-and-added
    /// candidate's hand-written source line can be removed after a
    /// successful import (see [`Message::ImportConfirm`]'s handler).
    /// `line: None` means the interpreter couldn't place it (shouldn't
    /// happen in practice), which is treated the same as "don't remove
    /// anything" rather than guessed at.
    source_path: std::path::PathBuf,
    line: Option<usize>,
}

struct ImportCandidateWorkspaceRule {
    rule: WorkspaceRule,
    checked: bool,
    /// Keys of the original call this importer does not model — see
    /// [`ImportCandidateRule::dropped`]. `on_created_empty`, `gaps_in`,
    /// `gaps_out` and `decorate` are all in this category.
    dropped: Vec<String>,
    /// A pin for this workspace is already stored — see
    /// [`ImportCandidateRule::already_imported`].
    already_imported: bool,
    source_path: std::path::PathBuf,
    line: Option<usize>,
}

/// Where an "Import from config" run has got to.
///
/// A two-state enum rather than a nested `Option`, so the meaning lives in
/// the type instead of only in a comment about which layer means what.
enum ImportState {
    /// The evaluator is running over the user's config.
    Running,
    Ready(ImportReview),
}

/// The result of the last "Import from config" run, awaiting the user's
/// review before anything is added to the store.
#[derive(Default)]
struct ImportReview {
    rules: Vec<ImportCandidateRule>,
    workspace_rules: Vec<ImportCandidateWorkspaceRule>,
    /// `(file, reason)` — files that didn't evaluate cleanly. Shown as-is
    /// rather than dropped (vision pillar #3: no dead ends, no silent
    /// partial results).
    failures: Vec<(std::path::PathBuf, String)>,
}

pub struct WindowRulesModule {
    rules: Vec<Rule>,
    /// Sharing's list of apps hidden when sharing, changed and not applied:
    /// their classes, in order. `None` while it is what the rules say.
    hide_draft: Option<Vec<String>>,
    /// Sharing's "Add an app" dialog, while it is open.
    hide_dialog: Option<HideDialog>,
    /// Why the last Apply of that list could not be saved: said on Sharing,
    /// where it was pressed, not only in this page's banner.
    hide_failed: Option<String>,
    /// Workspace→monitor pins. Held beside `rules` rather than inside a
    /// `storage::Rules` so the list operations below can keep indexing one
    /// flat Vec; the two are recombined on save.
    workspace_rules: Vec<WorkspaceRule>,
    /// Layer rules — blur behind a bar, a launcher, the notifications
    /// Setup adds. Edited in their own section; a flat list like the pins,
    /// since a layer rule has one effect and order is not offered.
    layer_rules: Vec<hyprforge_windowrules::LayerRule>,
    draft: Option<RuleDraft>,
    /// Which Hyprland config the user has. `None` of the non-`Lua` variants
    /// can be served by inserting a require line, so this gates the whole
    /// setup flow rather than being a detail inside it.
    config: HyprConfig,
    /// Only meaningful when `config` is [`HyprConfig::Lua`].
    setup_plan: SetupPlan,
    /// Collapsed by default — the raw Hyprland vocabulary (move/size
    /// expressions, per-state opacity, xwayland matching) is the power-user
    /// surface, kept out of the way of "float Discord" (vision pillar #1).
    show_advanced: bool,
    /// Monitors to choose from when pinning a workspace. Empty until the
    /// `hyprctl` read returns, or if it fails — the pin's monitor is then
    /// simply not selectable, which beats blocking the whole section.
    monitors: Vec<Monitor>,
    /// The open-window picker, when it's showing. `None` means closed, which
    /// is distinct from `Some(Loading)` — the panel has to be on screen while
    /// the `hyprctl` call is in flight or the button looks dead.
    picker: Option<PickerState>,
    error: Option<String>,
    status: Option<String>,
    /// `None` when no import is in progress or under review.
    import_review: Option<ImportState>,
    /// Why the stored rules couldn't be read, if they couldn't. While set,
    /// the module refuses to write anything — an unreadable store is not an
    /// empty one, and saving over it would destroy what's really there.
    store_unreadable: Option<String>,
    /// The row whose Delete is armed, if any.
    ///
    /// Deleting rewrites the config immediately and there's nothing to undo
    /// it with, so it takes two presses (vision pillar #4: destructive
    /// actions are confirmed or reversible). A window rule is a page of
    /// fields to reconstruct from memory, which makes an accidental click
    /// far more expensive here than a mis-click usually is.
    pending_delete: Option<PendingDelete>,
    /// A row being dragged to a new place: `(from, over)`.
    drag: Option<(usize, usize)>,
    /// The installed apps, so a rule names `com.github.hluk.copyq` as
    /// CopyQ. Empty until the background read returns, and then the
    /// rows read the class itself — the same words they had before.
    apps: std::sync::Arc<hyprforge_mime::MimeDb>,
    /// What each class came to, asked once: "is a program by this name
    /// on `$PATH`" is a directory search, and `view` runs on every hover.
    /// Cleared when `apps` arrives, since the answers change with it.
    known: std::cell::RefCell<std::collections::HashMap<String, super::rule_summary::Known>>,
}

/// Reads the installed apps off the UI thread: every desktop entry on
/// the machine is a few hundred small files.
fn load_apps() -> Task<Message> {
    Task::perform(
        async {
            tokio::task::spawn_blocking(hyprforge_mime::MimeDb::load).await.unwrap_or_default()
        },
        |db| Message::AppsLoaded(std::sync::Arc::new(db)),
    )
}

/// Space kept free at a rule row's end for the Edit and Delete that
/// appear over it on hover.
const ROW_ACTIONS_WIDTH: f32 = 140.0;

/// How wide the rule editor grows at 100%: narrow enough that a label and
/// its control read as one row.
const RULE_EDITOR_WIDTH: f32 = 520.0;

/// [`RULE_EDITOR_WIDTH`] at `scale`, because the controls in it grow with
/// the font scale and a cap that did not would squeeze them.
fn rule_editor_width(scale: FontScale) -> f32 {
    scale.apply(RULE_EDITOR_WIDTH)
}

/// Moves `items[from]` to `to`, as a drop on row `to` means: dragged down,
/// it lands below that row; dragged up, above it. `false` when nothing
/// moved — the same place, or an index past the end.
fn reorder<T>(items: &mut Vec<T>, from: usize, to: usize) -> bool {
    if from == to || from >= items.len() || to >= items.len() {
        return false;
    }
    let item = items.remove(from);
    items.insert(to, item);
    true
}

/// Which row is waiting on a delete confirmation. One field for both lists
/// so arming a rule disarms a pin and vice versa — two independent armed
/// rows on screen at once would be its own kind of confusing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingDelete {
    Rule(usize),
    WorkspacePin(usize),
    LayerRule(usize),
}

/// Shown against an import candidate that duplicates something already
/// stored. A duplicate window rule isn't just clutter — rules are ordered
/// and later ones override earlier ones, so a second copy changes what
/// actually applies.
fn already_imported_note<'a>(scale: FontScale) -> Element<'a, Message> {
    scaled_text(
        "Already in your rules — importing it again would apply it twice.",
        12.0,
        scale,
    )
    .color(hyprforge_ui::theme::warning())
    .into()
}

/// Shown against a candidate whose original call used keys this importer
/// does not model.
///
/// Says what will happen rather than that something went wrong: the rule
/// is still worth importing, it just comes back *wider* than it was
/// written, so the hand-written line has to stay. Without this the
/// review screen showed a widened rule as a clean import.
fn dropped_keys_note<'a>(dropped: &[String], scale: FontScale) -> Element<'a, Message> {
    scaled_text(
        format!(
            "Can't read {} yet, so your original line is kept as well. \
             Delete it by hand once you're happy with the imported rule.",
            dropped.join(", ")
        ),
        12.0,
        scale,
    )
    .color(hyprforge_ui::theme::warning())
    .into()
}

/// Where the window picker is in its one-shot load.
/// An open app offered in Sharing's "Add an app" dialog: its class, and
/// what it is called — the installed app's name when one is known, else
/// its window's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenApp {
    pub class: String,
    pub label: String,
}

impl std::fmt::Display for OpenApp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

/// Sharing's "Apps hidden when sharing" dialog: its own copy of the list,
/// so Cancel can drop what was done in it, and the open apps to add from.
struct HideDialog {
    picker: PickerState,
    list: Vec<String>,
}

enum PickerState {
    Loading,
    Loaded(Vec<Client>),
    /// Hyprland isn't running, or `hyprctl` isn't installed. Not an error
    /// dialog: the class and title fields still work by hand, so this is a
    /// note in the panel and nothing more (vision pillar #3 — the dead end
    /// would be a modal you can't get past to type the class yourself).
    Unavailable(String),
}

impl WindowRulesModule {
    /// Whether the stored rules would not parse.
    pub(crate) fn settings_unreadable(&self) -> bool {
        self.store_unreadable.is_some()
    }

    /// What the offscreen render shows of the rule form: a new rule with
    /// every advanced section open. Invented, and sets nothing on disk.
    #[cfg(test)]
    pub(crate) fn render_fixture_editor(&mut self) {
        self.draft = Some(RuleDraft::default());
        self.show_advanced = true;
    }

    /// The render's other half: a workspace pin and a layer rule on a
    /// monitor that exists only here. Neither is saved.
    #[cfg(test)]
    pub(crate) fn render_fixture_lists(&mut self) {
        self.draft = None;
        // Only the two sections below the rules are of interest here, and
        // the rules are whatever this machine's config held.
        self.rules.clear();
        self.monitors = vec![Monitor { name: "DP-2".into(), description: "Dell Inc. Dell U2723QE".into() }];
        self.workspace_rules = vec![WorkspaceRule {
            workspace: "3".into(),
            monitor: self.monitors[0].rule_selector(),
            default: true,
            persistent: false,
        }];
        self.layer_rules = vec![hyprforge_windowrules::LayerRule {
            name: "layer-waybar".into(),
            enabled: true,
            namespace: "^waybar$".into(),
            blur: Some(true),
        }];
    }

    pub fn new() -> (Self, Task<Message>) {
        // A failure here must never look like "you have no rules": that
        // reading is what turns one bad parse into a wiped store on the next
        // save.
        let (stored, store_unreadable) = match hyprforge_windowrules::storage::load(
            &hyprforge_core::paths::window_rules_toml_path(),
        ) {
            Ok(stored) => (stored, None),
            Err(e) => (Default::default(), Some(e.to_string())),
        };
        let (rules, workspace_rules, layer_rules) =
            (stored.rules, stored.workspace_rules, stored.layer_rules);
        let setup = lua_setup::bootstrap(
            &hyprforge_core::paths::hypr_config_dir(),
            &hyprforge_core::paths::hyprland_lua_path(),
            lua_setup::ModuleSetup {
                require_line: hyprforge_windowrules::setup::REQUIRE_LINE,
                placement: hyprforge_windowrules::setup::PLACEMENT,
                generated: (
                    hyprforge_core::paths::window_rules_lua_path(),
                    hyprforge_windowrules::codegen::generate(&[], &[]),
                ),
            },
        );
        let (config, setup_plan, error) = (setup.config, setup.plan, setup.error);
        (
            WindowRulesModule {
                rules,
                workspace_rules,
                layer_rules,
                draft: None,
                config,
                setup_plan,
                show_advanced: false,
                monitors: Vec::new(),
                picker: None,
                error,
                status: None,
                import_review: None,
                store_unreadable,
                pending_delete: None,
                drag: None,
                apps: Default::default(),
                known: Default::default(),
                hide_draft: None,
                hide_dialog: None,
                hide_failed: None,
            },
            Task::batch([
                // Read the monitors up front: the workspace-pin dropdown
                // needs them, and a failure here is silent by design — the
                // section still lists existing pins, it just can't offer
                // new monitors.
                Task::perform(load_monitors(), Message::MonitorsLoaded),
                load_apps(),
            ]),
        )
    }

    /// Applies `f` to the open draft, if there is one. Keeps the ~19 field
    /// -edit message arms to one line each.
    /// Applies `f` to the pin at `index`, then persists.
    ///
    /// A blank pin is legitimate mid-edit — you add a row before you've typed
    /// a workspace into it — so an incomplete one is saved as-is and simply
    /// skipped by the codegen rather than blocking the save.
    fn edit_pin(&mut self, index: usize, f: impl FnOnce(&mut WorkspaceRule)) -> Task<Message> {
        let Some(pin) = self.workspace_rules.get_mut(index) else {
            return Task::none();
        };
        f(pin);
        self.save_and_maybe_reload()
    }

    /// Applies `f` to the layer rule at `index`, then persists — saved
    /// mid-edit like a pin, since a rule with no namespace yet is skipped
    /// by the codegen rather than written half-made.
    fn edit_layer(&mut self, index: usize, f: impl FnOnce(&mut hyprforge_windowrules::LayerRule)) -> Task<Message> {
        let Some(rule) = self.layer_rules.get_mut(index) else {
            return Task::none();
        };
        f(rule);
        self.save_and_maybe_reload()
    }

    /// Both rule kinds as storage and codegen want them. The module keeps
    /// them apart while editing because only window rules are reorderable.
    fn stored_rules(&self) -> hyprforge_windowrules::storage::Rules {
        hyprforge_windowrules::storage::Rules {
            rules: self.rules.clone(),
            workspace_rules: self.workspace_rules.clone(),
            layer_rules: self.layer_rules.clone(),
        }
    }

    /// The window at `index` in the picker's loaded list, if the picker is
    /// still showing that list. Indices are only meaningful against the
    /// snapshot they were rendered from.
    fn picked_client(&self, index: usize) -> Option<&Client> {
        match &self.picker {
            Some(PickerState::Loaded(clients)) => clients.get(index),
            _ => None,
        }
    }

    fn edit_draft(&mut self, f: impl FnOnce(&mut RuleDraft)) -> Task<Message> {
        if let Some(d) = &mut self.draft {
            f(d);
        }
        Task::none()
    }

    /// Writes the draft into the list; `false` when it was refused, so the
    /// caller has nothing to save.
    fn commit_draft(&mut self) -> bool {
        let Some(draft) = self.draft.take() else {
            return false;
        };
        // An index outside the list is refused, never written over whatever
        // sits there now — `reload_store` keeps it current, this is the
        // backstop.
        if draft.editing_index.is_some_and(|i| i >= self.rules.len()) {
            self.error = Some("Not saved — the rule being edited is no longer in the list.".into());
            return false;
        }
        // Taken before the draft is consumed, and by the same rule the
        // preview used, so what the user was shown is what gets written.
        let name = self.name_for(&draft);
        let editing_index = draft.editing_index;
        let enabled = !draft.disabled;
        let (matcher, effects) = draft.into_matcher_effects();
        match editing_index.and_then(|i| self.rules.get_mut(i)) {
            Some(rule) => {
                rule.enabled = enabled;
                rule.matcher = matcher;
                rule.effects = effects;
            }
            None => {
                self.rules.push(Rule {
                    name,
                    enabled,
                    matcher,
                    effects,
                });
            }
        }
        true
    }

    /// Re-reads `window-rules.toml` after the Set up page changed it —
    /// notification blur adds layer rules, and a save from here writes
    /// the whole file from what was loaded. Unreadable stays unreadable:
    /// the lists empty and every save refused, as in `new`.
    ///
    /// An open edit is re-pointed at its rule by name: its `editing_index`
    /// is a position in the list as it was, and left alone after a reload
    /// that moved rules, Save wrote over a different rule (or indexed past
    /// the end). A rule that is gone closes the editor.
    pub fn reload_store(&mut self) {
        let editing = self
            .draft
            .as_ref()
            .and_then(|d| d.editing_index)
            .and_then(|i| self.rules.get(i))
            .map(|r| r.name.clone());
        match hyprforge_windowrules::storage::load(&hyprforge_core::paths::window_rules_toml_path()) {
            Ok(stored) => {
                self.rules = stored.rules;
                self.workspace_rules = stored.workspace_rules;
                self.layer_rules = stored.layer_rules;
                self.store_unreadable = None;
            }
            Err(e) => {
                self.rules = Vec::new();
                self.workspace_rules = Vec::new();
                self.layer_rules = Vec::new();
                self.store_unreadable = Some(e.to_string());
            }
        }
        self.pending_delete = None;
        if let Some(name) = editing {
            match self.rules.iter().position(|r| r.name == name) {
                Some(i) => {
                    if let Some(d) = &mut self.draft {
                        d.editing_index = Some(i);
                    }
                }
                None => {
                    self.draft = None;
                    self.status =
                        Some("The rule being edited was removed, so the edit was closed.".into());
                }
            }
        }
    }

    /// Writes the canonical TOML, or reports why it couldn't.
    ///
    /// Split out so a caller about to do something irreversible can find out
    /// whether the store is safely on disk *first* — see
    /// [`Message::ImportConfirm`].
    fn persist(&mut self) -> Result<(), String> {
        // If the file couldn't be parsed, the in-memory lists mean "unknown",
        // not "none", and writing them would replace what's really there.
        if let Some(reason) = &self.store_unreadable {
            let message = format!(
                "Not saving — your window-rules.toml couldn't be read, and \
                 overwriting it would lose whatever is in it. ({reason})"
            );
            self.error = Some(message.clone());
            return Err(message);
        }
        hyprforge_windowrules::storage::save(
            &hyprforge_core::paths::window_rules_toml_path(),
            &self.stored_rules(),
        )
        .map_err(|e| {
            self.error = Some(e.to_string());
            e.to_string()
        })
    }

    fn save_and_maybe_reload(&mut self) -> Task<Message> {
        if self.persist().is_err() {
            return Task::none();
        }
        // Without a Lua config there is nothing to source the generated file
        // from, so reloading would be a no-op dressed up as success. The TOML
        // is still saved — rules authored now take effect as soon as this
        // is resolved (informational notice only, nothing to click).
        if !matches!(self.config, HyprConfig::Lua(_)) {
            self.error = None;
            self.status = Some("Saved. Rules take effect once Hyprland setup is finished — see above.".to_string());
            return Task::none();
        }
        // The require line is installed automatically on open; this only
        // retries if that attempt failed (e.g. a transient permission
        // issue) rather than asking the user to confirm anything.
        if self.setup_plan != SetupPlan::AlreadyPresent {
            match hyprforge_windowrules::setup::install(&hyprforge_core::paths::hyprland_lua_path()) {
                Ok(plan) => self.setup_plan = plan,
                Err(e) => {
                    self.error = Some(e.to_string());
                    return Task::none();
                }
            }
        }
        Task::perform(regenerate_and_reload(self.stored_rules()), Message::Reloaded)
    }

    /// The recovery banner for the two config shapes the require-line flow
    /// can't serve. Never blocks rule editing — rules still save to TOML and
    /// activate once setup is done (vision pillar #3: no dead ends).
    ///
    /// `Missing` normally never reaches here — `new()` creates a minimal
    /// `hyprland.lua` automatically — so seeing it means that attempt
    /// failed; the reason is already in `self.error`, shown generically
    /// above this.
    fn setup_notice(&self, scale: FontScale) -> Option<Element<'_, Message>> {
        crate::modules::setup_notice::setup_notice(&self.config, "rules", scale)
    }
}

/// The class of a rule that only hides an app when sharing — matched on its
/// class alone, and doing nothing else — which is what Sharing's list
/// holds. A rule that hides a window *and* does something more is the
/// Window rules page's, and not listed: removing it from here would take
/// the rest of it too.
fn hide_only_class(rule: &Rule) -> Option<&str> {
    let only_class = Matcher { class: rule.matcher.class.clone(), ..Matcher::default() };
    let only_hide = Effects { no_screen_share: Some(true), ..Effects::default() };
    (rule.enabled && rule.matcher == only_class && rule.effects == only_hide)
        .then_some(rule.matcher.class.as_deref())
        .flatten()
}

/// Sharing's "Hidden when sharing" list: apps whose windows a screen share
/// or a recording shows as black, kept as window rules
/// (`no_screen_share`). Changes wait for Sharing's Apply.
impl WindowRulesModule {
    /// The classes of the apps hidden, as the rules on disk say.
    fn stored_hidden(&self) -> Vec<String> {
        self.rules.iter().filter_map(hide_only_class).map(str::to_string).collect()
    }

    /// The classes of the apps hidden, as the page shows them.
    pub(crate) fn hidden_apps(&self) -> Vec<String> {
        self.hide_draft.clone().unwrap_or_else(|| self.stored_hidden())
    }

    fn set_hidden(&mut self, list: Vec<String>) {
        self.hide_draft = (list != self.stored_hidden()).then_some(list);
    }

    /// How many apps were added or taken off and not applied.
    pub(crate) fn hidden_change_count(&self) -> usize {
        let Some(draft) = &self.hide_draft else { return 0 };
        let stored = self.stored_hidden();
        draft.iter().filter(|c| !stored.contains(c)).count() + stored.iter().filter(|c| !draft.contains(c)).count()
    }

    /// What an app is called: the installed app's name, else its class's
    /// last part with its first letter raised — `org.keepassxc.KeePassXC`
    /// is "KeePassXC", `signal` is "Signal".
    fn app_label(&self, class: &str) -> String {
        self.apps.app_for_window(class).map(|app| app.name.clone()).unwrap_or_else(|| class_label(class))
    }

    /// Sharing's one row: what is hidden, and Manage. One row whatever the
    /// list holds, so adding an app never pushes the rows under it down —
    /// the list itself is in the dialog. Over an unreadable
    /// `window-rules.toml` it says so instead: "None" there would claim no
    /// app is hidden.
    pub(crate) fn hidden_row(&self, scale: FontScale) -> Element<'_, Message> {
        if self.store_unreadable.is_some() {
            return hyprforge_ui::widgets::SettingRow::new(HIDE_UNREADABLE_RULES, scale)
                .hint(meta_text("Nothing here can be changed until it reads again", 13.0, scale))
                .into();
        }
        let names: Vec<String> = self.hidden_apps().iter().map(|class| self.app_label(class)).collect();
        // A refused save is said where the list is, and the list still waits.
        let hint = match &self.hide_failed {
            Some(why) => format!("Couldn't save: {why}"),
            None => hidden_summary(&names),
        };
        hyprforge_ui::widgets::SettingRow::new(HIDE_LABEL, scale)
            .hint(meta_text(hint, 13.0, scale))
            .waiting(self.hidden_change_count() > 0)
            .control(secondary_button(if names.is_empty() { "Add an app" } else { "Manage" }).on_press(Message::OpenHide))
            .into()
    }

    pub(crate) fn hide_dialog_open(&self) -> bool {
        self.hide_dialog.is_some()
    }

    /// "Apps hidden when sharing": the dropdown that adds an open app first,
    /// then the list with a Remove on each. The dropdown is above the list,
    /// so an app added lands at the list's end and nothing moves under the
    /// pointer. Done takes the list to Sharing, still waiting for Apply.
    pub(crate) fn hide_dialog(&self, scale: FontScale) -> Option<crate::dialog::OpenDialog<'_, Message>> {
        let dialog = self.hide_dialog.as_ref()?;
        let mut card = hyprforge_ui::widgets::FormDialog::new(HIDE_DIALOG_TITLE, Message::HideCancel);
        let add: Element<'_, Message> = match &dialog.picker {
            PickerState::Loading => meta_text("Reading the open windows\u{2026}", 13.0, scale).into(),
            PickerState::Unavailable(_) => meta_text(HIDE_UNREADABLE, 13.0, scale).into(),
            PickerState::Loaded(clients) => {
                let apps = self.addable(clients, &dialog.list);
                if apps.is_empty() {
                    meta_text(HIDE_NOTHING_OPEN, 13.0, scale).into()
                } else {
                    hyprforge_ui::widgets::dropdown_saying(
                        apps,
                        None::<OpenApp>,
                        "Choose an open app",
                        Message::HideChosen,
                        ControlWidth::L,
                        scale,
                    )
                }
            }
        };
        card = card.row(
            hyprforge_ui::widgets::SettingRow::new("Add an app", scale)
                .hint(meta_text(HIDE_NOTE, 13.0, scale))
                .control(add),
        );
        if dialog.list.is_empty() {
            card = card.row(hyprforge_ui::widgets::SettingRow::new("No apps are hidden", scale));
        }
        let stored = self.stored_hidden();
        for class in &dialog.list {
            card = card.row(
                hyprforge_ui::widgets::SettingRow::new(self.app_label(class), scale)
                    .waiting(!stored.contains(class))
                    .control(secondary_button("Remove").on_press(Message::Unhide(class.clone()))),
            );
        }
        let changed = dialog.list != self.hidden_apps();
        card = card.verb("Done", changed.then_some(Message::HideConfirm));
        Some(crate::dialog::OpenDialog::new(card))
    }

    /// The open apps the dialog offers: one per class, by name, none
    /// already on `list`.
    fn addable(&self, clients: &[Client], list: &[String]) -> Vec<OpenApp> {
        let mut apps: Vec<OpenApp> = Vec::new();
        for client in clients {
            let class = client.class.trim();
            if class.is_empty() || list.iter().any(|c| c == class) || apps.iter().any(|a| a.class == class) {
                continue;
            }
            apps.push(OpenApp { class: class.to_string(), label: self.app_label(class) });
        }
        apps.sort_by_key(|a| a.label.to_lowercase());
        apps
    }
}

/// What Sharing's row says is hidden: "None", the names, or the first
/// three and how many more — never so long it wraps to a second line.
fn hidden_summary(names: &[String]) -> String {
    match names {
        [] => "None".to_string(),
        [one] => one.clone(),
        [a, b] => format!("{a} and {b}"),
        [a, b, c] => format!("{a}, {b} and {c}"),
        [a, b, c, rest @ ..] => format!("{a}, {b}, {c} and {} more", rest.len()),
    }
}

/// A class as a name, for an app the installed apps do not name.
fn class_label(class: &str) -> String {
    let last = class.rsplit('.').next().unwrap_or(class);
    let mut chars = last.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => class.to_string(),
    }
}

/// Sharing's row and its dialog, and what hiding does.
const HIDE_LABEL: &str = "Apps hidden when sharing";
const HIDE_UNREADABLE_RULES: &str = "Couldn't read your window rules";
const HIDE_NOTE: &str = "Its windows show as black to the people watching";
const HIDE_DIALOG_TITLE: &str = "Apps hidden when sharing";
const HIDE_NOTHING_OPEN: &str = "Open the app first, then add it here.";
const HIDE_UNREADABLE: &str = "Couldn't read the open windows. Open the app, then try again.";

#[cfg(test)]
impl WindowRulesModule {
    /// Two apps hidden when sharing, for Sharing's pictures.
    pub(crate) fn render_fixture_hidden(&mut self) {
        let hide = |class: &str| Rule {
            name: format!("hide-{class}"),
            enabled: true,
            matcher: Matcher { class: Some(class.into()), ..Matcher::default() },
            effects: Effects { no_screen_share: Some(true), ..Effects::default() },
        };
        self.rules = vec![hide("org.keepassxc.KeePassXC"), hide("signal")];
        self.hide_draft = None;
        self.hide_dialog = None;
    }

    /// The same, with the dialog open and Discord just added in it.
    pub(crate) fn render_fixture_hide_dialog(&mut self) {
        self.render_fixture_hidden();
        let open = |class: &str, title: &str| Client { class: class.into(), title: title.into(), mapped: true, ..Default::default() };
        self.hide_dialog = Some(HideDialog {
            picker: PickerState::Loaded(vec![
                open("discord", "Discord"),
                open("com.mitchellh.ghostty", "~"),
                open("org.keepassxc.KeePassXC", "Passwords"),
            ]),
            list: vec!["org.keepassxc.KeePassXC".into(), "signal".into(), "discord".into()],
        });
    }
}

impl WindowRulesModule {
    /// What the machine knows about the app behind `class`, cached.
    ///
    /// Until the installed apps have been read nothing is claimed
    /// missing: an empty database would call every rule's app gone.
    fn known(&self, class: &str) -> super::rule_summary::Known {
        use super::rule_summary::Known;
        if let Some(app) = self.apps.app_for_window(class) {
            return Known::Named(app.name.clone());
        }
        if self.apps.all_apps().is_empty() {
            return Known::Unnamed;
        }
        self.known
            .borrow_mut()
            .entry(class.to_string())
            .or_insert_with(|| {
                if hyprforge_mime::apps::on_path(class) || hyprforge_mime::apps::on_path(&class.to_lowercase()) {
                    Known::Unnamed
                } else {
                    Known::Missing
                }
            })
            .clone()
    }
}

impl SettingsModule for WindowRulesModule {
    type Message = Message;

    /// Add rule and Import, beside the title where they never scroll
    /// away — Keybinds' pair, in the same place. Gone while the editor or
    /// an import review has the page.
    fn header_actions(&self, _scale: FontScale) -> Option<Element<'_, Message>> {
        if self.draft.is_some() || self.import_review.is_some() {
            return None;
        }
        Some(
            row![
                secondary_button("Import from config").on_press(Message::ImportFromConfig),
                primary_button("Add rule").on_press(Message::Add),
            ]
            .spacing(spacing::SM)
            .into(),
        )
    }

    // No subtitle: it was the rule count, which the sidebar's badge
    // said — the same number twice, once in config type. The sidebar
    // draws no counts now.


    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Add => {
                self.draft = Some(RuleDraft::default());
                Task::none()
            }
            Message::Edit(i) => {
                if let Some(rule) = self.rules.get(i) {
                    self.draft = Some(RuleDraft::from_rule(i, rule));
                }
                Task::none()
            }
            Message::Delete(i) => {
                self.pending_delete = Some(PendingDelete::Rule(i));
                Task::none()
            }
            Message::DeleteConfirm(i) => {
                self.pending_delete = None;
                if i < self.rules.len() {
                    self.rules.remove(i);
                }
                self.save_and_maybe_reload()
            }
            Message::DeleteCancel => {
                self.pending_delete = None;
                Task::none()
            }
            Message::RowPressed(i) => {
                // Not while a delete waits on its answer: indices are what
                // the confirm refers to, and a reorder would move them.
                if self.pending_delete.is_none() && i < self.rules.len() {
                    self.drag = Some((i, i));
                }
                Task::none()
            }
            Message::RowEntered(i) => {
                if let Some((_, over)) = &mut self.drag {
                    *over = i;
                }
                Task::none()
            }
            Message::RowsLeft => {
                self.drag = None;
                Task::none()
            }
            Message::RowsReleased => match self.drag.take() {
                Some((from, over)) if from == over => self.update(Message::Edit(from)),
                Some((from, over)) => {
                    if reorder(&mut self.rules, from, over) {
                        self.save_and_maybe_reload()
                    } else {
                        Task::none()
                    }
                }
                None => Task::none(),
            },
            Message::DraftEnabled(v) => self.edit_draft(|d| d.disabled = !v),
            // Every draft field edit is the same shape: mutate the draft if
            // one is open, never re-render anything else.
            Message::DraftClass(v) => self.edit_draft(|d| d.class = v),
            Message::DraftTitle(v) => self.edit_draft(|d| d.title = v),
            Message::DraftInitialClass(v) => self.edit_draft(|d| d.initial_class = v),
            Message::DraftInitialTitle(v) => self.edit_draft(|d| d.initial_title = v),
            Message::DraftFullscreen(v) => self.edit_draft(|d| d.fullscreen = v),
            Message::DraftFloating(v) => self.edit_draft(|d| d.floating = v),
            Message::DraftXwayland(v) => self.edit_draft(|d| d.xwayland = v),
            Message::DraftMatchTag(v) => self.edit_draft(|d| d.match_tag = v),
            Message::DraftContent(v) => self.edit_draft(|d| d.content = v),
            Message::DraftWorkspace(v) => self.edit_draft(|d| d.workspace = v),
            Message::DraftWorkspaceSilent(v) => self.edit_draft(|d| d.workspace_silent = v),
            Message::DraftTag(v) => self.edit_draft(|d| d.tag = v),
            Message::DraftFloat(v) => self.edit_draft(|d| d.float = v),
            Message::DraftNoBlur(v) => self.edit_draft(|d| d.no_blur = v),
            Message::DraftRounding(v) => self.edit_draft(|d| d.rounding = v),
            Message::DraftBorderColor(v) => self.edit_draft(|d| d.border_color = v),
            Message::DraftMoveX(v) => self.edit_draft(|d| d.move_x = v),
            Message::DraftMoveY(v) => self.edit_draft(|d| d.move_y = v),
            Message::DraftSizeW(v) => self.edit_draft(|d| d.size_w = v),
            Message::DraftSizeH(v) => self.edit_draft(|d| d.size_h = v),
            Message::DraftOpacityActive(v) => self.edit_draft(|d| d.opacity_active = v),
            Message::DraftOpacityInactive(v) => self.edit_draft(|d| d.opacity_inactive = v),
            Message::DraftOpacityFullscreen(v) => self.edit_draft(|d| d.opacity_fullscreen = v),
            Message::DraftOpacityOverride(v) => self.edit_draft(|d| d.opacity_override = v),
            Message::DraftOpaque(v) => self.edit_draft(|d| d.opaque = v),
            Message::DraftNoAnim(v) => self.edit_draft(|d| d.no_anim = v),
            Message::DraftNoFocus(v) => self.edit_draft(|d| d.no_focus = v),
            Message::DraftStayFocused(v) => self.edit_draft(|d| d.stay_focused = v),
            Message::DraftDimAround(v) => self.edit_draft(|d| d.dim_around = v),
            Message::DraftKeepAspectRatio(v) => self.edit_draft(|d| d.keep_aspect_ratio = v),
            Message::DraftBorderSize(v) => self.edit_draft(|d| d.border_size = v),
            Message::DraftMinW(v) => self.edit_draft(|d| d.min_w = v),
            Message::DraftMinH(v) => self.edit_draft(|d| d.min_h = v),
            Message::DraftMaxW(v) => self.edit_draft(|d| d.max_w = v),
            Message::DraftMaxH(v) => self.edit_draft(|d| d.max_h = v),
            Message::DraftAnimation(v) => self.edit_draft(|d| d.animation = v),
            Message::DraftIdleInhibit(c) => self.edit_draft(|d| d.idle_inhibit = c.mode),
            Message::DraftTile(v) => self.edit_draft(|d| d.tile = v),
            Message::DraftFullscreenEffect(v) => self.edit_draft(|d| d.fullscreen_effect = v),
            Message::DraftMaximize(v) => self.edit_draft(|d| d.maximize = v),
            Message::DraftPin(v) => self.edit_draft(|d| d.pin = v),
            Message::DraftCenter(v) => self.edit_draft(|d| d.center = v),
            Message::DraftNoInitialFocus(v) => self.edit_draft(|d| d.no_initial_focus = v),
            Message::DraftMonitor(c) => self.edit_draft(|d| d.monitor = c.selector),
            Message::DraftSuppressEvent(v) => self.edit_draft(|d| d.suppress_event = v),
            Message::DraftGroup(v) => self.edit_draft(|d| d.group = v),
            Message::DraftNoCloseFor(v) => self.edit_draft(|d| d.no_close_for = v),
            Message::OpenHide => {
                self.hide_dialog = Some(HideDialog { picker: PickerState::Loading, list: self.hidden_apps() });
                Task::perform(load_clients(), Message::HideClientsLoaded)
            }
            Message::HideClientsLoaded(result) => {
                // Dropped if the dialog closed while the call was out.
                if let Some(dialog) = &mut self.hide_dialog {
                    dialog.picker = match result {
                        Ok(clients) => PickerState::Loaded(clients),
                        Err(e) => PickerState::Unavailable(e),
                    };
                }
                Task::none()
            }
            Message::HideChosen(app) => {
                if let Some(dialog) = &mut self.hide_dialog {
                    if !dialog.list.contains(&app.class) {
                        dialog.list.push(app.class);
                    }
                }
                Task::none()
            }
            Message::Unhide(class) => {
                if let Some(dialog) = &mut self.hide_dialog {
                    dialog.list.retain(|c| *c != class);
                }
                Task::none()
            }
            Message::HideCancel => {
                self.hide_dialog = None;
                Task::none()
            }
            Message::HideConfirm => {
                // Nothing changed: Done cannot be pressed, and Enter does
                // nothing rather than closing the dialog as if it had.
                let current = self.hidden_apps();
                let Some(dialog) = self.hide_dialog.take_if(|d| d.list != current) else {
                    return Task::none();
                };
                self.set_hidden(dialog.list);
                Task::none()
            }
            Message::DiscardHidden => {
                self.hide_draft = None;
                Task::none()
            }
            Message::ApplyHidden => {
                let Some(wanted) = self.hide_draft.clone() else {
                    return Task::none();
                };
                let before = self.rules.clone();
                let stored = self.stored_hidden();
                // An app taken off the list loses its rule; the others are
                // left where they are, so no rule moves (order decides).
                self.rules.retain(|rule| !hide_only_class(rule).is_some_and(|class| !wanted.contains(&class.to_string())));
                for class in wanted.iter().filter(|c| !stored.contains(c)) {
                    let existing: Vec<String> = self.rules.iter().map(|r| r.name.clone()).collect();
                    self.rules.push(Rule {
                        name: generate_rule_name(&format!("hide {class}"), &existing),
                        enabled: true,
                        matcher: Matcher { class: Some(class.clone()), ..Matcher::default() },
                        effects: Effects { no_screen_share: Some(true), ..Effects::default() },
                    });
                }
                // Saved first, so a refusal (an unreadable file, a disk that
                // will not take it) puts the rules back and keeps the list
                // waiting, said on Sharing.
                if let Err(why) = self.persist() {
                    self.rules = before;
                    self.hide_failed = Some(why);
                    return Task::none();
                }
                self.hide_failed = None;
                self.hide_draft = None;
                self.save_and_maybe_reload()
            }
            Message::OpenPicker => {
                self.picker = Some(PickerState::Loading);
                Task::perform(load_clients(), Message::ClientsLoaded)
            }
            Message::ClosePicker => {
                self.picker = None;
                Task::none()
            }
            Message::ClientsLoaded(result) => {
                // Dropped entirely if the picker was closed while the call
                // was in flight — reopening it starts a fresh load, and
                // letting this land would put the old list under the new
                // spinner.
                if self.picker.is_some() {
                    self.picker = Some(match result {
                        Ok(clients) => PickerState::Loaded(clients),
                        Err(e) => PickerState::Unavailable(e),
                    });
                }
                Task::none()
            }
            Message::PickClass(i) => {
                let class = self.picked_client(i).map(|c| c.class.clone());
                match class {
                    Some(class) => self.edit_draft(|d| d.class = class),
                    None => Task::none(),
                }
            }
            Message::PickTitle(i) => {
                let title = self.picked_client(i).map(|c| c.title.clone());
                match title {
                    Some(title) => self.edit_draft(|d| d.title = title),
                    None => Task::none(),
                }
            }
            Message::AppsLoaded(apps) => {
                self.apps = apps;
                self.known.borrow_mut().clear();
                Task::none()
            }
            Message::MonitorsLoaded(monitors) => {
                self.monitors = monitors;
                Task::none()
            }
            Message::AddWorkspacePin => {
                self.workspace_rules.push(WorkspaceRule::default());
                Task::none()
            }
            Message::DeleteWorkspacePin(i) => {
                self.pending_delete = Some(PendingDelete::WorkspacePin(i));
                Task::none()
            }
            Message::DeleteWorkspacePinConfirm(i) => {
                self.pending_delete = None;
                if i < self.workspace_rules.len() {
                    self.workspace_rules.remove(i);
                    return self.save_and_maybe_reload();
                }
                Task::none()
            }
            Message::PinWorkspace(i, v) => self.edit_pin(i, |p| p.workspace = v),
            Message::PinMonitor(i, choice) => self.edit_pin(i, |p| p.monitor = choice.selector),
            Message::PinDefault(i, v) => self.edit_pin(i, |p| p.default = v),
            Message::PinPersistent(i, v) => self.edit_pin(i, |p| p.persistent = v),
            Message::AddLayerRule => {
                // A stable name now, as a window rule gets one: it is how
                // anything — Setup included — finds this rule again.
                let existing: Vec<String> = self
                    .rules
                    .iter()
                    .map(|r| r.name.clone())
                    .chain(self.layer_rules.iter().map(|r| r.name.clone()))
                    .collect();
                self.layer_rules.push(hyprforge_windowrules::LayerRule {
                    name: generate_rule_name("layer", &existing),
                    enabled: true,
                    namespace: String::new(),
                    // Blur is the one effect a layer rule has here, so a
                    // new one is for it.
                    blur: Some(true),
                });
                Task::none()
            }
            Message::DeleteLayerRule(i) => {
                self.pending_delete = Some(PendingDelete::LayerRule(i));
                Task::none()
            }
            Message::DeleteLayerRuleConfirm(i) => {
                self.pending_delete = None;
                if i < self.layer_rules.len() {
                    self.layer_rules.remove(i);
                    return self.save_and_maybe_reload();
                }
                Task::none()
            }
            Message::LayerNamespace(i, v) => self.edit_layer(i, |r| r.namespace = v),
            Message::LayerBlur(i, v) => self.edit_layer(i, |r| r.blur = Some(v)),
            Message::LayerEnabled(i, v) => self.edit_layer(i, |r| r.enabled = v),
            Message::ToggleAdvanced => {
                self.show_advanced = !self.show_advanced;
                Task::none()
            }
            Message::DraftSave => {
                // A draft that can't produce a working rule must not be
                // stored: an unmatched rule is skipped by codegen and an
                // unparseable field is dropped, either way leaving the user
                // with a rule that silently isn't what they wrote.
                if self.draft.as_ref().is_some_and(|d| !d.blockers().is_empty()) {
                    return Task::none();
                }
                if !self.commit_draft() {
                    return Task::none();
                }
                self.save_and_maybe_reload()
            }
            Message::DraftCancel => {
                self.draft = None;
                Task::none()
            }
            Message::Reloaded(Ok(())) => {
                self.status = Some("Saved and reloaded.".to_string());
                self.error = None;
                Task::none()
            }
            Message::Reloaded(Err(e)) => {
                self.error = Some(e);
                Task::none()
            }
            Message::ImportFromConfig => {
                self.import_review = Some(ImportState::Running);
                Task::perform(super::evaluate_user_config(), Message::ImportEvaluated)
            }
            Message::ImportEvaluated(result) => {
                let hyprforge_dir = hyprforge_core::paths::hypr_hyprforge_dir();
                let mut rules = Vec::new();
                let mut workspace_rules = Vec::new();
                for call in &result.calls {
                    // Hyprforge's own generated file is `require()`d from
                    // hyprland.lua too, so it gets evaluated right along
                    // with the user's own — excluded here, or every
                    // existing rule would show up as importable again.
                    if call.source_path.starts_with(&hyprforge_dir) {
                        continue;
                    }
                    if let Some(imported) =
                        hyprforge_windowrules::import::rule_from_call(&call.kind, &call.args)
                    {
                        let hyprforge_windowrules::import::ImportedRule {
                            matcher,
                            effects,
                            enabled,
                            dropped,
                        } = imported;
                        // Matched on the matcher alone: it's what decides
                        // which windows a rule claims, so a second rule with
                        // the same one is a duplicate however its effects
                        // have since been edited.
                        let already_imported =
                            self.rules.iter().any(|r| r.matcher == matcher);
                        rules.push(ImportCandidateRule {
                            matcher,
                            effects,
                            enabled,
                            checked: !already_imported,
                            already_imported,
                            dropped,
                            source_path: call.source_path.clone(),
                            line: call.line,
                        });
                    } else if let Some(rule) =
                        hyprforge_windowrules::import::workspace_rule_from_call(&call.kind, &call.args)
                    {
                        let dropped = rule.dropped.clone();
                        let rule = rule.rule;
                        let already_imported = self
                            .workspace_rules
                            .iter()
                            .any(|w| w.workspace.trim() == rule.workspace.trim());
                        workspace_rules.push(ImportCandidateWorkspaceRule {
                            rule,
                            dropped,
                            checked: !already_imported,
                            already_imported,
                            source_path: call.source_path.clone(),
                            line: call.line,
                        });
                    }
                }
                self.import_review = Some(ImportState::Ready(ImportReview {
                    rules,
                    workspace_rules,
                    failures: result.failures,
                }));
                Task::none()
            }
            Message::ImportToggleRule(i, checked) => {
                if let Some(ImportState::Ready(review)) = &mut self.import_review {
                    if let Some(candidate) = review.rules.get_mut(i) {
                        candidate.checked = checked;
                    }
                }
                Task::none()
            }
            Message::ImportToggleWorkspaceRule(i, checked) => {
                if let Some(ImportState::Ready(review)) = &mut self.import_review {
                    if let Some(candidate) = review.workspace_rules.get_mut(i) {
                        candidate.checked = checked;
                    }
                }
                Task::none()
            }
            Message::ImportCancel => {
                self.import_review = None;
                Task::none()
            }
            Message::ImportConfirm => {
                // Collected as we go, so removal only ever targets a line
                // that actually became a stored rule — never a checked
                // -but-somehow-not-added candidate.
                let mut to_remove: Vec<(std::path::PathBuf, usize)> = Vec::new();
                if let Some(ImportState::Ready(review)) = self.import_review.take() {
                    for candidate in review.rules.into_iter().filter(|c| c.checked) {
                        let existing: Vec<String> = self.rules.iter().map(|r| r.name.clone()).collect();
                        let label = candidate
                            .matcher
                            .class
                            .clone()
                            .or_else(|| candidate.matcher.title.clone())
                            .unwrap_or_else(|| "rule".to_string());
                        let name = generate_rule_name(&label, &existing);
                        // Only a rule that will really be regenerated
                        // earns the removal of its original. A rule whose
                        // matcher lost a key we don't model comes back
                        // *wider* than it was written — `class` kept,
                        // `workspace` dropped — so deleting the source
                        // line replaces a narrow rule with a broad one
                        // and nothing says it happened. Same gate
                        // hyprforge-shortcuts applies via `is_complete`.
                        if let (Some(line), true) = (candidate.line, candidate.dropped.is_empty()) {
                            to_remove.push((candidate.source_path.clone(), line));
                        }
                        self.rules.push(Rule {
                            name,
                            enabled: candidate.enabled,
                            matcher: candidate.matcher,
                            effects: candidate.effects,
                        });
                    }
                    for candidate in review.workspace_rules.into_iter().filter(|c| c.checked) {
                        // Same gate as the window rules above.
                        if let (Some(line), true) = (candidate.line, candidate.dropped.is_empty()) {
                            to_remove.push((candidate.source_path.clone(), line));
                        }
                        self.workspace_rules.push(candidate.rule);
                    }
                }
                // Order matters: the store has to be *on disk* before
                // anything is deleted from the user's config. Pushing onto
                // `self.rules` above is not "safely added" — it's an
                // in-memory Vec, and a failed write or a crash between there
                // and here would lose the rules with no copy anywhere. This
                // exact ordering cost a real user 37 hand-written binds in
                // the Shortcuts module.
                if self.persist().is_err() {
                    return Task::none();
                }
                // Best-effort from here: the entries are on disk, and
                // `remove_matched_lines` itself only ever removes a line
                // that still verifiably looks like the exact call it
                // recorded — see its doc comment for why that's safe to
                // not gate behind another confirmation.
                let _ = lua_setup::remove_matched_lines(&to_remove);
                self.save_and_maybe_reload()
            }
        }
    }

    fn view(&self, scale: FontScale) -> Element<'_, Message> {
        if let Some(draft) = &self.draft {
            return self.draft_view(draft, scale);
        }

        if let Some(state) = &self.import_review {
            return self.import_review_view(state, scale);
        }

        let mut content = column![].spacing(spacing::LG);

        if let Some(notice) = self.setup_notice(scale) {
            content = content.push(notice);
        }

        if let Some(reason) = &self.store_unreadable {
            content = content.push(section(
                "Your rules couldn't be read",
                scale,
                column![
                    scaled_text(
                        "Hyprforge won't save anything until this is sorted out — writing \
                         now would replace whatever is in the file with an empty list.",
                        13.0,
                        scale,
                    )
                    .color(hyprforge_ui::theme::warning()),
                    meta_text(
                        format!(
                            "{}\n{reason}",
                            hyprforge_core::paths::window_rules_toml_path().display()
                        ),
                        12.0,
                        scale,
                    ),
                ]
                .spacing(spacing::SM),
            ));
        }
        if let Some(err) = &self.error {
            content = content.push(scaled_text(format!("Error: {err}"), 13.0, scale));
        }
        if let Some(status) = &self.status {
            content = content.push(meta_text(status.clone(), 13.0, scale));
        }

        let mut rows: Vec<Element<'_, Message>> = Vec::new();
        for (i, rule) in self.rules.iter().enumerate() {
            // Which windows, in words, and what it does to them — the class
            // regex was the whole row once (`^(steam)$`), and said nothing
            // about the effect at all.
            let summary = super::rule_summary::which(&rule.matcher, &|class| self.known(class));
            let does = super::rule_summary::what(&rule.effects);
            // An armed row swaps its whole action set for the confirm pair,
            // so the only two things that can happen next are the two the
            // user is being asked about. Delete is quiet until then, the
            // same as on Keybinds: red on every row made the danger colour
            // the list's texture instead of a warning.
            //
            // Otherwise the row is its window and nothing else, as on
            // Keybinds: Edit and Delete over the row under the pointer, a
            // click opens the editor, a drag moves the rule (order matters —
            // a later rule wins), and the on/off switch is in the editor.
            let armed = self.pending_delete == Some(PendingDelete::Rule(i));
            let control: Element<'_, Message> = if armed {
                row![
                    secondary_button("Keep").on_press(Message::DeleteCancel),
                    danger_button("Delete for good", Message::DeleteConfirm(i)),
                ]
                .spacing(spacing::XS)
                .into()
            } else {
                // Where the hover buttons appear, kept free.
                iced::widget::Space::new().width(Length::Fixed(scale.apply(ROW_ACTIONS_WIDTH))).into()
            };
            let mut hint = column![].spacing(2.0);
            let mut said = false;
            let line = match (rule.enabled, does.is_empty()) {
                (false, true) => Some("Off".to_string()),
                (false, false) => Some(format!("Off · {does}")),
                (true, false) => Some(does),
                (true, true) => None,
            };
            if let Some(line) = line {
                said = true;
                hint = hint.push(hyprforge_ui::widgets::hint_text(line, scale));
            }
            if crate::prefs::show_config_names() {
                said = true;
                // The rule's name and its patterns as the file has them,
                // for whoever asked to see them.
                let mut raw = rule.name.clone();
                for (what, pattern) in [("class", &rule.matcher.class), ("title", &rule.matcher.title)] {
                    if let Some(p) = pattern {
                        raw.push_str(&format!("  {what} = {p}"));
                    }
                }
                hint = hint.push(config_line(raw, scale));
            }
            let base = setting_row(i, summary, said.then(|| hint.into()), control, scale);

            let dragging = self.drag.is_some();
            let mut shown: Element<'_, Message> = if armed || dragging {
                base
            } else {
                iced::widget::hover(
                    base,
                    container(
                        row![
                            secondary_button("Edit").on_press(Message::Edit(i)),
                            secondary_button("Delete").on_press(Message::Delete(i)),
                        ]
                        .spacing(spacing::XS),
                    )
                    .padding([0.0, spacing::MD])
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(iced::alignment::Horizontal::Right)
                    .align_y(iced::alignment::Vertical::Center),
                )
            };
            // Where a drop would land: a line in the text colour on the
            // edge it would go to, drawn over the row so nothing reflows
            // under the pointer. Not the accent — that means selected.
            if let Some((from, _)) = self.drag.filter(|&(from, over)| over == i && from != i) {
                let edge = if from < i { iced::alignment::Vertical::Bottom } else { iced::alignment::Vertical::Top };
                let line = container(iced::widget::Space::new().width(Length::Fill).height(Length::Fixed(2.0)))
                    .style(|_t: &iced::Theme| iced::widget::container::Style {
                        background: Some(iced::Background::Color(hyprforge_ui::theme::text())),
                        ..iced::widget::container::Style::default()
                    });
                shown = iced::widget::stack![
                    shown,
                    container(line).width(Length::Fill).height(Length::Fill).align_y(edge),
                ]
                .into();
            }
            rows.push(
                iced::widget::mouse_area(shown)
                    .on_press(Message::RowPressed(i))
                    .on_enter(Message::RowEntered(i))
                    .interaction(if dragging {
                        iced::mouse::Interaction::Grabbing
                    } else {
                        iced::mouse::Interaction::Pointer
                    })
                    .into(),
            );
        }

        // The whole list, in the page's one scroll area: it sat in a
        // scrollable of its own capped at 360px, so a long list scrolled
        // inside a page that also scrolled. (The window picker keeps its
        // capped list — that one is a chooser, like a dropdown's menu.)
        let list: Element<'_, Message> = if rows.is_empty() {
            meta_text("No rules yet.", BASE_TEXT_SIZE, scale).into()
        } else {
            // The drop is heard by the whole list, not one row: a press
            // that becomes a drag ends wherever the pointer is.
            iced::widget::mouse_area(setting_list(rows))
                .on_release(Message::RowsReleased)
                .on_exit(Message::RowsLeft)
                .into()
        };
        // Add rule and Import are the page's title-row buttons
        // (`header_actions`), as on Keybinds: under the list they went
        // off the bottom of the window once there were a dozen rules.
        content = content.push(column![section_label("Rules", scale), list].spacing(spacing::SM));

        content = content.push(self.workspace_pins_view(scale));
        content = content.push(self.layer_rules_view(scale));

        container(content).padding(spacing::LG).into()
    }
}

impl WindowRulesModule {
    /// The "Import from config" flow's loading state and review list.
    /// Reachable any time, not just on first run — unlike the setup
    /// banner, this is opt-in and re-runnable whenever the user wants to
    /// pick up hand-written rules added since the last import.
    fn import_review_view(&self, state: &ImportState, scale: FontScale) -> Element<'_, Message> {
        let ImportState::Ready(review) = state else {
            return container(scaled_text("Reading your hyprland.lua…", BASE_TEXT_SIZE, scale))
                .padding(spacing::LG)
                .into();
        };

        let mut body = column![scaled_text("Import from config", 22.0, scale)].spacing(spacing::LG);

        if !review.failures.is_empty() {
            let mut failures = column![meta_text(
                format!(
                    "{} file{} couldn't be imported:",
                    review.failures.len(),
                    if review.failures.len() == 1 { "" } else { "s" }
                ),
                13.0,
                scale,
            )]
            .spacing(spacing::XS);
            for (path, reason) in &review.failures {
                failures = failures.push(meta_text(
                    format!("{} — {reason}", path.display()),
                    12.0,
                    scale,
                ));
            }
            body = body.push(section("Couldn't import", scale, failures.spacing(spacing::XS)));
        }

        if review.rules.is_empty() && review.workspace_rules.is_empty() {
            body = body.push(meta_text(
                "No importable window rules or workspace pins found.",
                BASE_TEXT_SIZE,
                scale,
            ));
        }

        if !review.rules.is_empty() {
            let mut list = column![].spacing(spacing::SM);
            for (i, candidate) in review.rules.iter().enumerate() {
                let summary = candidate
                    .matcher
                    .class
                    .clone()
                    .or_else(|| candidate.matcher.title.clone())
                    .unwrap_or_else(|| "(no match)".to_string());
                let mut info = column![scaled_text(summary, BASE_TEXT_SIZE, scale)]
                    .spacing(spacing::XS)
                    .width(Length::Fill);
                if candidate.already_imported {
                    info = info.push(already_imported_note(scale));
                }
                if !candidate.dropped.is_empty() {
                    info = info.push(dropped_keys_note(&candidate.dropped, scale));
                }
                list = list.push(
                    row![
                        checkbox(candidate.checked)
                            .on_toggle(move |v| Message::ImportToggleRule(i, v)),
                        info,
                    ]
                    .spacing(spacing::SM)
                    .align_y(iced::Alignment::Center),
                );
            }
            body = body.push(section("Window rules", scale, list));
        }

        if !review.workspace_rules.is_empty() {
            let mut list = column![].spacing(spacing::SM);
            for (i, candidate) in review.workspace_rules.iter().enumerate() {
                let mut info =
                    column![scaled_text(candidate.rule.workspace.clone(), BASE_TEXT_SIZE, scale)]
                        .spacing(spacing::XS)
                        .width(Length::Fill);
                if candidate.already_imported {
                    info = info.push(already_imported_note(scale));
                }
                if !candidate.dropped.is_empty() {
                    info = info.push(dropped_keys_note(&candidate.dropped, scale));
                }
                list = list.push(
                    row![
                        checkbox(candidate.checked)
                            .on_toggle(move |v| Message::ImportToggleWorkspaceRule(i, v)),
                        info,
                    ]
                    .spacing(spacing::SM)
                    .align_y(iced::Alignment::Center),
                );
            }
            body = body.push(section("Workspace pins", scale, list));
        }

        body = body.push(meta_text(
            "Checked entries are added here and their original line is removed \
             from your config — only when it still matches exactly what was \
             imported, and only after it's safely added. A multi-line entry, or \
             one edited since this list was generated, is left in place instead \
             of guessed at.",
            12.0,
            scale,
        ));

        body = body.push(
            container(
                row![
                    secondary_button("Cancel").on_press(Message::ImportCancel),
                    primary_button("Add checked").on_press(Message::ImportConfirm),
                ]
                .spacing(spacing::SM),
            )
            .width(Length::Fill)
            .align_x(iced::alignment::Horizontal::Right),
        );

        container(body).padding(spacing::LG).into()
    }

    /// Workspace→monitor pins.
    ///
    /// A separate section from the rules list because it's a different kind
    /// of statement: a rule says what a *window* does, a pin says where a
    /// *workspace* lives. Together they're how "Steam on the external
    /// display" gets expressed — the rule sends Steam to a workspace, the pin
    /// puts that workspace on the monitor.
    /// The exact line this draft writes. Rendered by the same codegen the
    /// real file gets — a window rule is the most opaque thing this module
    /// produces, and showing it is what makes the form's effect legible
    /// (vision pillar #4: instant, visible feedback).
    fn preview_section(&self, draft: &RuleDraft, scale: FontScale) -> Element<'_, Message> {
        let text = if draft.matches_nothing() {
            "Nothing yet — a rule needs something to match on.".to_string()
        } else {
            draft.preview(&self.name_for(draft)).trim().to_string()
        };
        column![
            scaled_text(text, 12.0, scale).font(hyprforge_ui::theme::mono_font()),
            meta_text("Written to ~/.config/hypr/hyprforge/window-rules.lua", 11.0, scale),
        ]
        .spacing(spacing::XS)
        .into()
    }

    /// The name this draft will be stored under — its existing one when
    /// editing, a freshly generated one when new.
    ///
    /// Shared with the preview rather than computed at save time only: the
    /// name is emitted in the generated line, so a preview showing a
    /// different one would be wrong.
    fn name_for(&self, draft: &RuleDraft) -> String {
        // `get`, not `[i]`: this runs from `view`.
        if let Some(rule) = draft.editing_index.and_then(|i| self.rules.get(i)) {
            return rule.name.clone();
        }
        let label = if !draft.class.trim().is_empty() {
            draft.class.trim()
        } else if !draft.title.trim().is_empty() {
            draft.title.trim()
        } else {
            "rule"
        };
        let existing: Vec<String> = self.rules.iter().map(|r| r.name.clone()).collect();
        generate_rule_name(label, &existing)
    }

    fn workspace_pins_view(&self, scale: FontScale) -> Element<'_, Message> {
        let mut choices: Vec<MonitorChoice> =
            self.monitors.iter().map(MonitorChoice::from_monitor).collect();

        let mut list = column![].spacing(spacing::MD);
        if self.workspace_rules.is_empty() {
            list = list.push(meta_text(
                "No workspaces pinned. Pin one to a monitor, then send windows \
                 to that workspace with a rule's Workspace field.",
                13.0,
                scale,
            ));
        }

        for (i, pin) in self.workspace_rules.iter().enumerate() {
            // A pin for a monitor that isn't plugged in right now still has
            // to show what it points at, or editing anything else on the row
            // would look like the monitor was never set.
            let selected = if pin.monitor.trim().is_empty() {
                None
            } else {
                let known = choices.iter().find(|c| c.selector == pin.monitor).cloned();
                Some(known.unwrap_or_else(|| {
                    let stored = MonitorChoice::from_stored(&pin.monitor);
                    if !choices.contains(&stored) {
                        choices.push(stored.clone());
                    }
                    stored
                }))
            };

            let pin_actions: Vec<Element<'_, Message>> =
                if self.pending_delete == Some(PendingDelete::WorkspacePin(i)) {
                    vec![
                        secondary_button("Keep").on_press(Message::DeleteCancel).into(),
                        danger_button("Remove for good", Message::DeleteWorkspacePinConfirm(i)),
                    ]
                } else {
                    vec![danger_button("Remove", Message::DeleteWorkspacePin(i))]
                };
            let mut entry = column![
                row![
                    text_field("e.g. 3", &pin.workspace, ControlWidth::S, scale)
                        .on_input(move |v| Message::PinWorkspace(i, v)),
                    dropdown_saying(choices.clone(), selected, "on monitor…", move |c| {
                        Message::PinMonitor(i, c)
                    }, ControlWidth::M, scale),
                ]
                .spacing(spacing::SM)
                .align_y(iced::Alignment::Center),
                // Under the pair, not beside it: a workspace, a monitor and
                // "Remove for good" with its Cancel are wider than the
                // column at the smallest window.
                row(pin_actions).spacing(spacing::SM).align_y(iced::Alignment::Center),
                row_field("Default workspace for that monitor", toggle(pin.default, scale).on_toggle(move |v| Message::PinDefault(i, v))),
                row_field("Keep alive when empty", toggle(pin.persistent, scale).on_toggle(move |v| Message::PinPersistent(i, v))),
            ]
            .spacing(spacing::XS);
            // A pin with no workspace names nothing, so codegen skips it —
            // silently, which from the user's side is a row that sits there
            // looking configured and does nothing at all.
            if pin.workspace.trim().is_empty() {
                entry = entry.push(
                    scaled_text(
                        "Name a workspace — this pin does nothing until you do.",
                        12.0,
                        scale,
                    )
                    .color(hyprforge_ui::theme::warning()),
                );
            }
            list = list.push(entry);
        }

        let note = if self.monitors.is_empty() {
            Some(meta_text(
                "Couldn't read the connected monitors, so there's nothing to \
                 choose from — existing pins are still listed and kept.",
                12.0,
                scale,
            ))
        } else {
            // Worth saying out loud: this is why a pin survives a replug.
            Some(meta_text(
                "Monitors are matched by their description rather than their \
                 connector, so a pin still applies after replugging.",
                12.0,
                scale,
            ))
        };

        let mut body = column![list].spacing(spacing::MD);
        if let Some(note) = note {
            body = body.push(note);
        }
        body = body.push(
            container(secondary_button("Pin a workspace").on_press(Message::AddWorkspacePin))
                .width(Length::Fill),
        );

        section("Workspaces on monitors", scale, body)
    }

    /// Blur behind layer surfaces — bars, launchers, notifications — one
    /// row each: the namespace it matches, blur, on or off.
    fn layer_rules_view(&self, scale: FontScale) -> Element<'_, Message> {
        let mut list = column![].spacing(spacing::MD);
        if self.layer_rules.is_empty() {
            list = list.push(meta_text(
                "No layer rules. A layer rule blurs what is behind a bar, a \
                 launcher or a notification — anything drawn as a layer \
                 rather than a window.",
                13.0,
                scale,
            ));
        }
        for (i, rule) in self.layer_rules.iter().enumerate() {
            let actions: Vec<Element<'_, Message>> = if self.pending_delete == Some(PendingDelete::LayerRule(i)) {
                vec![
                    secondary_button("Keep").on_press(Message::DeleteCancel).into(),
                    danger_button("Remove for good", Message::DeleteLayerRuleConfirm(i)),
                ]
            } else {
                vec![danger_button("Remove", Message::DeleteLayerRule(i))]
            };
            let mut entry = column![
                row![text_field("namespace, e.g. ^waybar$", &rule.namespace, ControlWidth::M, scale)
                    .on_input(move |v| Message::LayerNamespace(i, v))]
                .spacing(spacing::SM)
                .align_y(iced::Alignment::Center),
                // Under the field, as the pin's are, for the smallest window.
                row(actions).spacing(spacing::SM).align_y(iced::Alignment::Center),
                row_field("Blur behind it", toggle(rule.blur == Some(true), scale).on_toggle(move |v| Message::LayerBlur(i, v))),
                row_field("On", toggle(rule.enabled, scale).on_toggle(move |v| Message::LayerEnabled(i, v))),
            ]
            .spacing(spacing::XS);
            // The codegen skips a rule with no namespace, which from here
            // looks like a configured row doing nothing — say so.
            if rule.namespace.trim().is_empty() {
                entry = entry.push(
                    scaled_text("Name a namespace — this rule does nothing until you do.", 12.0, scale)
                        .color(hyprforge_ui::theme::warning()),
                );
            }
            list = list.push(entry);
        }
        let body = column![
            list,
            // Where the names come from, since nothing on screen says.
            meta_text(
                "`hyprctl layers` lists every layer surface's namespace. Anchor \
                 it — ^notif$ — or it also matches notif-center and anything \
                 else containing it.",
                12.0,
                scale,
            ),
            container(secondary_button("Add a layer rule").on_press(Message::AddLayerRule)).width(Length::Fill),
        ]
        .spacing(spacing::MD);
        section("Layer rules", scale, body)
    }

    /// The open-window list, inline under the form rather than as a modal —
    /// you're choosing a value *for* a field, and the field should stay
    /// visible while you do it.
    fn picker_view<'a>(
        &'a self,
        picker: &'a PickerState,
        scale: FontScale,
    ) -> Element<'a, Message> {
        let inner: Element<'_, Message> = match picker {
            PickerState::Loading => meta_text("Reading open windows…", 13.0, scale).into(),
            PickerState::Unavailable(why) => column![
                meta_text(
                    "Couldn't read the open windows — is Hyprland running? \
                     You can still type the class in by hand.",
                    13.0,
                    scale,
                ),
                meta_text(why.as_str(), 12.0, scale),
            ]
            .spacing(spacing::SM)
            .into(),
            PickerState::Loaded(clients) if clients.is_empty() => {
                meta_text("No open windows to pick from.", 13.0, scale).into()
            }
            PickerState::Loaded(clients) => {
                let mut list = column![].spacing(spacing::SM);
                for (i, client) in clients.iter().enumerate() {
                    // Class is the whole row: it's the choice you almost
                    // always want. The title is a separate, smaller action
                    // because a title-matched rule quietly stops working when
                    // the app renames its window — a browser tab, a file path
                    // — and that should be deliberate.
                    let mut actions = row![secondary_button(client.label()).on_press(
                        Message::PickClass(i)
                    )]
                    .spacing(spacing::SM);
                    if !client.title.trim().is_empty() {
                        actions = actions
                            .push(secondary_button("+ title").on_press(Message::PickTitle(i)));
                    }
                    list = list.push(
                        column![
                            actions,
                            meta_text(
                                format!(
                                    "workspace {}{}",
                                    client.workspace.name,
                                    if client.xwayland { " · XWayland" } else { "" }
                                ),
                                11.0,
                                scale,
                            ),
                        ]
                        .spacing(2),
                    );
                }
                column![
                    meta_text("Fills the class. Add the title only if you want the rule to apply to this one window.", 12.0, scale),
                    container(scrollable(list).width(Length::Fill)).max_height(240.0),
                ]
                .spacing(spacing::SM)
                .into()
            }
        };

        section(
            "Open windows",
            scale,
            column![
                inner,
                container(secondary_button("Close").on_press(Message::ClosePicker))
                    .width(Length::Fill),
            ]
            .spacing(spacing::MD),
        )
    }

    fn draft_view(&self, draft: &RuleDraft, scale: FontScale) -> Element<'_, Message> {
        let title = if draft.editing_index.is_some() {
            "Edit rule"
        } else {
            "New rule"
        };
        let form = column![
            row_field("On", toggle(!draft.disabled, scale).on_toggle(Message::DraftEnabled)),
            row_field(
                "Class",
                text_field("Window class (regex)", &draft.class, ControlWidth::M, scale)
                    .on_input(Message::DraftClass),
            ),
            // Beside the field it did not fit: a field and this button
            // are wider than the widest control a row takes.
            row_field(
                "Take the class from an open window",
                secondary_button("Pick a window…").on_press(Message::OpenPicker),
            ),
            row_field(
                "Title",
                text_field("Window title (regex)", &draft.title, ControlWidth::M, scale).on_input(Message::DraftTitle),
            ),
            // Workspace assignment sits in the primary form rather than
            // behind "advanced": it's the rule most people are here to
            // write, and burying it would make the common case the hidden
            // one.
            row_field(
                "Workspace",
                text_field("e.g. 3 or name:coding", &draft.workspace, ControlWidth::M, scale)
                    .on_input(Message::DraftWorkspace),
            ),
            row_field("Open there without switching to it", toggle(draft.workspace_silent, scale).on_toggle(Message::DraftWorkspaceSilent)),
            row_field("Float", toggle(draft.float, scale).on_toggle(Message::DraftFloat)),
            row_field("Disable blur", toggle(draft.no_blur, scale).on_toggle(Message::DraftNoBlur)),
            row_field(
                "Rounding (px)",
                text_field("e.g. 8", &draft.rounding, ControlWidth::S, scale).on_input(Message::DraftRounding),
            ),
            row_field(
                "Border color",
                text_field("e.g. rgb(FF0000)", &draft.border_color, ControlWidth::M, scale)
                    .on_input(Message::DraftBorderColor),
            ),
        ]
        .spacing(spacing::MD);

        let mut body = column![
            // A heading, not a second page title: the shell already says
            // "Window rules" above this.
            scaled_text(title, 16.0, scale)
                .font(iced::Font { weight: iced::font::Weight::Semibold, ..iced::Font::DEFAULT }),
            section("Rule", scale, form),
        ]
        .spacing(spacing::LG)
        .max_width(rule_editor_width(scale));

        if let Some(picker) = &self.picker {
            body = body.push(self.picker_view(picker, scale));
        }

        body = body.push(
            container(
                secondary_button(if self.show_advanced {
                    "Hide advanced"
                } else {
                    "Show advanced"
                })
                .on_press(Message::ToggleAdvanced),
            )
            .width(Length::Fill),
        );

        if self.show_advanced {
            body = body.push(section(
                "Match on more",
                scale,
                column![
                    // initial_* match the class/title the window had when it
                    // opened, which is what you need for apps that rename
                    // themselves after startup.
                    row_field(
                        "Initial class",
                        text_field("Class at open time (regex)", &draft.initial_class, ControlWidth::M, scale)
                            .on_input(Message::DraftInitialClass),
                    ),
                    row_field(
                        "Initial title",
                        text_field("Title at open time (regex)", &draft.initial_title, ControlWidth::M, scale)
                            .on_input(Message::DraftInitialTitle),
                    ),
                    row_field("Fullscreen", tri_state(draft.fullscreen, Message::DraftFullscreen)),
                    row_field("Floating", tri_state(draft.floating, Message::DraftFloating)),
                    row_field("XWayland", tri_state(draft.xwayland, Message::DraftXwayland)),
                    row_field(
                        "Tag",
                        text_field("e.g. term", &draft.match_tag, ControlWidth::M, scale)
                            .on_input(Message::DraftMatchTag),
                    ),
                    row_field(
                        "Content type",
                        text_field("e.g. game, video", &draft.content, ControlWidth::M, scale)
                            .on_input(Message::DraftContent),
                    ),
                ]
                .spacing(spacing::MD),
            ));

            body = body.push(section(
                "Tag",
                scale,
                column![
                    row_field(
                        "Apply tag",
                        text_field("e.g. +code", &draft.tag, ControlWidth::M, scale).on_input(Message::DraftTag),
                    ),
                    meta_text(
                        "Prefix + to add and - to remove; no prefix toggles. Tagged \
                         windows can then be matched by other rules.",
                        12.0,
                        scale,
                    ),
                ]
                .spacing(spacing::SM),
            ));

            body = body.push(section(
                "Position & size",
                scale,
                column![
                    meta_text(
                        "Plain numbers are pixels. Anything else is passed to Hyprland \
                         as an expression, e.g. cursor_x-(window_w*0.5) or 60%.",
                        12.0,
                        scale,
                    ),
                    row![
                        text_field("x", &draft.move_x, ControlWidth::S, scale).on_input(Message::DraftMoveX),
                        text_field("y", &draft.move_y, ControlWidth::S, scale).on_input(Message::DraftMoveY),
                    ]
                    .spacing(spacing::SM),
                    row![
                        text_field("width", &draft.size_w, ControlWidth::S, scale).on_input(Message::DraftSizeW),
                        text_field("height", &draft.size_h, ControlWidth::S, scale).on_input(Message::DraftSizeH),
                    ]
                    .spacing(spacing::SM),
                    meta_text("Both halves of a pair are needed for it to apply.", 12.0, scale),
                ]
                .spacing(spacing::SM),
            ));

            body = body.push(section(
                "Opacity",
                scale,
                column![
                    row_field(
                        "Active",
                        text_field("1.0", &draft.opacity_active, ControlWidth::S, scale)
                            .on_input(Message::DraftOpacityActive),
                    ),
                    row_field(
                        "Inactive",
                        text_field("1.0", &draft.opacity_inactive, ControlWidth::S, scale)
                            .on_input(Message::DraftOpacityInactive),
                    ),
                    row_field(
                        "Fullscreen",
                        text_field("1.0", &draft.opacity_fullscreen, ControlWidth::S, scale)
                            .on_input(Message::DraftOpacityFullscreen),
                    ),
                    row_field("Absolute (override) rather than multiplied", toggle(draft.opacity_override, scale).on_toggle(Message::DraftOpacityOverride)),
                ]
                .spacing(spacing::MD),
            ));

            body = body.push(section(
                "Appearance",
                scale,
                column![
                    row_field("Force opaque", toggle(draft.opaque, scale).on_toggle(Message::DraftOpaque)),
                    row_field("Disable animations", toggle(draft.no_anim, scale).on_toggle(Message::DraftNoAnim)),
                    row_field("Dim everything around it", toggle(draft.dim_around, scale).on_toggle(Message::DraftDimAround)),
                    row_field(
                        "Border size (px)",
                        text_field("e.g. 4, or 0 for none", &draft.border_size, ControlWidth::M, scale)
                            .on_input(Message::DraftBorderSize),
                    ),
                    row_field(
                        "Animation",
                        text_field("e.g. popin, or popin 80%", &draft.animation, ControlWidth::M, scale)
                            .on_input(Message::DraftAnimation),
                    ),
                ]
                .spacing(spacing::MD),
            ));

            body = body.push(section(
                "Focus & sizing",
                scale,
                column![
                    row_field("Never focus this window", toggle(draft.no_focus, scale).on_toggle(Message::DraftNoFocus)),
                    row_field("Keep focus while visible", toggle(draft.stay_focused, scale).on_toggle(Message::DraftStayFocused)),
                    row_field("Keep aspect ratio when resizing", toggle(draft.keep_aspect_ratio, scale).on_toggle(Message::DraftKeepAspectRatio)),
                    row_field(
                        "Idle inhibit",
                        dropdown(
                            IdleInhibitChoice::all(),
                            Some(IdleInhibitChoice { mode: draft.idle_inhibit.clone() }),
                            Message::DraftIdleInhibit,
                            ControlWidth::M,
                            scale,
                        ),
                    ),
                    meta_text("Minimum and maximum size, in pixels. Floating windows only.", 12.0, scale),
                    row![
                        text_field("min width", &draft.min_w, ControlWidth::S, scale).on_input(Message::DraftMinW),
                        text_field("min height", &draft.min_h, ControlWidth::S, scale).on_input(Message::DraftMinH),
                    ]
                    .spacing(spacing::SM),
                    row![
                        text_field("max width", &draft.max_w, ControlWidth::S, scale).on_input(Message::DraftMaxW),
                        text_field("max height", &draft.max_h, ControlWidth::S, scale).on_input(Message::DraftMaxH),
                    ]
                    .spacing(spacing::SM),
                ]
                .spacing(spacing::MD),
            ));

            // How the window comes up, as distinct from how it behaves once
            // it's up — these are applied as it opens.
            let mut monitor_choices = vec![MonitorChoice::any()];
            monitor_choices.extend(self.monitors.iter().map(MonitorChoice::from_monitor));
            let selected_monitor = if draft.monitor.trim().is_empty() {
                MonitorChoice::any()
            } else {
                monitor_choices
                    .iter()
                    .find(|c| c.selector == draft.monitor)
                    .cloned()
                    .unwrap_or_else(|| {
                        let stored = MonitorChoice::from_stored(&draft.monitor);
                        monitor_choices.push(stored.clone());
                        stored
                    })
            };

            body = body.push(section(
                "How it opens",
                scale,
                column![
                    row_field("Open tiled", toggle(draft.tile, scale).on_toggle(Message::DraftTile)),
                    row_field("Open fullscreen", toggle(draft.fullscreen_effect, scale).on_toggle(Message::DraftFullscreenEffect)),
                    row_field("Open maximized", toggle(draft.maximize, scale).on_toggle(Message::DraftMaximize)),
                    row_field("Center it", toggle(draft.center, scale).on_toggle(Message::DraftCenter)),
                    row_field("Pin above workspaces (floating windows only)", toggle(draft.pin, scale).on_toggle(Message::DraftPin)),
                    row_field("Don't focus it when it opens", toggle(draft.no_initial_focus, scale).on_toggle(Message::DraftNoInitialFocus)),
                    row_field(
                        "Monitor",
                        dropdown(
                            monitor_choices,
                            Some(selected_monitor),
                            Message::DraftMonitor,
                            ControlWidth::M,
                            scale,
                        ),
                    ),
                    meta_text(
                        "Matched by description, so it survives a replug. For a whole \
                         workspace rather than one window, use Workspaces on monitors below.",
                        12.0,
                        scale,
                    ),
                    row_field(
                        "Suppress event",
                        text_field(
                            "e.g. fullscreen, activate",
                            &draft.suppress_event,
                            ControlWidth::M,
                            scale,
                        )
                        .on_input(Message::DraftSuppressEvent),
                    ),
                    row_field(
                        "Group",
                        text_field("new, lock, deny, barred", &draft.group, ControlWidth::M, scale)
                            .on_input(Message::DraftGroup),
                    ),
                    meta_text(
                        "Hyprland accepts any text for those two without complaining, \
                         so a value it doesn't recognise does nothing rather than \
                         reporting an error — the listed ones are the ones that act.",
                        12.0,
                        scale,
                    ),
                    row_field(
                        "Refuse close requests for",
                        text_field("in Hyprland's own units", &draft.no_close_for, ControlWidth::M, scale)
                            .on_input(Message::DraftNoCloseFor),
                    ),
                ]
                .spacing(spacing::MD),
            ));
        }

        if crate::prefs::show_config_names() {
            body = body.push(section("Writes", scale, self.preview_section(draft, scale)));
        }

        // Disabled rather than hidden, with the reason shown above it: a
        // button that vanishes leaves no clue what's missing.
        let blockers = draft.blockers();
        if let Some(first) = blockers.first() {
            body = body.push(
                scaled_text(first.clone(), 12.0, scale).color(hyprforge_ui::theme::warning()),
            );
        }
        let save = primary_button("Save");
        let save = if blockers.is_empty() { save.on_press(Message::DraftSave) } else { save };
        body = body.push(
            container(
                row![secondary_button("Cancel").on_press(Message::DraftCancel), save]
                    .spacing(spacing::SM),
            )
            .width(Length::Fill)
            .align_x(iced::alignment::Horizontal::Right),
        );

        // No scrollable here — the app shell already wraps every screen in
        // one. A second, content-sized scrollable nested inside it puts a
        // stray scrollbar partway across the window.
        container(body).padding(spacing::LG).into()
    }
}

/// Reads the connected monitors. A failure is flattened to an empty list
/// rather than surfaced: the pin section still works without it, and the
/// module already reports a missing `hyprctl` when a save actually needs one.
async fn load_monitors() -> Vec<Monitor> {
    tokio::task::spawn_blocking(hyprforge_windowrules::monitors::list_monitors)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default()
}

/// Reads the open windows off the compositor. Blocking work (it shells out to
/// `hyprctl`), so it goes on the blocking pool rather than stalling the UI
/// thread — same treatment `regenerate_and_reload` gets below.
async fn load_clients() -> Result<Vec<Client>, String> {
    tokio::task::spawn_blocking(hyprforge_windowrules::clients::list_clients)
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

async fn regenerate_and_reload(rules: hyprforge_windowrules::storage::Rules) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        hyprforge_windowrules::apply::apply(&hyprforge_core::paths::window_rules_lua_path(), &rules)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}


#[cfg(test)]
mod tests {
    use super::*;

    /// A tri-state matcher sends what was pressed on it: Yes is `Some(true)`
    /// for the row it is in, and only that row.
    #[test]
    fn pressing_yes_on_a_rule_editors_tri_state_matches_on_that_property() {
        hyprforge_ui::density::init(hyprforge_ui::density::Density::Comfortable);
        with_isolated_module(|m| {
            m.render_fixture_editor();
            let mut sim = iced_test::Simulator::with_size(
                iced::Settings::default(),
                iced::Size::new(1000.0, 2400.0),
                m.view(FontScale(1.0)),
            );
            // Each of the three rows has its own Yes: the first one found is
            // Fullscreen's, which is the first row.
            let _ = sim.click("Yes").expect("a Yes");
            let sent: Vec<Message> = sim.into_messages().collect();
            assert!(matches!(sent.as_slice(), [Message::DraftFullscreen(Some(true))]), "{sent:?}");
        });
    }

    /// The rule editor's cap grows with the text, as its controls do.
    #[test]
    fn the_rule_editor_grows_with_the_font_scale() {
        hyprforge_ui::density::init(hyprforge_ui::density::Density::Comfortable);
        for scale in [FontScale(1.0), FontScale(1.6)] {
            assert!((rule_editor_width(scale) - 520.0 * scale.0).abs() < 0.01);
            with_isolated_module(|m| {
                m.render_fixture_editor();
                let mut view = m.view(scale);
                let node = crate::modules::testing::layout(&mut view, 3000.0);
                let widest = crate::modules::testing::widest_within(&node, 2000.0);
                assert!((widest - rule_editor_width(scale)).abs() < 1.0, "{scale:?}: the editor is {widest} wide");
                assert!(crate::modules::testing::contained(&node), "{scale:?}: something is laid out past its parent");
            });
        }
    }

    /// Runs `f` against a module whose config lives in a throwaway directory.
    ///
    /// `WindowRulesModule::new()` reads the canonical TOML and several update
    /// arms write it straight back, so a test that skips this loads — and
    /// *saves over* — the real `~/.config/hyprforge/window-rules.toml`. That
    /// happened: a run wrote its fixture pins into the developer's own
    /// config, and the tests then failed because each one loaded what the
    /// last had left behind.
    ///
    /// A fresh directory per test, because sharing one just moves the
    /// contamination from the real config into a shared temp one. The lock
    /// is what makes that safe: `$XDG_CONFIG_HOME` is process-global and
    /// these tests run on parallel threads, so only one may own it at a time.
    /// Same reasoning as the `ENV_LOCK` in `hyprforge-core`'s `paths` tests.
    fn with_isolated_module(f: impl FnOnce(&mut WindowRulesModule)) {
        // A test that panics while holding the lock poisons it; the next
        // test still needs to run, and there's no shared state to corrupt.
        let _lock = crate::modules::CONFIG_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let dir = tempfile::tempdir().expect("could not make a temp config dir");
        let previous = std::env::var_os("XDG_CONFIG_HOME");
        std::env::set_var("XDG_CONFIG_HOME", dir.path());

        let mut module = WindowRulesModule::new().0;
        f(&mut module);

        match previous {
            Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
            None => std::env::remove_var("XDG_CONFIG_HOME"),
        }
    }

    fn fully_populated_rule() -> Rule {
        Rule {
            name: "hyprforge-test-1".to_string(),
            enabled: true,
            matcher: Matcher {
                class: Some("discord".to_string()),
                title: Some("^Discord$".to_string()),
                initial_class: Some("Discord".to_string()),
                initial_title: Some("Starting".to_string()),
                fullscreen: Some(true),
                // Explicitly false, not unset — the case a plain checkbox
                // can't represent.
                floating: Some(false),
                xwayland: Some(true),
                tag: Some("term".to_string()),
                content: Some("game".to_string()),
            },
            effects: Effects {
                workspace: Workspace { name: "name:coding".to_string(), silent: true },
                tag: Some("+code".to_string()),
                float: Some(true),
                r#move: Some(["cursor_x-(window_w*0.5)".to_string(), "40".to_string()]),
                size: Some(["60%".to_string(), "480".to_string()]),
                opacity: Opacity {
                    active: Some(0.9),
                    inactive: Some(0.7),
                    fullscreen: Some(1.0),
                    is_override: true,
                },
                border_color: Some("rgb(FF0000)".to_string()),
                no_blur: Some(true),
                rounding: Some(8),
                opaque: Some(true),
                no_anim: Some(true),
                no_focus: Some(true),
                stay_focused: Some(true),
                dim_around: Some(true),
                keep_aspect_ratio: Some(true),
                border_size: Some(4),
                min_size: Some([200, 150]),
                max_size: Some([800, 600]),
                animation: Some("popin 80%".to_string()),
                idle_inhibit: Some("focus".to_string()),
                tile: Some(true),
                fullscreen: Some(true),
                maximize: Some(true),
                pin: Some(true),
                center: Some(true),
                no_initial_focus: Some(true),
                monitor: Some("desc:hyprforge-live-probe-monitor".to_string()),
                suppress_event: Some("maximize".to_string()),
                group: Some("deny".to_string()),
                no_close_for: Some(5),
                no_screen_share: Some(true),
            },
        }
    }

    /// The invariant that keeps editing non-destructive: anything the form
    /// can hold must survive load → save unchanged. A field that's writable
    /// but not readable silently erases itself on the user's next edit.
    #[test]
    fn draft_round_trips_every_field() {
        let rule = fully_populated_rule();
        let (matcher, effects) = RuleDraft::from_rule(0, &rule).into_matcher_effects();
        assert_eq!(matcher, rule.matcher);
        assert_eq!(effects, rule.effects);
    }

    /// `false` is not the same as absent: rules are ordered and a later
    /// `float = false` is how you cancel an earlier `float = true`. A
    /// checkbox can't show the difference, so opening a rule and saving it
    /// unchanged must not quietly turn one into the other.
    #[test]
    fn draft_preserves_explicitly_false_effects() {
        let mut rule = fully_populated_rule();
        rule.effects.float = Some(false);
        rule.effects.no_focus = Some(false);
        rule.effects.opaque = None;

        let (_, effects) = RuleDraft::from_rule(0, &rule).into_matcher_effects();
        assert_eq!(effects.float, Some(false), "an explicit false must survive an untouched edit");
        assert_eq!(effects.no_focus, Some(false));
        assert_eq!(effects.opaque, None, "unset stays unset");
    }

    /// ...but ticking the box still means `true`, and unticking one that was
    /// `true` still removes it. Preserving `false` must not make the
    /// checkbox itself stop working.
    #[test]
    fn toggling_a_preserved_false_effect_still_works() {
        let mut rule = fully_populated_rule();
        rule.effects.float = Some(false);

        let mut draft = RuleDraft::from_rule(0, &rule);
        draft.float = true;
        assert_eq!(draft.clone().into_matcher_effects().1.float, Some(true));

        let mut on = RuleDraft::from_rule(0, &fully_populated_rule());
        assert_eq!(on.stored_effects.float, Some(true));
        on.float = false;
        assert_eq!(
            on.into_matcher_effects().1.float,
            None,
            "unticking a stored true removes the effect rather than storing false"
        );
    }

    #[test]
    fn draft_preserves_explicitly_false_matchers() {
        let mut rule = fully_populated_rule();
        rule.matcher.floating = Some(false);
        rule.matcher.fullscreen = None;

        let (matcher, _) = RuleDraft::from_rule(0, &rule).into_matcher_effects();
        assert_eq!(
            matcher.floating,
            Some(false),
            "floating = false selects tiled windows; collapsing it to None would \
             widen the rule to match everything"
        );
        assert_eq!(matcher.fullscreen, None);
    }

    /// A rule with no match field is stored, listed, and skipped by codegen
    /// — so without this the user gets a rule that looks configured and
    /// never once applies, with nothing anywhere saying why.
    #[test]
    fn a_rule_that_matches_nothing_cannot_be_saved() {
        let mut draft = RuleDraft { float: true, ..Default::default() };
        assert!(
            draft.blockers().iter().any(|b| b.contains("Match at least one")),
            "{:?}",
            draft.blockers()
        );

        draft.class = "discord".to_string();
        assert!(draft.blockers().is_empty(), "{:?}", draft.blockers());
    }

    /// A tri-state matcher counts as matching something, even though it's
    /// not a text field.
    #[test]
    fn a_tri_state_matcher_alone_is_enough_to_match_on() {
        let draft = RuleDraft { floating: Some(true), ..Default::default() };
        assert!(draft.blockers().is_empty(), "{:?}", draft.blockers());
    }

    /// Every numeric field is `parse().ok()` on save, so anything unreadable
    /// vanishes without a word. Blocking is what turns that into a message.
    #[test]
    fn unreadable_numbers_are_reported_rather_than_dropped() {
        let base = RuleDraft { class: "discord".to_string(), ..Default::default() };

        let rounding = RuleDraft { rounding: "10px".to_string(), ..base.clone() };
        assert!(rounding.blockers().iter().any(|b| b.contains("Rounding")), "{:?}", rounding.blockers());

        let opacity = RuleDraft { opacity_active: "ninety".to_string(), ..base.clone() };
        assert!(opacity.blockers().iter().any(|b| b.contains("Active opacity")));

        // A valid one doesn't block.
        let ok = RuleDraft {
            rounding: "10".to_string(),
            opacity_active: "0.9".to_string(),
            ..base
        };
        assert!(ok.blockers().is_empty(), "{:?}", ok.blockers());
    }

    /// Hyprland's `{ a, b }` can't express one half, so a half-filled pair
    /// is dropped entirely on save — including the half the user typed.
    #[test]
    fn a_half_filled_pair_is_reported_rather_than_dropped() {
        let base = RuleDraft { class: "discord".to_string(), ..Default::default() };

        let half_move = RuleDraft { move_x: "100".to_string(), ..base.clone() };
        assert!(half_move.blockers().iter().any(|b| b.contains("Position")), "{:?}", half_move.blockers());

        let half_min = RuleDraft { min_w: "200".to_string(), ..base.clone() };
        assert!(half_min.blockers().iter().any(|b| b.contains("Minimum size")));

        let both = RuleDraft {
            move_x: "100".to_string(),
            move_y: "40".to_string(),
            ..base
        };
        assert!(both.blockers().is_empty(), "{:?}", both.blockers());
    }

    fn three_rules(m: &mut WindowRulesModule) {
        for class in ["firefox", "discord", "mpv"] {
            m.draft = Some(RuleDraft { class: class.to_string(), float: true, ..Default::default() });
            let _ = m.update(Message::DraftSave);
        }
        assert_eq!(classes(m), ["firefox", "discord", "mpv"]);
    }

    fn classes(m: &WindowRulesModule) -> Vec<String> {
        m.rules.iter().map(|r| r.matcher.class.clone().unwrap_or_default()).collect()
    }

    #[test]
    fn a_drop_puts_the_rule_on_the_far_side_of_the_row_it_lands_on() {
        let mut v = vec!['a', 'b', 'c', 'd'];
        assert!(reorder(&mut v, 0, 2));
        assert_eq!(v, ['b', 'c', 'a', 'd'], "dragged down: below c");
        assert!(reorder(&mut v, 3, 0));
        assert_eq!(v, ['d', 'b', 'c', 'a'], "dragged up: above the first");
        assert!(!reorder(&mut v, 1, 1));
        assert!(!reorder(&mut v, 1, 9));
    }

    /// Order is what decides which rule wins, so a drag is a save.
    #[test]
    fn dragging_a_rule_moves_it_and_saves_the_order() {
        with_isolated_module(|m| {
            three_rules(m);
            let _ = m.update(Message::RowPressed(2));
            let _ = m.update(Message::RowEntered(1));
            let _ = m.update(Message::RowEntered(0));
            let _ = m.update(Message::RowsReleased);
            assert_eq!(classes(m), ["mpv", "firefox", "discord"]);
            assert!(m.drag.is_none());
            let stored = hyprforge_windowrules::storage::load(&hyprforge_core::paths::window_rules_toml_path())
                .unwrap();
            assert_eq!(stored.rules[0].matcher.class.as_deref(), Some("mpv"));
        });
    }

    #[test]
    fn a_press_and_release_on_one_row_opens_its_editor_and_moves_nothing() {
        with_isolated_module(|m| {
            three_rules(m);
            let _ = m.update(Message::RowPressed(1));
            let _ = m.update(Message::RowsReleased);
            assert_eq!(m.draft.as_ref().and_then(|d| d.editing_index), Some(1));
            assert_eq!(classes(m), ["firefox", "discord", "mpv"]);
        });
    }

    #[test]
    fn leaving_the_list_mid_drag_drops_nothing() {
        with_isolated_module(|m| {
            three_rules(m);
            let _ = m.update(Message::RowPressed(0));
            let _ = m.update(Message::RowEntered(2));
            let _ = m.update(Message::RowsLeft);
            let _ = m.update(Message::RowsReleased);
            assert_eq!(classes(m), ["firefox", "discord", "mpv"]);
            assert!(m.draft.is_none());
        });
    }

    /// The per-row switch moved into the editor; it has to round-trip, or
    /// editing a switched-off rule would quietly switch it back on.
    #[test]
    fn the_editor_switches_a_rule_off_and_keeps_it_off() {
        with_isolated_module(|m| {
            three_rules(m);
            let _ = m.update(Message::Edit(0));
            let _ = m.update(Message::DraftEnabled(false));
            let _ = m.update(Message::DraftSave);
            assert!(!m.rules[0].enabled);
            let _ = m.update(Message::Edit(0));
            assert!(m.draft.as_ref().unwrap().disabled, "read back as off");
            let _ = m.update(Message::DraftSave);
            assert!(!m.rules[0].enabled, "saving it again leaves it off");
        });
    }

    /// Save must actually refuse, not just look disabled.
    #[test]
    fn saving_a_blocked_draft_does_nothing() {
        with_isolated_module(|m| {
            m.draft = Some(RuleDraft { float: true, ..Default::default() });
            let _ = m.update(Message::DraftSave);
            assert!(m.rules.is_empty(), "a rule matching nothing must not be stored");
            assert!(m.draft.is_some(), "and the form stays open to be fixed");
        });
    }

    /// The preview is the real thing, not an approximation — and it names
    /// the rule the same way the save does, so the line shown is the line
    /// written.
    #[test]
    fn the_preview_matches_what_is_saved() {
        with_isolated_module(|m| {
            m.draft = Some(RuleDraft {
                class: "discord".to_string(),
                float: true,
                ..Default::default()
            });
            let draft = m.draft.as_ref().unwrap();
            let preview = draft.preview(&m.name_for(draft));
            assert!(preview.contains("class = [[discord]]"), "got: {preview}");
            assert!(preview.contains("float = true"), "got: {preview}");
            assert!(preview.contains("name = [[hyprforge-discord-1]]"), "got: {preview}");

            assert!(m.commit_draft());
            assert_eq!(hyprforge_windowrules::codegen::render_one(&m.rules[0]), preview);
        });
    }

    #[test]
    fn blank_fields_become_none_rather_than_empty_strings() {
        let (matcher, effects) = RuleDraft::default().into_matcher_effects();
        assert!(matcher.is_empty());
        assert_eq!(effects, Effects::default());
    }

    #[test]
    fn whitespace_only_input_counts_as_blank() {
        let draft = RuleDraft {
            class: "   ".to_string(),
            rounding: "  ".to_string(),
            ..Default::default()
        };
        let (matcher, effects) = draft.into_matcher_effects();
        assert_eq!(matcher.class, None);
        assert_eq!(effects.rounding, None);
    }

    #[test]
    fn a_half_filled_move_pair_is_dropped() {
        // Hyprland's move takes { x, y }; there is no way to express "x only",
        // so a partial pair must not be emitted as a bogus rule.
        let draft = RuleDraft {
            move_x: "100".to_string(),
            size_h: "480".to_string(),
            ..Default::default()
        };
        let (_, effects) = draft.into_matcher_effects();
        assert_eq!(effects.r#move, None);
        assert_eq!(effects.size, None);
    }

    #[test]
    fn unparseable_numbers_are_dropped_not_defaulted() {
        // Mid-typing garbage must not silently become 0 — that would apply a
        // real rounding of 0 the user never asked for.
        let draft = RuleDraft {
            rounding: "abc".to_string(),
            opacity_active: "not-a-number".to_string(),
            ..Default::default()
        };
        let (_, effects) = draft.into_matcher_effects();
        assert_eq!(effects.rounding, None);
        assert_eq!(effects.opacity.active, None);
    }

    /// The whole chain the GUI actually exercises: form state -> model ->
    /// generated Lua. Guards the seam between this module and the codegen,
    /// which the per-layer tests on either side don't cover.
    #[test]
    fn an_advanced_draft_reaches_the_generated_lua() {
        let draft = RuleDraft {
            class: "discord".to_string(),
            floating: Some(false),
            initial_class: "Discord".to_string(),
            move_x: "cursor_x-(window_w*0.5)".to_string(),
            move_y: "40".to_string(),
            size_w: "60%".to_string(),
            size_h: "480".to_string(),
            opacity_active: "0.9".to_string(),
            opacity_inactive: "0.7".to_string(),
            opacity_override: true,
            ..Default::default()
        };
        let (matcher, effects) = draft.into_matcher_effects();
        let lua = hyprforge_windowrules::codegen::generate(&[Rule {
            name: "hyprforge-discord-1".to_string(),
            enabled: true,
            matcher,
            effects,
        }], &[]);

        assert!(lua.contains("initial_class = [[Discord]]"), "{lua}");
        // Emitted as `float`, which is what Hyprland calls the matcher —
        // the draft field and TOML key stay `floating`.
        assert!(lua.contains("float = false"), "{lua}");
        // A literal is emitted bare; an expression is quoted.
        assert!(lua.contains("move = { [[cursor_x-(window_w*0.5)]], 40 }"), "{lua}");
        assert!(lua.contains("size = { [[60%]], 480 }"), "{lua}");
        assert!(lua.contains("opacity = [[0.9 override 0.7 override]]"), "{lua}");
    }

    /// The headline case, end to end: what a user types into the form
    /// becomes the Lua that puts Discord on workspace 3 without yanking
    /// them to it.
    #[test]
    fn a_typed_workspace_reaches_the_generated_lua() {
        let draft = RuleDraft {
            class: "discord".to_string(),
            workspace: "3".to_string(),
            workspace_silent: true,
            ..Default::default()
        };
        let (matcher, effects) = draft.into_matcher_effects();
        let lua = hyprforge_windowrules::codegen::generate(&[Rule {
            name: "hyprforge-discord-1".to_string(),
            enabled: true,
            matcher,
            effects,
        }], &[]);
        assert!(lua.contains("workspace = [[3 silent]]"), "{lua}");
    }

    /// The checkbox can be left on with the field cleared. "Silently open on
    /// no workspace at all" isn't a rule, so it must not be written.
    #[test]
    fn silent_without_a_workspace_applies_nothing() {
        let draft = RuleDraft {
            class: "discord".to_string(),
            workspace: "   ".to_string(),
            workspace_silent: true,
            ..Default::default()
        };
        let (matcher, effects) = draft.into_matcher_effects();
        assert!(effects.workspace.is_empty());
        let lua = hyprforge_windowrules::codegen::generate(&[Rule {
            name: "hyprforge-discord-1".to_string(),
            enabled: true,
            matcher,
            effects,
        }], &[]);
        assert!(!lua.contains("workspace"), "{lua}");
    }

    fn client(class: &str, title: &str) -> Client {
        Client {
            class: class.to_string(),
            title: title.to_string(),
            mapped: true,
            ..Default::default()
        }
    }

    /// Sharing's "Apps hidden when sharing": the dialog offers the open
    /// apps by name and not one already on its list, Done waits for a
    /// change, the list waits for Apply, and Apply writes a rule that only
    /// hides.
    #[test]
    fn an_app_added_in_the_dialog_waits_for_apply_and_apply_writes_a_rule_that_only_hides_it() {
        crate::modules::with_temp_env(|_| {
            let mut m = WindowRulesModule::new().0;
            let _ = m.update(Message::OpenHide);
            assert!(m.hide_dialog_open());
            let _ = m.update(Message::HideClientsLoaded(Ok(vec![
                client("org.keepassxc.KeePassXC", "Passwords"),
                client("org.keepassxc.KeePassXC", "Another window"),
                client("com.mitchellh.ghostty", "hyprforge"),
            ])));
            let offered: Vec<String> = match &m.hide_dialog.as_ref().unwrap().picker {
                PickerState::Loaded(clients) => m.addable(clients, &[]).into_iter().map(|a| a.class).collect(),
                _ => Vec::new(),
            };
            assert_eq!(offered, ["com.mitchellh.ghostty", "org.keepassxc.KeePassXC"], "one per app, by name");
            let _ = m.update(Message::HideConfirm);
            assert!(m.hide_dialog_open(), "Done waits for a change");
            let keepass = OpenApp { class: "org.keepassxc.KeePassXC".into(), label: "Passwords".into() };
            let _ = m.update(Message::HideChosen(keepass));
            assert!(m.hidden_apps().is_empty(), "the dialog's list, not Sharing's, until Done");
            let _ = m.update(Message::HideConfirm);
            assert!(!m.hide_dialog_open());
            assert_eq!(m.hidden_apps(), ["org.keepassxc.KeePassXC"]);
            assert_eq!(m.hidden_change_count(), 1);
            let path = hyprforge_core::paths::window_rules_toml_path();
            assert!(!path.exists(), "nothing written before Apply");

            let _ = m.update(Message::ApplyHidden);
            assert_eq!(m.hidden_change_count(), 0);
            let stored = hyprforge_windowrules::storage::load(&path).unwrap();
            assert_eq!(stored.rules.len(), 1);
            let rule = &stored.rules[0];
            assert_eq!(rule.matcher, Matcher { class: Some("org.keepassxc.KeePassXC".into()), ..Matcher::default() });
            assert_eq!(rule.effects, Effects { no_screen_share: Some(true), ..Effects::default() });
            let lua = hyprforge_windowrules::codegen::generate(&stored.rules, &[]);
            assert!(lua.contains("no_screen_share = true"), "{lua}");

            // Offered again? No: it is on the list already.
            let _ = m.update(Message::OpenHide);
            let _ = m.update(Message::HideClientsLoaded(Ok(vec![client("org.keepassxc.KeePassXC", "Passwords")])));
            let card = m.hide_dialog(FontScale::default()).unwrap().card.view(900.0, FontScale::default());
            let shown = iced_test::simulator(card).find(HIDE_NOTHING_OPEN).is_ok();
            assert!(shown, "the only open app is hidden already, so there is nothing to offer");
        });
    }

    /// Cancel drops what was done in the dialog: Sharing's list and its
    /// bar are as they were.
    #[test]
    fn cancel_drops_the_dialogs_changes_and_sharing_is_as_it_was() {
        crate::modules::with_temp_env(|_| {
            let mut m = WindowRulesModule::new().0;
            m.render_fixture_hidden();
            let _ = m.update(Message::OpenHide);
            let _ = m.update(Message::Unhide("signal".into()));
            let _ = m.update(Message::HideChosen(OpenApp { class: "discord".into(), label: "Discord".into() }));
            let _ = m.update(Message::HideCancel);
            assert_eq!(m.hidden_apps(), ["org.keepassxc.KeePassXC", "signal"]);
            assert_eq!(m.hidden_change_count(), 0);
        });
    }

    /// Sharing shows one row however many apps are hidden — the point of
    /// the dialog — and the row names them without wrapping.
    #[test]
    fn sharing_shows_one_row_however_many_apps_are_hidden() {
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(hidden_summary(&[]), "None");
        assert_eq!(hidden_summary(&names(&["KeePassXC"])), "KeePassXC");
        assert_eq!(hidden_summary(&names(&["KeePassXC", "Signal"])), "KeePassXC and Signal");
        assert_eq!(hidden_summary(&names(&["A", "B", "C"])), "A, B and C");
        assert_eq!(hidden_summary(&names(&["A", "B", "C", "D", "E"])), "A, B, C and 2 more");
        crate::modules::with_temp_env(|_| {
            let mut m = WindowRulesModule::new().0;
            let rule = |class: &str| Rule {
                name: class.into(),
                enabled: true,
                matcher: Matcher { class: Some(class.into()), ..Matcher::default() },
                effects: Effects { no_screen_share: Some(true), ..Effects::default() },
            };
            m.rules = ["a", "b", "c", "d", "e", "f"].into_iter().map(rule).collect();
            let mut ui = iced_test::simulator(m.hidden_row(FontScale::default()));
            assert!(ui.find("A, B, C and 3 more").is_ok());
            assert!(ui.find("Manage").is_ok());
        });
    }

    /// Removing an app takes only its rule, after Apply, and leaves every
    /// other rule where it was — including one that hides a window *and*
    /// does more, which is the Window rules page's and never listed here.
    #[test]
    fn removing_an_app_takes_only_its_own_rule_and_a_rule_that_does_more_is_not_listed() {
        crate::modules::with_temp_env(|_| {
            let mut m = WindowRulesModule::new().0;
            let hide = |name: &str, class: &str| Rule {
                name: name.into(),
                enabled: true,
                matcher: Matcher { class: Some(class.into()), ..Matcher::default() },
                effects: Effects { no_screen_share: Some(true), ..Effects::default() },
            };
            let mut more = hide("more", "discord");
            more.effects.float = Some(true);
            m.rules = vec![hide("a", "signal"), more, hide("b", "keepassxc")];
            assert_eq!(m.hidden_apps(), ["signal", "keepassxc"]);
            let remove_signal = |m: &mut WindowRulesModule| {
                let _ = m.update(Message::OpenHide);
                let _ = m.update(Message::Unhide("signal".into()));
                let _ = m.update(Message::HideConfirm);
            };

            remove_signal(&mut m);
            assert_eq!(m.hidden_apps(), ["keepassxc"]);
            assert_eq!(m.rules.len(), 3, "nothing is removed before Apply");
            let _ = m.update(Message::DiscardHidden);
            assert_eq!(m.hidden_apps(), ["signal", "keepassxc"], "Discard puts it back");

            remove_signal(&mut m);
            let _ = m.update(Message::ApplyHidden);
            let names: Vec<&str> = m.rules.iter().map(|r| r.name.as_str()).collect();
            assert_eq!(names, ["more", "b"], "only its rule went, and nothing moved");
        });
    }

    #[test]
    fn an_app_nobody_names_is_called_by_its_class_last_part_raised() {
        assert_eq!(class_label("org.keepassxc.KeePassXC"), "KeePassXC");
        assert_eq!(class_label("signal"), "Signal");
        assert_eq!(class_label("com.mitchellh.ghostty"), "Ghostty");
        assert_eq!(class_label(""), "");
    }

    /// An unreadable `window-rules.toml` is one row on Sharing, not an
    /// empty list claiming nothing is hidden.
    #[test]
    fn an_unreadable_rules_file_says_so_on_sharing_and_offers_nothing() {
        crate::modules::with_temp_env(|_| {
            let path = hyprforge_core::paths::window_rules_toml_path();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "rules = [not toml\n").unwrap();
            let m = WindowRulesModule::new().0;
            let mut ui = iced_test::simulator(m.hidden_row(FontScale::default()));
            assert!(ui.find(HIDE_UNREADABLE_RULES).is_ok());
            assert!(ui.find("Manage").is_err() && ui.find("Add an app").is_err(), "nothing to press");
        });
    }

    /// Opens a draft and shows the picker with two windows, one of which
    /// shares nothing with the other so a mixed-up index is visible.
    fn with_picker(f: impl FnOnce(&mut WindowRulesModule)) {
        with_isolated_module(|m| {
            m.draft = Some(RuleDraft::default());
            m.picker = Some(PickerState::Loaded(vec![
                client("com.mitchellh.ghostty", "hyprforge"),
                client("dev.zed.Zed", "hyprland.lua"),
            ]));
            f(m);
        });
    }

    #[test]
    fn picking_a_window_fills_the_class_and_leaves_the_title_alone() {
        with_picker(|m| {
            let _ = m.update(Message::PickClass(1));
            let draft = m.draft.as_ref().unwrap();
            assert_eq!(draft.class, "dev.zed.Zed");
            assert_eq!(draft.title, "", "the title is a separate, deliberate choice");
        });
    }

    #[test]
    fn adding_the_title_is_a_second_explicit_action() {
        with_picker(|m| {
            let _ = m.update(Message::PickClass(0));
            let _ = m.update(Message::PickTitle(0));
            let draft = m.draft.as_ref().unwrap();
            assert_eq!(draft.class, "com.mitchellh.ghostty");
            assert_eq!(draft.title, "hyprforge");
        });
    }

    /// An index only means anything against the list it was rendered from.
    /// Out of range must be dropped, not panic — indexing a Vec here would
    /// take the whole app down.
    #[test]
    fn a_stale_index_is_ignored_rather_than_panicking() {
        with_picker(|m| {
            let _ = m.update(Message::PickClass(99));
            assert_eq!(m.draft.as_ref().unwrap().class, "");
        });
    }

    #[test]
    fn picking_while_the_picker_is_closed_does_nothing() {
        with_isolated_module(|m| {
            m.draft = Some(RuleDraft::default());
            m.picker = None;
            let _ = m.update(Message::PickClass(0));
            assert_eq!(m.draft.as_ref().unwrap().class, "");
        });
    }

    /// Closing the picker while the hyprctl call is still running must not
    /// have the result reopen it underneath the user.
    #[test]
    fn a_response_arriving_after_close_is_discarded() {
        with_picker(|m| {
            let _ = m.update(Message::ClosePicker);
            let _ = m.update(Message::ClientsLoaded(Ok(vec![client("late", "arrival")])));
            assert!(m.picker.is_none(), "a closed picker must stay closed");
        });
    }

    /// No Hyprland is not an error dialog — the fields still work by hand.
    #[test]
    fn an_unavailable_compositor_leaves_the_form_usable() {
        with_isolated_module(|m| {
            m.draft = Some(RuleDraft::default());
            let _ = m.update(Message::OpenPicker);
            let _ = m.update(Message::ClientsLoaded(Err("could not run hyprctl".into())));
            assert!(matches!(m.picker, Some(PickerState::Unavailable(_))));
            assert!(m.error.is_none(), "this must not surface as a module-level error");
        });
    }

    fn monitor(name: &str, desc: &str) -> Monitor {
        Monitor { name: name.to_string(), description: desc.to_string() }
    }

    /// A pin must store the EDID description, not the connector — that's the
    /// whole reason it survives a replug.
    #[test]
    fn choosing_a_monitor_stores_its_description_not_its_connector() {
        with_isolated_module(|m| {
            m.monitors = vec![monitor("DP-3", "GWD ARZOPA")];
            let _ = m.update(Message::AddWorkspacePin);
            let choice = MonitorChoice::from_monitor(&m.monitors[0]);
            let _ = m.update(Message::PinMonitor(0, choice));
            assert_eq!(m.workspace_rules[0].monitor, "desc:GWD ARZOPA");
        });
    }

    /// A monitor that reports no description can only be named by connector;
    /// a bare `desc:` would match nothing at all.
    #[test]
    fn a_monitor_without_a_description_is_pinned_by_connector() {
        let choice = MonitorChoice::from_monitor(&monitor("HDMI-A-1", ""));
        assert_eq!(choice.selector, "HDMI-A-1");
    }

    /// Unplugging the monitor a pin points at must not make the pin look
    /// blank — editing anything else on the row would then quietly clear it.
    #[test]
    fn a_pin_for_a_disconnected_monitor_still_shows_what_it_points_at() {
        let stored = MonitorChoice::from_stored("desc:GWD ARZOPA");
        assert_eq!(stored.selector, "desc:GWD ARZOPA");
        assert!(stored.to_string().contains("not connected"));
    }

    /// Setup writes the notification blur as layer rules into the same
    /// `window-rules.toml` this page saves whole. A page that dropped
    /// what it does not edit would delete them on its first save.
    /// The same stale-index trap as the Keyboard page's editor: a reload
    /// under an open edit must re-point it at its rule by name, and close
    /// it if the rule is gone, never leave it indexing the old list.
    #[test]
    fn an_open_edit_follows_its_rule_across_a_reload() {
        crate::modules::with_temp_env(|_| {
            let path = hyprforge_core::paths::window_rules_toml_path();
            let rule = |name: &str| Rule {
                name: name.into(),
                enabled: true,
                matcher: Default::default(),
                effects: Default::default(),
            };
            let mut m = WindowRulesModule::new().0;
            m.rules = vec![rule("a"), rule("b")];
            m.draft = Some(RuleDraft::from_rule(1, &m.rules[1]));

            let save = |rules: Vec<Rule>| {
                hyprforge_windowrules::storage::save(
                    &path,
                    &hyprforge_windowrules::storage::Rules { rules, ..Default::default() },
                )
                .unwrap()
            };
            save(vec![rule("b")]);
            m.reload_store();
            let draft = m.draft.as_ref().expect("its rule is still there");
            assert_eq!(draft.editing_index, Some(0));
            assert_eq!(m.name_for(draft), "b");

            save(vec![rule("a")]);
            m.reload_store();
            assert!(m.draft.is_none(), "an edit of a rule that is gone is closed");
        });
    }

    #[test]
    fn a_save_from_this_page_keeps_the_layer_rules_setup_added() {
        crate::modules::with_temp_env(|_| {
            let path = hyprforge_core::paths::window_rules_toml_path();
            let blur = hyprforge_windowrules::LayerRule {
                name: "hyprforge-notif-blur".into(),
                enabled: true,
                namespace: "^notif$".into(),
                blur: Some(true),
            };
            hyprforge_windowrules::storage::save(
                &path,
                &hyprforge_windowrules::storage::Rules {
                    layer_rules: vec![blur.clone()],
                    ..Default::default()
                },
            )
            .unwrap();

            let mut m = WindowRulesModule::new().0;
            let _ = m.update(Message::AddWorkspacePin);
            let _ = m.update(Message::PinWorkspace(0, "name:gaming".into()));

            let saved = hyprforge_windowrules::storage::load(&path).unwrap();
            assert_eq!(saved.workspace_rules.len(), 1, "the pin was saved");
            assert_eq!(saved.layer_rules, vec![blur], "and the layer rule survived it");
        });
    }

    /// The Setup-added blur can be seen, turned off and removed here, and
    /// a rule added here is saved under a name of its own.
    #[test]
    fn layer_rules_can_be_added_edited_and_removed() {
        crate::modules::with_temp_env(|_| {
            let path = hyprforge_core::paths::window_rules_toml_path();
            let blur = hyprforge_windowrules::LayerRule {
                name: "hyprforge-notif-blur".into(),
                enabled: true,
                namespace: "^notif$".into(),
                blur: Some(true),
            };
            hyprforge_windowrules::storage::save(
                &path,
                &hyprforge_windowrules::storage::Rules { layer_rules: vec![blur], ..Default::default() },
            )
            .unwrap();

            let mut m = WindowRulesModule::new().0;
            assert_eq!(m.layer_rules.len(), 1, "the Setup rule is listed");
            let _ = m.update(Message::LayerEnabled(0, false));
            let _ = m.update(Message::AddLayerRule);
            let _ = m.update(Message::LayerNamespace(1, "^waybar$".into()));
            let saved = hyprforge_windowrules::storage::load(&path).unwrap();
            assert!(!saved.layer_rules[0].enabled, "turned off, and kept");
            assert_eq!(saved.layer_rules[1].namespace, "^waybar$");
            assert_eq!(saved.layer_rules[1].blur, Some(true), "a new rule is for blur");
            assert_ne!(saved.layer_rules[1].name, saved.layer_rules[0].name);

            let _ = m.update(Message::DeleteLayerRule(0));
            assert_eq!(m.layer_rules.len(), 2, "one press only arms the row");
            let _ = m.update(Message::DeleteLayerRuleConfirm(0));
            let saved = hyprforge_windowrules::storage::load(&path).unwrap();
            assert_eq!(saved.layer_rules.len(), 1);
            assert_eq!(saved.layer_rules[0].namespace, "^waybar$");
        });
    }

    /// A stale index from a row that is gone is inert, as for pins.
    #[test]
    fn editing_a_layer_rule_that_is_gone_does_nothing() {
        with_isolated_module(|m| {
            let _ = m.update(Message::DeleteLayerRuleConfirm(2));
            let _ = m.update(Message::LayerNamespace(2, "x".into()));
            assert!(m.layer_rules.is_empty());
        });
    }

    #[test]
    fn pins_can_be_added_and_removed() {
        with_isolated_module(|m| {
            let _ = m.update(Message::AddWorkspacePin);
            let _ = m.update(Message::AddWorkspacePin);
            assert_eq!(m.workspace_rules.len(), 2);
            let _ = m.update(Message::PinWorkspace(1, "name:gaming".into()));

            // Removing takes two presses, same as a rule.
            let _ = m.update(Message::DeleteWorkspacePin(0));
            assert_eq!(m.workspace_rules.len(), 2, "one press only arms the row");
            let _ = m.update(Message::DeleteWorkspacePinConfirm(0));
            assert_eq!(m.workspace_rules.len(), 1);
            assert_eq!(m.workspace_rules[0].workspace, "name:gaming");
        });
    }

    /// Deleting past the end has to be inert rather than panicking — the
    /// same stale-index hazard the picker has.
    #[test]
    fn editing_a_pin_that_is_gone_does_nothing() {
        with_isolated_module(|m| {
            let _ = m.update(Message::DeleteWorkspacePinConfirm(3));
            let _ = m.update(Message::PinWorkspace(3, "x".into()));
            assert!(m.workspace_rules.is_empty());
        });
    }

    /// The same ordering defect that cost a real user their binds in the
    /// Shortcuts module: nothing may be deleted from the user's config
    /// unless the store was actually written first.
    #[test]
    fn a_failed_save_leaves_the_users_config_untouched() {
        with_isolated_module(|m| {
            let dir = tempfile::tempdir().unwrap();
            let config = dir.path().join("hyprland.lua");
            let source = "hl.window_rule({ match = { class = [[discord]] }, float = true })\n";
            std::fs::write(&config, source).unwrap();

            m.store_unreadable = Some("simulated unreadable store".to_string());
            m.import_review = Some(ImportState::Ready(ImportReview {
                rules: vec![ImportCandidateRule {
                    matcher: Matcher { class: Some("discord".into()), ..Default::default() },
                    effects: Effects::default(),
                    enabled: true,
                    checked: true,
                    already_imported: false,
                    dropped: Vec::new(),
                    source_path: config.clone(),
                    line: Some(1),
                }],
                workspace_rules: Vec::new(),
                failures: Vec::new(),
            }));
            let _ = m.update(Message::ImportConfirm);

            assert_eq!(
                std::fs::read_to_string(&config).unwrap(),
                source,
                "nothing may be removed when the store wasn't written"
            );
            assert!(m.error.is_some(), "and the failure has to be visible");
        });
    }

    /// An unreadable store is not an empty one.
    #[test]
    fn an_unreadable_store_is_never_overwritten() {
        with_isolated_module(|m| {
            let path = hyprforge_core::paths::window_rules_toml_path();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let precious = "this file did not parse but must survive\n";
            std::fs::write(&path, precious).unwrap();

            m.store_unreadable = Some("expected an equals".to_string());
            m.rules.push(fully_populated_rule());

            assert!(m.persist().is_err());
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                precious,
                "the unparseable file must be left exactly as it was"
            );
        });
    }

    /// A rule is a page of fields to reconstruct from memory, so an
    /// accidental click must not be able to destroy one.
    #[test]
    fn deleting_a_rule_takes_two_presses() {
        with_isolated_module(|m| {
            m.rules = vec![fully_populated_rule()];

            let _ = m.update(Message::Delete(0));
            assert_eq!(m.rules.len(), 1, "one press must not delete anything");
            assert_eq!(m.pending_delete, Some(PendingDelete::Rule(0)));

            let _ = m.update(Message::DeleteCancel);
            assert_eq!(m.rules.len(), 1);
            assert_eq!(m.pending_delete, None, "cancelling disarms the row");

            let _ = m.update(Message::Delete(0));
            let _ = m.update(Message::DeleteConfirm(0));
            assert!(m.rules.is_empty());
            assert_eq!(m.pending_delete, None);
        });
    }

    /// Arming one list must not leave a stale armed row in the other.
    #[test]
    fn arming_a_pin_disarms_an_armed_rule() {
        with_isolated_module(|m| {
            m.rules = vec![fully_populated_rule()];
            let _ = m.update(Message::AddWorkspacePin);
            let _ = m.update(Message::Delete(0));
            let _ = m.update(Message::DeleteWorkspacePin(0));
            assert_eq!(m.pending_delete, Some(PendingDelete::WorkspacePin(0)));
        });
    }

    /// Adding a row before typing into it is the normal flow, so a blank pin
    /// must be storable and simply not emitted.
    #[test]
    fn a_half_filled_pin_is_kept_but_generates_nothing() {
        with_isolated_module(|m| {
            let _ = m.update(Message::AddWorkspacePin);
            let _ = m.update(Message::PinDefault(0, true));
            assert_eq!(m.workspace_rules.len(), 1);
            let lua = hyprforge_windowrules::codegen::generate(&[], &m.workspace_rules);
            assert!(!lua.contains("workspace_rule"), "{lua}");
        });
    }

    #[test]
    fn move_expressions_survive_verbatim_for_the_codegen_to_quote() {
        let draft = RuleDraft {
            move_x: "cursor_x-(window_w*0.5)".to_string(),
            move_y: "100".to_string(),
            ..Default::default()
        };
        let (_, effects) = draft.into_matcher_effects();
        assert_eq!(
            effects.r#move,
            Some(["cursor_x-(window_w*0.5)".to_string(), "100".to_string()])
        );
    }
}
