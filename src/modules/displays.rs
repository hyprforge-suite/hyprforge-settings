//! Displays and Saved layouts: what each screen shows and where the screens
//! sit, and the sets of screens this computer remembers.
//!
//! **Nothing here changes a screen until Apply.** Scale, resolution, refresh
//! rate, orientation, dragging a screen, swapping two identical ones and what
//! to do with another screen that is plugged in all edit a **draft** of the
//! layout in use ([`LayoutEditor`]); the shell's one bar offers Apply and
//! Discard while the draft differs from what displayd stores
//! ([`LayoutEditor::is_dirty`]), so a dropdown put back to its stored value
//! leaves nothing waiting. Apply sends displayd the policy and swap
//! differences, then every head's geometry, then asks for the reversible
//! apply ([`apply_plan`], pure) — and displayd's own keep-or-revert countdown
//! starts. That countdown **is** this page's Undo: after Keep there is no
//! "Saved · Undo" (a second Undo would start a second countdown for one
//! question), and after Go back the bar says so for [`UNDO_WINDOW`] with no
//! button.
//!
//! What acts at once, because displayd does it: **Use** a saved layout,
//! **Rename** and **Forget** it, **Start it** for the display service. Each
//! sits behind a busy guard, and a refusal is said on its own row.
//!
//! **A read that could not be made is never "nothing there".** displayd not
//! running, not answering and answering with an error are three different
//! states ([`Service`]); only the first replaces the rows with one sentence.
//!
//! **Nothing here runs without being asked, and no wait is unbounded.** Every
//! displayd call is bounded ([`bounded`]); `systemctl` goes through
//! [`super::user_service`] on the blocking pool.
//!
//! **A reply for an older request never overwrites a newer state.** Reads of
//! the list, of the layout in use and of the editor's layout each carry the
//! generation they were asked under.

use super::kb_layouts::Typed;
use super::layout_canvas::{CanvasHead, LayoutCanvas};
use super::reveal::{self, Highlighted};
use super::user_service::{SystemdUser, UserUnits};
use crate::dialog::OpenDialog;
use crate::module::{Applied, SearchEntry, SettingsModule};
use crate::places::Page;
use crate::staged::UNDO_WINDOW;
use hyprforge_core::displayd_proxy::DisplaydProxy;
use hyprforge_core::geometry::{logical_size, nearest_valid_scale};
use hyprforge_core::lua_setup::{self, HyprConfig, Placement};
use hyprforge_ui::density::ControlWidth;
use hyprforge_ui::theme::{self, spacing, FontScale, BASE_TEXT_SIZE};
use hyprforge_ui::widgets::{
    config_line, dropdown, dropdown_saying, field_pair, hint_text, meta_text, pending_label, primary_button, scaled_text,
    secondary_button, section, setting_list, text_field, FormDialog, LinkRow, SettingRow,
};
use iced::widget::{checkbox, column, container, row};
use iced::{Element, Length, Subscription, Task};
use serde::Deserialize;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Monitors goes first among the user's own `require()` calls, same
/// reasoning as window rules: the exact precedence of repeated
/// `hl.monitor()` calls for one output isn't documented, so the safer
/// default is the one that can't silently beat something the user wrote
/// themselves — theirs stays reachable either way `hl.monitor()` actually
/// resolves ties.
const MONITORS_PLACEMENT: Placement = Placement::BeforeUserRequires;

fn monitors_require_line() -> String {
    lua_setup::require_line("monitors")
}

/// The display service's own user unit: the one thing "Start it" starts.
const DISPLAYD_UNIT: &str = "hyprforge-displayd.service";

// The words. Every one is the approved drawing's (`mock-devices.html`,
// `design-devices.json`); nothing here explains itself.

/// The one row that replaces the screens while displayd is not running.
const NOT_RUNNING: &str = "Screens can't be changed because the display service isn't running";
/// Said under Start it when starting did not bring the service up.
const COULDNT_START: &str = "Couldn't start it";
/// What the bar says when Apply was refused: the draft is kept.
const COULDNT_CHANGE: &str = "Couldn't change the screens";
/// In place of the rows while displayd cannot read its own settings.
const UNREADABLE: &str = "Couldn't read your screen settings";
const CONFIG_ALSO_SETS: &str = "Your Hyprland config also sets screens";
const MAY_UNDO: &str = "It may undo these settings when Hyprland reloads";
const MIXED_UP: &str = "These two screens are mixed up";
const NEEDS_A_NAME: &str = "Needs a name";
const NAME_TAKEN: &str = "Another layout is called that";
const COULDNT_RENAME: &str = "Couldn't rename it";
const WENT_BACK: &str = "Went back to the old settings";
const ANOTHER_SCREEN: &str = "When another screen is plugged in";
const IN_USE: &str = "In use";
/// The row Bring-in is, until D5 makes it an offer that appears only when
/// the person's config has something to bring in.
const BRING_IN: &str = "Bring in screens from your Hyprland config";

/// What a person is told about a layout's name: the one the drawing uses
/// for a head it can say nothing better about.
const BUILT_IN_SCREEN: &str = "Built-in screen";

/// Full geometry for one stored profile, fetched on demand for the
/// editor — `ListProfiles`' summary row doesn't carry per-head detail. Field
/// names/renames mirror `hyprforge_displayd::profile::Profile` exactly, since
/// it's what `GetProfile` serializes; kept as a local, GUI-only type rather
/// than a dependency on the (Wayland-heavy) daemon crate.
#[derive(Clone, Deserialize, PartialEq)]
pub struct ProfileDetail {
    id: String,
    name: String,
    extra_output_policy: String,
    head_swaps: Vec<(String, String)>,
    #[serde(rename = "head")]
    heads: Vec<HeadDetail>,
}

impl std::fmt::Debug for ProfileDetail {
    /// Which layout and how many screens — never its name, which a person
    /// typed: nothing typed is printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProfileDetail").field("id", &self.id).field("heads", &self.heads.len()).finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
struct HeadDetail {
    make: String,
    model: String,
    #[allow(dead_code)]
    serial: String,
    connector_hint: String,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    refresh_mhz: i32,
    scale: f64,
    transform: String,
    enabled: bool,
}

/// Connector prefixes the kernel uses for internal panels. A laptop's own
/// screen is "Built-in screen" to everyone except the DRM subsystem.
const BUILTIN_CONNECTOR_PREFIXES: [&str; 3] = ["edp", "lvds", "dsi"];

fn is_built_in(connector: &str) -> bool {
    let connector = connector.to_ascii_lowercase();
    BUILTIN_CONNECTOR_PREFIXES.iter().any(|p| connector.starts_with(p))
}

impl HeadDetail {
    /// The size this head occupies in layout space, which is what the
    /// arrangement canvas has to draw.
    ///
    /// `width`/`height` are physical pixels, but `x`/`y` are logical, so
    /// drawing the pixel figures mixes two coordinate systems: a 2560x1600
    /// panel at scale 1.67 covers 1536x960 of layout, not 2560x1600. Sizing
    /// the rectangles in pixels made a heavily-scaled laptop panel look
    /// bigger than a physically larger external, and overlapped monitors
    /// that don't overlap.
    ///
    /// A quarter-turn transform swaps the two, as it does for the
    /// compositor.
    fn logical_size(&self) -> (i32, i32) {
        let w = logical_size(self.width, self.scale);
        let h = logical_size(self.height, self.scale);
        match self.transform.as_str() {
            "Rotate90" | "Rotate270" | "Flipped90" | "Flipped270" => (h, w),
            _ => (w, h),
        }
    }

    /// What this screen is called before two of them are told apart: the
    /// model ("Dell U2723QE"), else the make, else nothing — and a laptop's
    /// own panel is "Built-in screen" whatever its EDID says, because its
    /// model is a part number (`0x0BC9`) no more meaningful than the
    /// connector. `None` is a screen that reports nothing usable.
    fn base_name(&self) -> Option<String> {
        if is_built_in(&self.connector_hint) {
            return Some(BUILT_IN_SCREEN.to_string());
        }
        let (make, model) = (self.make.trim(), self.model.trim());
        if !model.is_empty() {
            Some(model.to_string())
        } else if !make.is_empty() {
            Some(make.to_string())
        } else {
            None
        }
    }
}

/// What to call `head`, among `all` the screens of its layout: a name a
/// person would recognise, never the socket it is plugged into.
///
/// The model, else the make, else "Screen N" counted in connector order among
/// the screens that report nothing; "Built-in screen" for a laptop's panel
/// (the word Home uses for it too). Two screens that come out the same — two
/// identical monitors report one EDID — are numbered in connector order,
/// "Dell U2723QE 1" and "Dell U2723QE 2": the connector is the one thing that
/// differs and it decides which is which, but it is not what is said. The
/// connector is config, and is shown only behind **Show config names**.
fn screen_name(head: &HeadDetail, all: &[HeadDetail]) -> String {
    let Some(base) = head.base_name() else {
        let nameless_before = all
            .iter()
            .filter(|h| h.base_name().is_none() && h.connector_hint < head.connector_hint)
            .count();
        return format!("Screen {}", nameless_before + 1);
    };
    let mut sharing: Vec<&HeadDetail> = all.iter().filter(|h| h.base_name().as_deref() == Some(base.as_str())).collect();
    if sharing.len() < 2 {
        return base;
    }
    sharing.sort_by(|a, b| a.connector_hint.cmp(&b.connector_hint));
    let rank = sharing.iter().position(|h| h.connector_hint == head.connector_hint).unwrap_or(0);
    format!("{base} {}", rank + 1)
}

/// The two screens a swap is about: the first two that share one name, in
/// connector order. `None` when no two do — two identical monitors are the
/// only case displayd cannot tell apart from their EDID.
fn identical_pair(heads: &[HeadDetail]) -> Option<(String, String)> {
    let mut sorted: Vec<&HeadDetail> = heads.iter().collect();
    sorted.sort_by(|a, b| a.connector_hint.cmp(&b.connector_hint));
    for (at, first) in sorted.iter().enumerate() {
        let name = first.base_name();
        if name.is_none() {
            continue;
        }
        if let Some(second) = sorted[at + 1..].iter().find(|other| other.base_name() == name) {
            return Some((first.connector_hint.clone(), second.connector_hint.clone()));
        }
    }
    None
}

/// "Dell U2723QE" / "Dell U2723QE and Built-in screen" / "A, B and C": a
/// layout's screens, as the row says what it holds.
fn screens_phrase(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// One entry in a screen picker. Carries the `connector_hint` as the
/// identity (that's what every message and D-Bus call is keyed on) while
/// showing the screen's name.
#[derive(Debug, Clone, PartialEq)]
struct HeadChoice {
    hint: String,
    label: String,
}

impl std::fmt::Display for HeadChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.label)
    }
}

/// The scale steps offered in the dropdown, matching what Windows exposes.
///
/// These are only the *targets*: each is moved to the nearest scale the
/// head can actually be set to before it's offered, because most of them
/// don't divide a given resolution cleanly and the compositor would
/// silently substitute one that does (see
/// [`hyprforge_core::geometry::nearest_valid_scale`]).
const SCALE_PRESETS: [f64; 6] = [1.0, 1.25, 1.5, 1.75, 2.0, 2.25];

/// A scale the selected head can genuinely be set to. `percent` is the
/// exact value; the label rounds it for display only — the two differ,
/// since an achievable scale is rarely a whole percentage.
#[derive(Debug, Clone, Copy)]
struct ScaleChoice {
    percent: f64,
}

impl PartialEq for ScaleChoice {
    fn eq(&self, other: &Self) -> bool {
        // Whole-percent tolerance: the pick_list only needs to recognise
        // which entry is selected, and the stored value round-trips through
        // a formatted string.
        (self.percent - other.percent).abs() < 0.5
    }
}

impl Eq for ScaleChoice {}

/// The scale dropdown's contents for a `width`x`height` head, and which
/// entry is selected, given the draft field's percentage.
///
/// Every value offered is one the panel can genuinely take: the standard
/// steps are moved to the nearest achievable scale, and so is the head's
/// current one. Snapping the current value matters as much as snapping the
/// presets — a profile can hold a scale this panel can't take (hand-edited,
/// learned from different hardware, or written by a Hyprforge that had the
/// rule wrong), and offering it unchanged would let someone pick a value the
/// compositor is guaranteed to replace.
///
/// An achievable off-preset scale is still offered, so an existing 160%
/// profile stays representable rather than being dropped to the nearest
/// preset and silently rescaling a working setup.
fn scale_choices(width: i32, height: i32, field_scale: &str) -> (Vec<ScaleChoice>, Option<f64>) {
    let current = field_scale
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|pct| *pct > 0.0)
        .map(|pct| nearest_valid_scale(width, height, pct / 100.0) * 100.0);

    let mut options: Vec<ScaleChoice> = SCALE_PRESETS
        .iter()
        .map(|nominal| ScaleChoice {
            percent: nearest_valid_scale(width, height, *nominal) * 100.0,
        })
        .collect();
    if let Some(current) = current {
        if !options.iter().any(|c| (c.percent - current).abs() < 0.5) {
            options.push(ScaleChoice { percent: current });
        }
    }
    options.sort_by(|a, b| a.percent.total_cmp(&b.percent));
    // Several presets can snap onto the same achievable scale — on a
    // 2560x1600 panel both 150% and 160% land on 1.6 — and the list must not
    // show it twice.
    options.dedup_by(|a, b| (a.percent - b.percent).abs() < 0.5);
    (options, current)
}

impl std::fmt::Display for ScaleChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // A whole percentage as one; one the panel can only take as a
        // fraction (5/3) as itself, to two places: "166.67%".
        let rounded = self.percent.round();
        if (self.percent - rounded).abs() < 0.005 {
            write!(f, "{}%", rounded as i64)
        } else {
            write!(f, "{:.2}%", self.percent)
        }
    }
}

/// One entry in the resolution/refresh-rate dropdown — populated from the
/// head's *live* supported modes (see `available_modes` on the daemon),
/// since a stored profile only ever remembers the one mode it was saved
/// with, not the full list a physical head supports.
#[derive(Debug, Clone, PartialEq)]
pub struct ModeOption {
    width: i32,
    height: i32,
    refresh_mhz: i32,
    preferred: bool,
}

impl std::fmt::Display for ModeOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} x {} @ {:.0}Hz{}",
            self.width,
            self.height,
            self.refresh_mhz as f64 / 1000.0,
            if self.preferred { " (recommended)" } else { "" }
        )
    }
}

/// A distinct resolution, independent of refresh rate.
///
/// Windows and macOS both split these into two controls: you pick a
/// resolution, then a refresh rate valid *for* it. One combined
/// "2560 x 1600 @ 165Hz" list multiplies out to every mode a monitor
/// supports, which on a modern panel is dozens of near-identical rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolutionOption {
    width: i32,
    height: i32,
    preferred: bool,
}

impl std::fmt::Display for ResolutionOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} × {}{}",
            self.width,
            self.height,
            if self.preferred { " (recommended)" } else { "" }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefreshOption {
    mhz: i32,
}

impl std::fmt::Display for RefreshOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let hz = self.mhz as f64 / 1000.0;
        // Rates like 59.94 are real and must not be rounded away, but the
        // common integer case shouldn't read "165.000 Hz".
        if (hz - hz.round()).abs() < 0.01 {
            write!(f, "{:.0} Hz", hz)
        } else {
            write!(f, "{:.2} Hz", hz)
        }
    }
}

/// Orientation options, in the words a person uses, in the same order as
/// `Transform`'s wire representation (`GetProfile`'s JSON / `Transform`'s
/// default serde variant names) — index-paired with `TRANSFORM_RAW` so a
/// label picked from the dropdown maps straight back to the string
/// `SetHeadGeometry` expects.
///
/// The four that turn a screen are always offered. A mirrored one
/// (`Flipped*`) is something a hand-written config sets and a person never
/// asks for here: it is shown as itself while it is what is stored, and
/// offered only then ([`orientation_options`]).
const TRANSFORM_LABELS: [&str; 8] = [
    "Landscape",
    "Portrait",
    "Landscape, upside down",
    "Portrait, upside down",
    "Landscape, mirrored",
    "Portrait, mirrored",
    "Landscape, upside down, mirrored",
    "Portrait, upside down, mirrored",
];
const TRANSFORM_RAW: [&str; 8] = [
    "Normal",
    "Rotate90",
    "Rotate180",
    "Rotate270",
    "Flipped",
    "Flipped90",
    "Flipped180",
    "Flipped270",
];

fn transform_to_label(raw: &str) -> &'static str {
    TRANSFORM_RAW
        .iter()
        .position(|r| *r == raw)
        .map(|i| TRANSFORM_LABELS[i])
        .unwrap_or(TRANSFORM_LABELS[0])
}

fn label_to_transform(label: &str) -> &'static str {
    TRANSFORM_LABELS
        .iter()
        .position(|l| *l == label)
        .map(|i| TRANSFORM_RAW[i])
        .unwrap_or(TRANSFORM_RAW[0])
}

/// What the Orientation dropdown offers: the four turns, and the mirrored
/// one the stored layout holds, if it does.
fn orientation_options(stored_transform: &str) -> Vec<String> {
    let mut options: Vec<String> = TRANSFORM_LABELS[..4].iter().map(|s| (*s).to_string()).collect();
    let stored = transform_to_label(stored_transform);
    if !options.iter().any(|o| o == stored) {
        options.push(stored.to_string());
    }
    options
}

/// The property-panel draft for whichever head is selected — text fields
/// so partial/invalid input (e.g. a bare "-" while typing a negative X)
/// never gets silently reformatted out from under the user, mirroring the
/// same pattern `RuleDraft` uses in the Window Rules module.
fn fields_from_head(h: &HeadDetail) -> (String, String, String, String, String, String, String) {
    (
        h.x.to_string(),
        h.y.to_string(),
        h.width.to_string(),
        h.height.to_string(),
        format!("{:.0}", h.refresh_mhz as f64 / 1000.0),
        // Full precision, not a whole percent: an achievable scale is rarely
        // round (5/3 is 166.796875%), and seeding "167" here meant editing
        // any *other* field committed 1.67 back onto the head — a scale the
        // panel can't take. The dropdown shows this rounded regardless.
        format!("{:.4}", h.scale * 100.0),
        transform_to_label(&h.transform).to_string(),
    )
}

/// Writes the property panel's draft fields straight into the selected
/// head as soon as they parse cleanly, mirroring how dragging on the
/// canvas already updates the head live — so there's no separate "Apply to
/// head" step to remember. Silently no-ops while a field is mid-edit and
/// not yet a valid number (e.g. a bare "-"); the last valid value stays in
/// effect until Save & Apply persists it.
fn commit_selected_head(editor: &mut LayoutEditor) {
    let Some(selected) = editor.selected.clone() else {
        return;
    };
    let parsed = (
        editor.field_x.trim().parse::<i32>(),
        editor.field_y.trim().parse::<i32>(),
        editor.field_width.trim().parse::<i32>(),
        editor.field_height.trim().parse::<i32>(),
        editor.field_refresh.trim().parse::<f64>(),
        editor.field_scale.trim().parse::<f64>(),
    );
    if let (Ok(x), Ok(y), Ok(width), Ok(height), Ok(refresh_hz), Ok(scale_pct)) = parsed {
        if width > 0 && height > 0 && refresh_hz > 0.0 && scale_pct > 0.0 {
            if let Some(head) = editor
                .profile
                .heads
                .iter_mut()
                .find(|h| h.connector_hint == selected)
            {
                head.x = x;
                head.y = y;
                head.width = width;
                head.height = height;
                head.refresh_mhz = (refresh_hz * 1000.0).round() as i32;
                // Snapped at the one point a scale is written, so the head
                // always holds a value the panel can genuinely take. The
                // draft field is text and an achievable scale is rarely
                // round — 175% on a 2560x1600 panel is really 5/3 — so
                // round-tripping through it drifts, and drift is exactly
                // what the compositor answers by silently substituting a
                // scale of its own.
                head.scale = nearest_valid_scale(width, height, scale_pct / 100.0);
                head.transform = label_to_transform(&editor.field_transform).to_string();
            }
        }
    }
}

/// Whether two scales are the same scale: the compositor's are fractions of
/// 120, and a text round trip drifts in the last places.
fn same_scale(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// Whether two heads are set the same way.
fn same_head(a: &HeadDetail, b: &HeadDetail) -> bool {
    true
        && true
        && a.width == b.width
        && a.height == b.height
        && a.refresh_mhz == b.refresh_mhz
        && same_scale(a.scale, b.scale)
        && a.transform == b.transform
        && a.enabled == b.enabled
}

/// A swap pair in one order, so `(a, b)` and `(b, a)` are the one pair.
fn normal_pair(pair: &(String, String)) -> (String, String) {
    if pair.0 <= pair.1 {
        pair.clone()
    } else {
        (pair.1.clone(), pair.0.clone())
    }
}

/// The pairs `swaps` holds, each in one order and the list in one order.
fn swap_set(swaps: &[(String, String)]) -> Vec<(String, String)> {
    let mut set: Vec<(String, String)> = swaps.iter().map(normal_pair).collect();
    set.sort();
    set.dedup();
    set
}

/// Whether two drafts of a layout are the same layout: every head set the
/// same way, the same policy and the same swaps. **The whole question "is
/// anything waiting"**: a dropdown returned to its stored value, a screen
/// dragged back to where it was, a swap pressed twice all come out equal, so
/// there and back leaves nothing for the bar to say.
fn same_layout(a: &ProfileDetail, b: &ProfileDetail) -> bool {
    a.extra_output_policy == b.extra_output_policy
        && swap_set(&a.head_swaps) == swap_set(&b.head_swaps)
        && a.heads.len() == b.heads.len()
        && a.heads.iter().all(|head| {
            b.heads.iter().find(|other| other.connector_hint == head.connector_hint).is_some_and(|other| same_head(head, other))
        })
}

/// What differs between one head and its stored self, a row at a time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct HeadDiff {
    scale: bool,
    resolution: bool,
    refresh: bool,
    orientation: bool,
    position: bool,
}

impl HeadDiff {
    fn of(draft: &HeadDetail, stored: &HeadDetail) -> Self {
        HeadDiff {
            scale: !same_scale(draft.scale, stored.scale),
            resolution: (draft.width, draft.height) != (stored.width, stored.height),
            refresh: draft.refresh_mhz != stored.refresh_mhz,
            orientation: draft.transform != stored.transform,
            position: (draft.x, draft.y) != (stored.x, stored.y),
        }
    }

    fn count(self) -> usize {
        [self.scale, self.resolution, self.refresh, self.orientation, self.position].into_iter().filter(|d| *d).count()
    }
}

/// One call Apply makes to displayd, in the order it makes them.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Call {
    SetPolicy { profile: String, policy: String },
    /// displayd's swap is a toggle of the pair: one call for each pair that
    /// is in one of the two layouts and not the other.
    SwapHeads { profile: String, a: String, b: String },
    SetGeometry { profile: String, head: HeadGeometry },
    /// The reversible apply, which is what starts displayd's countdown.
    ApplyReversible { profile: String },
}

/// What Apply sends displayd for `draft`, given `stored` as displayd holds
/// it now — in this order and no other:
///
/// 1. the policy, if it differs;
/// 2. a swap for every pair that differs;
/// 3. every head's geometry, **all** of them as this page always sent (a
///    layout's heads are one thing, and what is sent for a given edit must
///    not change);
/// 4. the reversible apply, only when `apply` — when the layout being
///    edited is the one in use. Editing another saved layout never puts it
///    on the screens out from under the person.
///
/// Policy and swap go first because they decide which stored head each
/// connector resolves to; the geometry written after them is written to the
/// right ones, and nothing but the last call changes what is on screen. Pure,
/// so the order is a test and not a promise.
pub(crate) fn apply_plan(draft: &ProfileDetail, stored: &ProfileDetail, apply: bool) -> Vec<Call> {
    let profile = draft.id.clone();
    let mut calls = Vec::new();
    if draft.extra_output_policy != stored.extra_output_policy {
        calls.push(Call::SetPolicy { profile: profile.clone(), policy: draft.extra_output_policy.clone() });
    }
    let (now, then) = (swap_set(&draft.head_swaps), swap_set(&stored.head_swaps));
    for (a, b) in now.iter().filter(|p| !then.contains(p)).chain(then.iter().filter(|p| !now.contains(p))) {
        calls.push(Call::SwapHeads { profile: profile.clone(), a: a.clone(), b: b.clone() });
    }
    for head in &draft.heads {
        calls.push(Call::SetGeometry {
            profile: profile.clone(),
            head: (
                head.connector_hint.clone(),
                head.x,
                head.y,
                head.width,
                head.height,
                head.refresh_mhz,
                head.scale,
                head.transform.clone(),
            ),
        });
    }
    if apply {
        calls.push(Call::ApplyReversible { profile });
    }
    calls
}

/// The layout in use as the page edits it: a draft over what displayd
/// stores, and the text fields of the selected head.
struct LayoutEditor {
    /// What displayd stores for this layout, as last read — and what the
    /// draft is compared with.
    stored: ProfileDetail,
    /// What the page shows: `stored` and every edit not yet applied.
    profile: ProfileDetail,
    selected: Option<String>,
    /// Live modes for `selected`'s connector, if it's currently connected —
    /// empty otherwise.
    available_modes: Vec<ModeOption>,
    /// Whether displayd has answered for the modes of `selected`: until it
    /// has, the page offers the stored mode and no typed fields.
    modes_answered: bool,
    field_x: String,
    field_y: String,
    field_width: String,
    field_height: String,
    field_refresh: String,
    field_scale: String,
    field_transform: String,
}

impl LayoutEditor {
    fn new(profile: ProfileDetail) -> Self {
        let mut editor = LayoutEditor {
            stored: profile.clone(),
            selected: profile.heads.first().map(|h| h.connector_hint.clone()),
            profile,
            available_modes: Vec::new(),
            modes_answered: false,
            field_x: String::new(),
            field_y: String::new(),
            field_width: String::new(),
            field_height: String::new(),
            field_refresh: String::new(),
            field_scale: String::new(),
            field_transform: String::new(),
        };
        editor.reseed();
        editor
    }

    /// Fills the text fields from the selected head.
    fn reseed(&mut self) {
        if let Some(head) = self.selected_head() {
            let (x, y, w, h, r, s, t) = fields_from_head(head);
            (self.field_x, self.field_y, self.field_width, self.field_height) = (x, y, w, h);
            (self.field_refresh, self.field_scale, self.field_transform) = (r, s, t);
        }
    }

    /// The arrangement is drawn only with two or more screens: with one it
    /// is a box holding a single rectangle that cannot be meaningfully dragged.
    fn shows_arrangement(&self) -> bool {
        self.profile.heads.len() > 1
    }

    /// Whether the selected screen's mode is typed — a width and a height and
    /// a rate — because displayd answered and listed no modes. Before it has
    /// answered the stored mode is offered, so the fields do not flash by.
    fn types_its_mode(&self) -> bool {
        self.modes_answered && self.available_modes.is_empty()
    }

    fn selected_head(&self) -> Option<&HeadDetail> {
        let hint = self.selected.as_ref()?;
        self.profile.heads.iter().find(|h| &h.connector_hint == hint)
    }

    fn stored_head(&self, connector: &str) -> Option<&HeadDetail> {
        self.stored.heads.iter().find(|h| h.connector_hint == connector)
    }

    /// Whether anything waits for Apply.
    fn is_dirty(&self) -> bool {
        !same_layout(&self.profile, &self.stored)
    }

    /// The selected head's differences from what is stored, for the dots on
    /// its rows.
    fn diff(&self) -> HeadDiff {
        match (self.selected_head(), self.selected.as_deref().and_then(|c| self.stored_head(c))) {
            (Some(draft), Some(stored)) => HeadDiff::of(draft, stored),
            _ => HeadDiff::default(),
        }
    }

    /// How many things differ: each head's rows, the policy, each swap.
    fn change_count(&self) -> usize {
        let heads: usize = self
            .profile
            .heads
            .iter()
            .filter_map(|h| Some(HeadDiff::of(h, self.stored_head(&h.connector_hint)?).count()))
            .sum();
        let policy = usize::from(self.profile.extra_output_policy != self.stored.extra_output_policy);
        let (now, then) = (swap_set(&self.profile.head_swaps), swap_set(&self.stored.head_swaps));
        let swaps = now.iter().filter(|p| !then.contains(p)).count() + then.iter().filter(|p| !now.contains(p)).count();
        heads + policy + swaps
    }
}

#[derive(Debug, Clone)]
pub struct ProfileInfo {
    pub id: String,
    pub name: String,
    /// Its screens, said as a person would ("Dell U2723QE and Built-in
    /// screen"). `None` when displayd did not say: a row with no hint, never
    /// one that claims an empty layout.
    pub screens: Option<String>,
}

#[derive(Clone)]
pub struct LoadedState {
    profiles: Vec<ProfileInfo>,
    current_fingerprint: String,
    competing_monitor_rules: Vec<String>,
    /// The daemon's own match, empty when nothing matches. Asked for
    /// directly because a superset/subset match can't be derived from the
    /// fingerprint — only an exact match shares its id with one.
    current_profile: String,
}

impl std::fmt::Debug for LoadedState {
    /// How many layouts, never their names.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedState").field("profiles", &self.profiles.len()).finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
pub enum SignalKind {
    /// Which layout, and how it was matched. The layout's name is not carried:
    /// a name a person typed is read from the layouts, not from a signal.
    ProfileApplied { id: String, tier: String },
    NewTopologySeen { summary: String },
    RevertPending { seconds: u32 },
    RevertResolved { reverted: bool },
}

/// Why a call to displayd came back with nothing, which is three different
/// things to say: it is not running, it did not answer, or it answered no.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    NotRunning,
    NotAnswering,
    Refused,
}

/// A failed call: what it means ([`Why`]) and displayd's or zbus's own words
/// for it, which are for the dim config line and never for the page.
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    why: Why,
    text: String,
}

impl Failure {
    fn refused(text: impl Into<String>) -> Self {
        Failure { why: Why::Refused, text: text.into() }
    }

    fn not_answering(text: impl Into<String>) -> Self {
        Failure { why: Why::NotAnswering, text: text.into() }
    }

    fn from_zbus(e: &zbus::Error) -> Self {
        let why = match e {
            zbus::Error::MethodError(name, _, _) => why_of_error_name(name.as_str()),
            // No bus to talk to at all.
            zbus::Error::Address(_) | zbus::Error::InputOutput(_) => Why::NotRunning,
            _ => Why::Refused,
        };
        Failure { why, text: e.to_string() }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

/// A bare text is a refusal: it is what a test or a parse says.
impl From<String> for Failure {
    fn from(text: String) -> Self {
        Failure::refused(text)
    }
}

impl From<&str> for Failure {
    fn from(text: &str) -> Self {
        Failure::refused(text)
    }
}

/// What a D-Bus error name says about the service: nobody owns the name (not
/// running), or somebody said no. Collapsing the two would put "no screen
/// settings" on a machine whose display service is stopped.
fn why_of_error_name(name: &str) -> Why {
    if name.ends_with(".ServiceUnknown") || name.ends_with(".NameHasNoOwner") {
        Why::NotRunning
    } else if name.ends_with(".NoReply") || name.ends_with(".Timeout") || name.ends_with(".TimedOut") {
        Why::NotAnswering
    } else {
        Why::Refused
    }
}

/// What the last read of displayd said about displayd.
#[derive(Debug, Clone, PartialEq)]
enum Service {
    /// Nothing has come back yet: the page draws its title and nothing else.
    Unknown,
    Running,
    /// It is not there: the rows become one sentence.
    NotRunning,
    /// It is there and did not answer this time: the rows from the last
    /// answer stay, and nothing claims what is in use.
    NotAnswering,
    /// It answered, and what it answered was no: its own settings could not
    /// be read.
    Unreadable(String),
}

#[derive(Debug, Clone)]
pub enum Message {
    /// Read the layouts again (Ctrl+R, opening the page).
    Refresh,
    /// An answer, with the generation it was asked under.
    Loaded(u64, Result<LoadedState, Failure>),
    /// Which of this module's pages is on screen, if either.
    Viewing(Option<Page>),
    /// A link row: another page.
    Open(Page),
    /// Use a saved layout: displayd applies it, and its countdown starts.
    Apply(String),
    Applied(String, Result<(), Failure>),
    /// A saved layout's row was pressed: its dialog.
    OpenLayout(String),
    RenameInput(Typed),
    RenameSubmit,
    RenameCancelled,
    Renamed(Result<(), Failure>),
    /// The dialog's Forget: acts at once and closes the dialog.
    ForgetNow,
    Forgotten(String, Result<(), Failure>),
    KeepLayout,
    RevertLayoutNow,
    RevertActionDone(Result<(), Failure>),
    /// One tick of the revert countdown.
    RevertTick,
    /// What the provisional change changed, as the daemon describes it.
    RevertChanges(Vec<String>),
    SignalReceived(SignalKind),
    /// The layout in use, read for the editor: the generation it was asked
    /// under, and what it said.
    LayoutLoaded(u64, Result<ProfileDetail, Failure>),
    /// The daemon's answer for the current layout's monitors: which request
    /// it answers, which layout, and what it said. Home's, and nobody else's.
    CurrentLayoutRead(u64, String, Result<ProfileDetail, Failure>),
    SelectHead(String),
    ModesLoaded(String, Vec<(i32, i32, i32, bool)>),
    HeadDragMoved(String, i32, i32),
    FieldWidth(String),
    FieldHeight(String),
    FieldRefresh(String),
    FieldScale(String),
    FieldTransform(String),
    /// Swap the two identical screens' settings: staged, with the layout.
    SwapThem,
    /// What to do with another screen that is plugged in: staged.
    PolicyChosen(String),
    /// Apply: hand the draft to the daemon. The only thing that changes what
    /// is on screen — see [`LayoutEditor::is_dirty`].
    ApplyEditor,
    /// Throw the edits away.
    DiscardEdits,
    LayoutSaved(Result<(), Failure>),
    ResolutionSelected(ResolutionOption),
    RefreshSelected(RefreshOption),
    /// Start the display service: acts at once.
    StartService,
    /// Whether the unit is installed (`None`: could not be asked).
    UnitChecked(Option<bool>),
    ServiceStarted(Result<(), String>),
    /// A moment after a start that worked: the service has had time to take
    /// its name on the bus.
    StartSettled,
    /// The "Went back" note's time is up (the generation it was shown under).
    WentBackExpired(u64),
    ImportFromConfig,
    ImportEvaluated((hyprforge_lua_import::ImportResult, Vec<LiveHead>)),
    /// Tick an entry that resolves to a connected display.
    ImportToggle(usize, bool),
    /// Write the checked entries' geometry into the current profile.
    ImportApply,
    ImportApplied(Result<(), Failure>),
    ImportClose,
    /// Outline a row, for a search result or a dialog that has just closed.
    Highlight(DisplayRow),
    HighlightEnded(Instant),
}

/// A row a search result or a closing dialog can outline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DisplayRow {
    Scale,
    Resolution,
    RefreshRate,
    Orientation,
    /// "When another screen is plugged in".
    Policy,
    /// A saved layout's row.
    Layout(String),
    /// Whatever row the dialog that has just closed came from: the module
    /// knows which, and says so when the outline is drawn.
    Closed,
}

/// The page a message opens, if it opens one.
pub(crate) fn opens(message: &Message) -> Option<Page> {
    match message {
        Message::Open(page) => Some(*page),
        _ => None,
    }
}

/// The dialog of a saved layout: its name as typed, and where the verb is.
struct RenameForm {
    id: String,
    /// What the dialog is titled: the layout's name when the card opened,
    /// not as it is being typed.
    title: String,
    name: String,
    /// Rename is on its way to displayd.
    busy: bool,
    /// displayd said no, and the dialog stays.
    refused: Option<String>,
}

impl std::fmt::Debug for RenameForm {
    /// How much was typed — never what: nothing typed is printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenameForm").field("name", &format_args!("<{} chars>", self.name.chars().count())).finish_non_exhaustive()
    }
}

/// Why Save cannot be pressed for `name`, if it cannot: nothing typed, or
/// another layout already has the name. A layout keeps its own name.
fn name_problem(name: &str, id: &str, profiles: &[ProfileInfo]) -> Option<&'static str> {
    let name = name.trim();
    if name.is_empty() {
        return Some(NEEDS_A_NAME);
    }
    let taken = profiles.iter().any(|p| p.id != id && p.name.trim().to_lowercase() == name.to_lowercase());
    taken.then_some(NAME_TAKEN)
}

/// The password-free question "where does the cursor start": the Name field.
static NAME_ID: std::sync::LazyLock<iced::widget::Id> = std::sync::LazyLock::new(|| iced::widget::Id::new("saved-layout-name"));

pub struct DisplaysModule {
    service: Service,
    /// Which read of the layouts is the one whose answer counts.
    load_gen: u64,
    profiles: Vec<ProfileInfo>,
    current_fingerprint: String,
    /// The profile the daemon actually matched/applied, tracked from the
    /// `ProfileApplied` signal (accurate for superset/subset matches too)
    /// and, as a fallback for the very first load, by comparing
    /// `current_fingerprint` against exact-match profile ids.
    current_profile_id: Option<String>,
    /// The monitors that are switched on in the *current* layout, read from
    /// the daemon for that profile and kept with its id. Home reads this,
    /// not the editor: the editor may hold unsaved changes, and neither is
    /// what is on the desk. Only [`Message::CurrentLayoutRead`] writes it.
    current_monitors: Option<(String, Vec<crate::states::Monitor>)>,
    /// Which request for the current layout's monitors is the one whose
    /// answer counts: bumped on each, so a late answer for an earlier one —
    /// or for a layout that has since stopped being current — is dropped.
    current_gen: u64,
    /// The request in flight, so a signal arriving twice asks once.
    current_fetching: Option<String>,
    /// The last read of the current layout failed: Home says nothing, and
    /// not the layout before.
    current_silent: bool,
    competing_monitor_rules: Vec<String>,
    /// Use is asking displayd for this layout: a second press does nothing.
    using: Option<String>,
    /// The layout a Use was refused for, said on its row.
    use_failed: Option<String>,
    /// A Forget is on its way; a second does nothing.
    forgetting: Option<String>,
    /// The layout a Forget was refused for, said on its row.
    forget_failed: Option<String>,
    renaming: Option<RenameForm>,
    /// Seconds left before the daemon rolls back a provisional display
    /// change. `None` means nothing is pending. The daemon owns the real
    /// deadline — this is only what the prompt counts down, so a stalled or
    /// killed GUI can't keep a bad layout alive.
    revert_seconds_left: Option<u32>,
    /// How long the countdown was when it started, so the prompt can
    /// draw how much of it is left rather than only a number. Set and
    /// cleared with `revert_seconds_left`, never on its own.
    revert_seconds_total: Option<u32>,
    /// What the provisional change changed, one line per output, so the
    /// prompt can say what it is asking about. Empty until the daemon
    /// answers, and for a daemon too old to. Cleared with `revert_seconds_left`.
    revert_changes: Vec<String>,
    /// The generation of the "Went back to the old settings" note that is
    /// showing, if one is. Never set by Keep: the countdown was the question
    /// and Keep answers it, with nothing left to say or to undo.
    went_back: Option<u64>,
    went_back_gen: u64,
    last_event: Option<String>,
    /// The layout in use, as the page edits it. Follows `current_profile_id`
    /// until a draft waits, and then is never replaced under it.
    editor: Option<LayoutEditor>,
    /// Which read of the editor's layout is the one whose answer counts:
    /// bumped by each request and by each edit, so a late answer can neither
    /// replace a newer one nor a draft.
    editor_gen: u64,
    /// The draft being written: what `stored` becomes if the write works,
    /// so an edit made meanwhile stays waiting.
    applying: Option<ProfileDetail>,
    /// Apply was refused: the draft is kept and this is displayd's own text.
    failure: Option<Failure>,
    /// Whether the display service's unit is installed: `None` is not known.
    unit_installed: Option<bool>,
    unit_asking: bool,
    starting: bool,
    start_failed: bool,
    /// The read asked a moment after a start worked: its answer says whether
    /// the service came up.
    settling: Option<u64>,
    /// The seam to `systemctl --user`: a fake in every test.
    units: Arc<dyn UserUnits>,
    highlight: Option<Highlighted<DisplayRow>>,
    /// The layout whose dialog has just closed, to outline its row.
    closed_on: Option<String>,
    /// Which Hyprland config the user has, for the `monitors.lua` fallback.
    /// Unlike Window Rules/Shortcuts, nothing here blocks on this — Displays
    /// works fully without it, since the daemon applies layouts live
    /// regardless. This only controls whether the daemon's generated
    /// `monitors.lua` is actually sourced by Hyprland, i.e. whether a layout
    /// survives the daemon simply not running.
    config: HyprConfig,
    /// Why setting up that fallback failed, said on the config-names line.
    setup_error: Option<String>,
    /// `None` when no import is in progress or under review.
    import_review: Option<ImportState>,
}

/// A hand-written `hl.monitor({...})` call, summarised for display.
///
/// Deliberately a local, GUI-owned type rather than a dependency on
/// `hyprforge-displayd` (which this module otherwise avoids entirely,
/// talking to the daemon only over D-Bus — the same reason
/// [`ProfileDetail`] mirrors that crate's `Profile` fields locally rather
/// than importing them). This is informational only, not a candidate to
/// add anywhere: see [`Message::ImportEvaluated`]'s handler for why a
/// hand-written monitor rule can't safely become a stored `Profile`.
struct ImportedMonitor {
    selector: String,
    disabled: bool,
    mode: Option<String>,
    position: Option<String>,
    scale: Option<String>,
    /// The live connector this entry's `output` selector resolves to, if
    /// that display is plugged in right now.
    ///
    /// This is the whole difference between an entry that can be imported
    /// and one that can only be described. A stored profile is keyed on the
    /// make/model/serial of really-observed hardware, and a `desc:` string
    /// encodes no serial — so a rule for a display that isn't connected
    /// cannot become a profile without inventing an identity. A rule for one
    /// that *is* connected needs no invention at all: the daemon already
    /// learned a profile for it, and the geometry can simply be written into
    /// that profile's head.
    target: Option<String>,
    /// Only meaningful when `target` is set.
    checked: bool,
}

/// One currently-connected output, from `GetCurrentLayout`.
///
/// Only the two fields needed to resolve an `output` selector. Mirrors
/// displayd's `Head` locally rather than depending on that crate, the same
/// as [`ProfileDetail`].
#[derive(Debug, Clone, Deserialize)]
pub struct LiveHead {
    connector: String,
    description: String,
}

impl ImportedMonitor {
    /// Which live connector this entry names, if any.
    ///
    /// Hyprland accepts either a bare connector (`DP-3`) or a
    /// `desc:<description>` selector; both are resolved here against what
    /// the compositor actually reports, so a rule naming a display that
    /// isn't plugged in resolves to nothing rather than to a guess.
    fn resolve(&self, live: &[LiveHead]) -> Option<String> {
        let selector = self.selector.trim();
        match selector.strip_prefix("desc:") {
            Some(desc) => live
                .iter()
                .find(|h| h.description.trim() == desc.trim())
                .map(|h| h.connector.clone()),
            None => live
                .iter()
                .find(|h| h.connector == selector)
                .map(|h| h.connector.clone()),
        }
    }

    /// The geometry this entry would write, as `SetHeadGeometry` wants it.
    ///
    /// `None` for anything that doesn't carry a full mode and position —
    /// those are the two the RPC can't default, and a partial import that
    /// silently filled in zeros would move a display somewhere the user
    /// never asked for.
    fn geometry(&self) -> Option<ImportGeometry> {
        let (width, height, refresh_mhz) = parse_mode(self.mode.as_deref()?)?;
        let (x, y) = parse_position(self.position.as_deref()?)?;
        Some(ImportGeometry {
            x,
            y,
            width,
            height,
            refresh_mhz,
            // Hyprland's own default when a monitor rule omits it.
            scale: self.scale.as_deref().and_then(|s| s.trim().parse().ok()).unwrap_or(1.0),
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct ImportGeometry {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    refresh_mhz: i32,
    scale: f64,
}

/// `"2560x1600@165.00"` → `(2560, 1600, 165000)`. `preferred` and anything
/// else unparseable yields `None` — the caller then treats the entry as
/// describable but not importable rather than inventing a mode.
fn parse_mode(s: &str) -> Option<(i32, i32, i32)> {
    let (dims, refresh) = s.trim().split_once('@')?;
    let (w, h) = dims.split_once('x')?;
    let hz: f64 = refresh.trim().parse().ok()?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?, (hz * 1000.0).round() as i32))
}

/// `"1920x0"` → `(1920, 0)`. `auto` and anything else yields `None`.
fn parse_position(s: &str) -> Option<(i32, i32)> {
    let (x, y) = s.trim().split_once('x')?;
    Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
}

/// Where an "Import from config" run has got to. A two-state enum rather
/// than a nested `Option`, matching the other two modules.
enum ImportState {
    Running,
    Ready(ImportSummary),
}

struct ImportSummary {
    monitors: Vec<ImportedMonitor>,
    failures: Vec<(std::path::PathBuf, String)>,
}

impl ImportSummary {
    /// The entries that can actually be applied: connected, and carrying
    /// enough geometry to write.
    fn importable(&self) -> impl Iterator<Item = (usize, &ImportedMonitor)> {
        self.monitors
            .iter()
            .enumerate()
            .filter(|(_, m)| m.target.is_some() && m.geometry().is_some())
    }
}


impl DisplaysModule {
    /// Asks the daemon for the current layout's monitors, unless they are
    /// already held (or already being asked for) — or always when `force`,
    /// for a layout that may have changed under the same id. The module's
    /// own bounded call, on signals it already handles, into the snapshot
    /// alone: the editor is never touched.
    fn read_current_layout(&mut self, force: bool) -> Task<Message> {
        let Some(id) = self.current_profile_id.clone() else { return Task::none() };
        if force {
            self.current_monitors = None;
        } else if self.current_fetching.as_ref() == Some(&id)
            || self.current_monitors.as_ref().is_some_and(|(have, _)| *have == id)
        {
            return Task::none();
        }
        self.current_gen += 1;
        self.current_fetching = Some(id.clone());
        let generation = self.current_gen;
        Task::perform(load_profile(id.clone()), move |result| Message::CurrentLayoutRead(generation, id.clone(), result))
    }

    /// The monitors that are on, for Home: the current layout's, as the
    /// daemon last described it. `NotRunning` once the daemon is known not to
    /// be there; `Silent` when it is there and did not answer, or answered
    /// no; `Pending` before it has answered, before the current layout has
    /// been read, and after a different layout became current until that one
    /// is read — nothing, rather than the previous layout's screens.
    pub(crate) fn reading(&self) -> crate::states::Reading<Vec<crate::states::Monitor>> {
        use crate::states::Reading;
        match self.service {
            Service::Unknown => return Reading::Pending,
            Service::NotRunning => return Reading::NotRunning,
            Service::NotAnswering | Service::Unreadable(_) => return Reading::Silent,
            Service::Running => {}
        }
        if self.current_silent {
            return Reading::Silent;
        }
        match (&self.current_monitors, &self.current_profile_id) {
            (Some((id, monitors)), Some(current)) if id == current => Reading::Ready(monitors.clone()),
            _ => Reading::Pending,
        }
    }

    pub fn new() -> (Self, Task<Message>) {
        Self::with_units(Arc::new(SystemdUser))
    }

    /// As [`DisplaysModule::new`], with `units` standing for `systemctl
    /// --user` — what every test puts a fake behind.
    pub(crate) fn with_units(units: Arc<dyn UserUnits>) -> (Self, Task<Message>) {
        // Through the shared bootstrap, like every other module that
        // owns a require line. This was a hand-copy of it, and the copy
        // had drifted in the one way that matters: it wrote the
        // placeholder with `let _ =`, discarding exactly the error
        // `bootstrap` reports on purpose. `ModuleSetup::generated`'s own
        // doc says writing that file is "not optional" — a require line
        // pointing at a missing file errors on the user's next `hyprctl
        // reload`, and swallowing the failure produced that error with
        // no message anywhere.
        let setup = lua_setup::bootstrap(
            &hyprforge_core::paths::hypr_config_dir(),
            &hyprforge_core::paths::hyprland_lua_path(),
            lua_setup::ModuleSetup {
                require_line: &monitors_require_line(),
                placement: MONITORS_PLACEMENT,
                generated: (
                    hyprforge_core::paths::monitors_lua_path(),
                    // Empty but present: the daemon writes the real
                    // content once it has settled a topology.
                    "-- Generated by Hyprforge. Do not edit by hand — changes will be\n\
                     -- overwritten the next time the display daemon settles a layout.\n"
                        .to_string(),
                ),
            },
        );
        let mut module = Self::fresh(units, setup.config, setup.error);
        let task = module.load();
        (module, task)
    }

    /// A module that has asked nothing yet, with the config and the seam to
    /// `systemctl` it is given. The one place a module's fields are listed.
    fn fresh(units: Arc<dyn UserUnits>, config: HyprConfig, setup_error: Option<String>) -> Self {
        DisplaysModule {
            service: Service::Unknown,
            load_gen: 0,
            profiles: Vec::new(),
            current_fingerprint: String::new(),
            current_profile_id: None,
            current_monitors: None,
            current_gen: 0,
            current_fetching: None,
            current_silent: false,
            competing_monitor_rules: Vec::new(),
            using: None,
            use_failed: None,
            forgetting: None,
            forget_failed: None,
            renaming: None,
            revert_seconds_left: None,
            revert_seconds_total: None,
            revert_changes: Vec::new(),
            went_back: None,
            went_back_gen: 0,
            last_event: None,
            editor: None,
            editor_gen: 0,
            applying: None,
            failure: None,
            unit_installed: None,
            unit_asking: false,
            starting: false,
            start_failed: false,
            settling: None,
            units,
            highlight: None,
            closed_on: None,
            config,
            setup_error,
            import_review: None,
        }
    }

    /// Seconds left before the daemon rolls back a provisional change, or
    /// `None` when nothing is pending. The app shell reads this to decide
    /// whether the pinned countdown window should exist.
    /// The countdown's full length, for drawing what fraction is left.
    pub fn revert_seconds_total(&self) -> Option<u32> {
        self.revert_seconds_total.or(self.revert_seconds_left)
    }

    pub fn revert_seconds_left(&self) -> Option<u32> {
        self.revert_seconds_left
    }

    /// What the pending change changed — see `revert_changes`.
    pub fn revert_changes(&self) -> &[String] {
        &self.revert_changes
    }

    /// Reads the layouts again. Each read has its own generation, so one asked
    /// before another finished is dropped when it arrives.
    fn load(&mut self) -> Task<Message> {
        self.load_gen += 1;
        let generation = self.load_gen;
        Task::perform(read_layouts(), move |result| Message::Loaded(generation, result))
    }

    /// Asks the editor's layout of displayd, under a fresh generation: any
    /// answer still on its way for an earlier request is then dropped.
    fn request_editor(&mut self, id: String) -> Task<Message> {
        self.editor_gen += 1;
        let generation = self.editor_gen;
        Task::perform(load_profile(id), move |result| Message::LayoutLoaded(generation, result))
    }

    /// Makes the editor show the layout in use — unless a draft waits, which
    /// is **never replaced, and never applied, by a layout arriving from
    /// displayd**: a screen plugged in, or another program changing things,
    /// does not take away what the person has set up and does not put it on
    /// screen. (D4 says more to them about it; until then the draft just
    /// stays, and Apply still writes it into the layout it was made for.)
    /// `force` reads again even when the editor already shows that layout,
    /// for a layout that may have changed under the same id.
    fn follow_current(&mut self, force: bool) -> Task<Message> {
        let Some(id) = self.current_profile_id.clone() else { return Task::none() };
        match &self.editor {
            None => self.request_editor(id),
            Some(editor) if editor.is_dirty() => Task::none(),
            Some(editor) if editor.profile.id != id || force => self.request_editor(id),
            Some(_) => Task::none(),
        }
    }

    /// A change to the draft: whatever was said about the last Apply or the
    /// last revert is not about this, and an editor read still on its way is
    /// older than what the person just did.
    fn edited(&mut self) {
        self.editor_gen += 1;
        self.failure = None;
        self.went_back = None;
    }

    /// Applies one edit to the selected head, then records that the
    /// layout on screen is no longer what the compositor is running.
    fn edit(&mut self, change: impl FnOnce(&mut LayoutEditor)) {
        if let Some(editor) = &mut self.editor {
            change(editor);
            commit_selected_head(editor);
        }
        self.edited();
    }

    /// Asks systemd whether the display service's unit is installed, once per
    /// time the service turns out not to be running: Start it is drawn only
    /// when this has said yes.
    fn ask_unit(&mut self) -> Task<Message> {
        if self.unit_asking || self.unit_installed.is_some() {
            return Task::none();
        }
        self.unit_asking = true;
        let units = Arc::clone(&self.units);
        Task::perform(
            async move { tokio::task::spawn_blocking(move || units.installed(DISPLAYD_UNIT)).await.unwrap_or(None) },
            Message::UnitChecked,
        )
    }

    /// The layout in use's name, if the layouts have been read and say which.
    fn in_use_name(&self) -> Option<&str> {
        let id = self.current_profile_id.as_deref()?;
        self.profiles.iter().find(|p| p.id == id).map(|p| p.name.as_str())
    }

    fn fetch_modes_task(hint: String) -> Task<Message> {
        Task::perform(fetch_modes(hint.clone()), move |modes| Message::ModesLoaded(hint.clone(), modes))
    }

    /// Whether the policy on the Saved layouts page is not what is stored: the
    /// dot on the link to it.
    pub(crate) fn saved_layouts_has_changes(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.profile.extra_output_policy != e.stored.extra_output_policy)
    }

    /// Whether this module's draft has anything waiting: the bar's question,
    /// and the dot on Displays and on Devices.
    pub(crate) fn has_pending(&self) -> bool {
        self.editor.as_ref().is_some_and(LayoutEditor::is_dirty)
    }

    /// Whether `row` is outlined now: a search result has just opened on it, or
    /// the dialog that came from it has just closed. For the shell's tests.
    #[cfg(test)]
    pub(crate) fn is_outlined(&self, row: DisplayRow) -> bool {
        reveal::is_outlined(&self.highlight, row, Instant::now())
    }

    /// Whether the Rename dialog is open.
    pub(crate) fn dialog_open(&self) -> bool {
        self.renaming.is_some()
    }

    // --- the two pages ------------------------------------------------------

    /// Displays: the links to Saved layouts and Night light at the top, then
    /// the arrangement and a screen's rows — or, while the display service
    /// is not there, the one sentence that says so and the button that starts
    /// it. The Night light link says nothing yet (N1 gives it its words);
    /// `night_waiting` is its dot.
    pub(crate) fn displays_page(&self, scale: FontScale, names: bool, night_waiting: bool, now: Instant) -> Element<'_, Message> {
        // The review of the person's own config is shown in place of the page
        // while it is open.
        if let Some(review) = &self.import_review {
            return self.import_review_view(review, scale);
        }
        let mut blocks: Vec<Element<'_, Message>> = Vec::new();
        let mut links: Vec<Element<'_, Message>> = Vec::new();
        links.extend(self.saved_layouts_link(scale));
        links.push(LinkRow::new(Page::NightLight.title(), Message::Open(Page::NightLight), scale).waiting(night_waiting).into());
        blocks.push(setting_list(links).into());
        match &self.service {
            Service::Unknown => {}
            Service::NotRunning => blocks.push(setting_list(vec![self.not_running_row(scale)]).into()),
            Service::Unreadable(why) => blocks.push(setting_list(vec![self.unreadable_row(why, scale, names)]).into()),
            Service::Running | Service::NotAnswering => {
                blocks.extend(self.failure_row(scale, names));
                if let Some(editor) = &self.editor {
                    if editor.shows_arrangement() {
                        blocks.push(self.arrangement(editor));
                    }
                    blocks.push(setting_list(self.screen_rows(editor, scale, names, now)).into());
                }
                let mut tail: Vec<Element<'_, Message>> = Vec::new();
                tail.extend(self.competing_row(scale, names));
                // D5: Bring in is the review of the person's own config, a row
                // that is always there until D5 makes it an offer that appears
                // only when the config has something to bring in.
                if self.service == Service::Running {
                    tail.push(
                        SettingRow::new(BRING_IN, scale)
                            .control(secondary_button("Bring in").on_press(Message::ImportFromConfig))
                            .into(),
                    );
                }
                if !tail.is_empty() {
                    blocks.push(setting_list(tail).into());
                }
                if names {
                    blocks.extend(self.names_line(scale));
                }
            }
        }
        column(blocks).spacing(scale.apply(24.0)).width(Length::Fill).into()
    }

    /// Saved layouts: a row for each layout this computer remembers, and what
    /// to do with another screen that is plugged in.
    pub(crate) fn saved_layouts_page(&self, scale: FontScale, names: bool, now: Instant) -> Element<'_, Message> {
        let rows: Vec<Element<'_, Message>> = match &self.service {
            Service::Unknown => Vec::new(),
            Service::NotRunning => vec![self.not_running_row(scale)],
            Service::Unreadable(why) => vec![self.unreadable_row(why, scale, names)],
            Service::Running | Service::NotAnswering => {
                let mut rows: Vec<Element<'_, Message>> =
                    self.profiles.iter().map(|p| self.layout_row(p, scale, names, now)).collect();
                if let Some(editor) = &self.editor {
                    rows.push(self.policy_row(editor, scale, now));
                }
                rows
            }
        };
        let mut blocks: Vec<Element<'_, Message>> = Vec::new();
        blocks.extend(self.failure_row(scale, names));
        blocks.push(setting_list(rows).into());
        column(blocks).spacing(scale.apply(24.0)).width(Length::Fill).into()
    }

    /// The link to Saved layouts: with two or more layouts, saying which is in
    /// use — and saying nothing of it while displayd is not answering.
    fn saved_layouts_link(&self, scale: FontScale) -> Option<Element<'_, Message>> {
        if !matches!(self.service, Service::Running | Service::NotAnswering) || self.profiles.len() < 2 {
            return None;
        }
        let mut link = LinkRow::new(Page::SavedLayouts.title(), Message::Open(Page::SavedLayouts), scale)
            .waiting(self.saved_layouts_has_changes());
        if self.service == Service::Running {
            if let Some(name) = self.in_use_name() {
                link = link.value(name);
            }
        }
        Some(link.into())
    }

    /// The one row that stands for every screen row while displayd is not
    /// there: no program name and no command. Start it only when the unit is
    /// known to be installed.
    fn not_running_row(&self, scale: FontScale) -> Element<'_, Message> {
        let mut row = SettingRow::new(NOT_RUNNING, scale);
        if self.start_failed {
            row = row.hint(hint_text(COULDNT_START, scale).color(theme::warning()));
        }
        if self.unit_installed == Some(true) {
            row = row.control(
                secondary_button("Start it").on_press_maybe((!self.starting).then_some(Message::StartService)),
            );
        }
        row.into()
    }

    /// displayd is there and cannot read its own settings: one row, and what
    /// it said only for someone who asked to see config names.
    fn unreadable_row(&self, why: &str, scale: FontScale, names: bool) -> Element<'_, Message> {
        let mut row = SettingRow::new(UNREADABLE, scale);
        if names {
            row = row.hint(config_line(why.lines().next().unwrap_or_default().to_string(), scale));
        }
        row.into()
    }

    /// Apply was refused: said in words at the top, the draft kept.
    fn failure_row(&self, scale: FontScale, names: bool) -> Option<Element<'_, Message>> {
        let failure = self.failure.as_ref()?;
        let mut row = SettingRow::new(COULDNT_CHANGE, scale);
        if names {
            row = row.hint(config_line(failure.text.lines().next().unwrap_or_default().to_string(), scale));
        }
        Some(setting_list(vec![row.into()]).into())
    }

    /// The person's own config sets screens too: one row, the files only on the
    /// config-names line.
    fn competing_row(&self, scale: FontScale, names: bool) -> Option<Element<'_, Message>> {
        if self.competing_monitor_rules.is_empty() {
            return None;
        }
        let mut lines: Vec<Element<'_, Message>> = vec![hint_text(MAY_UNDO, scale).color(theme::warning()).into()];
        if names {
            lines.push(config_line(self.competing_monitor_rules.join(", "), scale).into());
        }
        Some(SettingRow::new(CONFIG_ALSO_SETS, scale).hint(column(lines).spacing(2.0)).into())
    }

    /// What only someone who asked for config names reads: displayd's
    /// fingerprint of the screens, the last thing it said, and why the
    /// fallback file could not be set up.
    fn names_line(&self, scale: FontScale) -> Option<Element<'_, Message>> {
        let mut lines: Vec<String> = Vec::new();
        if !self.current_fingerprint.is_empty() {
            lines.push(format!("fingerprint {}", self.current_fingerprint));
        }
        lines.extend(self.last_event.clone());
        lines.extend(super::setup_notice::headline(&self.config, "monitor settings"));
        lines.extend(self.setup_error.as_ref().map(|e| format!("monitors.lua: {e}")));
        if lines.is_empty() {
            return None;
        }
        Some(column(lines.into_iter().map(|l| config_line(l, scale).into()).collect::<Vec<Element<'_, Message>>>()).spacing(2.0).into())
    }

    /// The arrangement, drawn only with two or more screens.
    fn arrangement(&self, editor: &LayoutEditor) -> Element<'_, Message> {
        let all = &editor.profile.heads;
        let heads: Vec<CanvasHead> = all
            .iter()
            .map(|h| {
                // Logical, to match x/y — see `HeadDetail::logical_size`.
                let (width, height) = h.logical_size();
                CanvasHead {
                    connector_hint: h.connector_hint.clone(),
                    label: screen_name(h, all),
                    x: h.x,
                    y: h.y,
                    width,
                    height,
                    enabled: h.enabled,
                }
            })
            .collect();
        LayoutCanvas::new(heads, editor.selected.clone(), Message::SelectHead, Message::HeadDragMoved).into_element()
    }

    /// `row`, outlined while a search result or a closing dialog points at it.
    fn outlined<'a>(&self, row: Element<'a, Message>, which: DisplayRow, now: Instant) -> Element<'a, Message> {
        reveal::outline(row, reveal::is_outlined(&self.highlight, which, now))
    }

    /// The rows of the screen the arrangement has selected: which screen
    /// (with two or more), its scale, resolution, refresh rate and orientation
    /// — and, for two identical screens, the swap.
    fn screen_rows<'a>(&'a self, editor: &'a LayoutEditor, scale: FontScale, names: bool, now: Instant) -> Vec<Element<'a, Message>> {
        let heads = &editor.profile.heads;
        let Some(selected) = editor.selected_head() else { return Vec::new() };
        let diff = editor.diff();
        let config = |line: String| -> Option<Element<'a, Message>> { names.then(|| config_line(line, scale).into()) };
        let mut rows: Vec<Element<'a, Message>> = Vec::new();

        if heads.len() > 1 {
            let choices: Vec<HeadChoice> =
                heads.iter().map(|h| HeadChoice { hint: h.connector_hint.clone(), label: screen_name(h, heads) }).collect();
            let chosen = choices.iter().find(|c| Some(&c.hint) == editor.selected.as_ref()).cloned();
            let mut row = SettingRow::new("Screen", scale)
                .control(dropdown(choices, chosen, |c: HeadChoice| Message::SelectHead(c.hint), ControlWidth::M, scale));
            if let Some(line) = config(selected.connector_hint.clone()) {
                row = row.hint(line);
            }
            rows.push(row.into());
        }

        // Scale: the percentages this screen's mode can take.
        let (scale_options, current) = scale_choices(selected.width, selected.height, &editor.field_scale);
        let chosen = current.map(|percent| ScaleChoice { percent });
        let mut row = SettingRow::new("Scale", scale)
            .control(dropdown(
                scale_options,
                chosen,
                |c: ScaleChoice| Message::FieldScale(format!("{:.4}", c.percent)),
                ControlWidth::M,
                scale,
            ))
            .waiting(diff.scale);
        // A lone screen has no Screen row to carry its connector.
        let mut scale_lines: Vec<Element<'a, Message>> = Vec::new();
        if heads.len() == 1 {
            scale_lines.extend(config(selected.connector_hint.clone()));
        }
        scale_lines.extend(config(format!("scale = {}", config_number(selected.scale))));
        if !scale_lines.is_empty() {
            row = row.hint(column(scale_lines).spacing(2.0));
        }
        rows.push(self.outlined(row.into(), DisplayRow::Scale, now));

        // Resolution and refresh rate.
        let typed = editor.types_its_mode();
        let (resolution, refresh) = self.mode_controls(editor, typed, scale);
        let mut resolution_row = SettingRow::new("Resolution", scale).control(resolution).waiting(diff.resolution);
        if let Some(line) = config(format!("mode = {}x{}@{}", selected.width, selected.height, config_number(selected.refresh_mhz as f64 / 1000.0))) {
            resolution_row = resolution_row.hint(line);
        }
        rows.push(self.outlined(resolution_row.into(), DisplayRow::Resolution, now));
        rows.push(self.outlined(
            SettingRow::new("Refresh rate", scale).control(refresh).waiting(diff.refresh).into(),
            DisplayRow::RefreshRate,
            now,
        ));

        // Orientation.
        let stored_transform = editor.stored_head(&selected.connector_hint).map_or(selected.transform.as_str(), |h| h.transform.as_str());
        let mut orientation_row = SettingRow::new("Orientation", scale)
            .control(dropdown(
                orientation_options(stored_transform),
                Some(editor.field_transform.clone()),
                Message::FieldTransform,
                ControlWidth::M,
                scale,
            ))
            .waiting(diff.orientation);
        if let Some(line) = config(format!("transform = {}", selected.transform)) {
            orientation_row = orientation_row.hint(line);
        }
        rows.push(self.outlined(orientation_row.into(), DisplayRow::Orientation, now));

        // Two identical screens that got each other's settings.
        if identical_pair(heads).is_some() {
            let swapped = swap_set(&editor.profile.head_swaps) != swap_set(&editor.stored.head_swaps);
            rows.push(
                SettingRow::new(MIXED_UP, scale)
                    .control(secondary_button("Swap them").on_press(Message::SwapThem))
                    .waiting(swapped)
                    .into(),
            );
        }
        rows
    }

    /// The resolution and refresh rate controls: dropdowns of what the screen
    /// reported — the stored mode always among them — or, when it could not
    /// say, a width and a height and a typed rate.
    fn mode_controls<'a>(&'a self, editor: &'a LayoutEditor, typed: bool, scale: FontScale) -> (Element<'a, Message>, Element<'a, Message>) {
        if typed {
            let resolution = field_pair(
                text_field("1920", &editor.field_width, ControlWidth::S, scale).on_input(Message::FieldWidth),
                text_field("1080", &editor.field_height, ControlWidth::S, scale).on_input(Message::FieldHeight),
                scale,
            );
            let refresh = text_field("60", &editor.field_refresh, ControlWidth::S, scale).on_input(Message::FieldRefresh).into();
            return (resolution, refresh);
        }
        let options = mode_options(editor);
        (
            dropdown_saying(options.resolutions, options.resolution, "Select a resolution", Message::ResolutionSelected, ControlWidth::M, scale),
            dropdown_saying(options.refresh_rates, options.refresh, "Select a refresh rate", Message::RefreshSelected, ControlWidth::M, scale),
        )
    }

    /// One saved layout: its name and its screens, "In use" on the one that
    /// is, Use on every other, a chevron because pressing the row opens its
    /// dialog. A refused Use or Forget is said on the row it was for.
    fn layout_row<'a>(&'a self, p: &'a ProfileInfo, scale: FontScale, names: bool, now: Instant) -> Element<'a, Message> {
        let current = self.current_profile_id.as_deref() == Some(p.id.as_str());
        let mut lines: Vec<Element<'a, Message>> = Vec::new();
        if let Some(screens) = &p.screens {
            lines.push(hint_text(screens.clone(), scale).into());
        }
        if self.use_failed.as_deref() == Some(p.id.as_str()) {
            lines.push(hint_text(format!("Couldn't switch to {}", p.name), scale).color(theme::warning()).into());
        }
        if self.forget_failed.as_deref() == Some(p.id.as_str()) {
            lines.push(hint_text(format!("Couldn't forget {}", p.name), scale).color(theme::warning()).into());
        }
        if names {
            lines.push(config_line(p.id.clone(), scale).into());
        }
        let mut link = LinkRow::new(p.name.clone(), Message::OpenLayout(p.id.clone()), scale);
        if !lines.is_empty() {
            link = link.hint(column(lines).spacing(2.0));
        }
        if current {
            // A claim about what is in use: only while displayd is answering.
            if self.service == Service::Running {
                link = link.value(IN_USE);
            }
        } else {
            link = link.trailing(secondary_button("Use").on_press_maybe(self.using.is_none().then(|| Message::Apply(p.id.clone()))));
        }
        self.outlined(link.into(), DisplayRow::Layout(p.id.clone()), now)
    }

    /// "When another screen is plugged in", for the layout in use: staged
    /// into the draft with the rest of the layout.
    fn policy_row<'a>(&'a self, editor: &'a LayoutEditor, scale: FontScale, now: Instant) -> Element<'a, Message> {
        let held = editor.profile.extra_output_policy.clone();
        let mut options: Vec<PolicyChoice> = POLICIES.iter().map(|(raw, label)| PolicyChoice { raw: (*raw).to_string(), label: (*label).to_string() }).collect();
        // A policy written by hand that is not one of the three is shown as itself.
        let chosen = match options.iter().find(|o| o.raw == held) {
            Some(found) => found.clone(),
            None => {
                let own = PolicyChoice { raw: held.clone(), label: held.clone() };
                options.insert(0, own.clone());
                own
            }
        };
        let row = SettingRow::new(ANOTHER_SCREEN, scale)
            .control(dropdown(options, Some(chosen), |c: PolicyChoice| Message::PolicyChosen(c.raw), ControlWidth::M, scale))
            .waiting(held != editor.stored.extra_output_policy);
        self.outlined(row.into(), DisplayRow::Policy, now)
    }

    /// The dialog of the saved layout whose row was pressed: titled with its
    /// name, one Name row, Cancel and Save, and Forget at the foot's left.
    /// Save is not pressable for an empty name or another layout's, and says
    /// why on the row. Rename acts at once (displayd renames), so it never
    /// raises the bar, and a refusal stays inside the dialog.
    pub(crate) fn dialog(&self, scale: FontScale, names: bool) -> Option<OpenDialog<'_, Message>> {
        let form = self.renaming.as_ref()?;
        let problem = name_problem(&form.name, &form.id, &self.profiles);
        let mut name = SettingRow::new("Name", scale).control(
            text_field("Name", &form.name, ControlWidth::M, scale)
                .id(NAME_ID.clone())
                .on_input(|text| Message::RenameInput(Typed(text))),
        );
        if let Some(problem) = problem.filter(|_| !form.busy) {
            name = name.hint(hint_text(problem, scale).color(theme::warning()));
        }
        let mut card = FormDialog::new(form.title.clone(), Message::RenameCancelled).row(name);
        card = if form.busy {
            card.busy("Saving…")
        } else {
            card.verb("Save", problem.is_none().then_some(Message::RenameSubmit))
        };
        if let Some(why) = &form.refused {
            card = card.error(COULDNT_RENAME);
            // The library's words are the dim config line, above the sentence:
            // the form has no place under it.
            if names {
                card = card.body(config_line(why.lines().next().unwrap_or_default().to_string(), scale));
            }
        }
        // Forgetting acts at once; while a rename is on its way it is left alone.
        if !form.busy {
            card = card.remove("Forget", Message::ForgetNow);
        }
        Some(OpenDialog::new(card))
    }

    /// What the search can bring into view: the four rows of the screen in use
    /// and the policy, tagged with the page that draws each. A row that is not
    /// drawn is not offered, and each reports what is **stored**, as every
    /// entry does.
    pub(crate) fn placed_search_entries(&self) -> Vec<(Page, SearchEntry<Message>)> {
        if !matches!(self.service, Service::Running | Service::NotAnswering) {
            return Vec::new();
        }
        let Some(editor) = &self.editor else { return Vec::new() };
        let Some(head) = editor.selected.as_deref().and_then(|c| editor.stored_head(c)).or(editor.stored.heads.first()) else {
            return Vec::new();
        };
        let entry = |label: &'static str, shown: String, row: DisplayRow| SearchEntry {
            label,
            key: "",
            value: Some(shown.clone()),
            shown: Some(shown),
            reveal: vec![Message::Highlight(row)],
        };
        let (options, _) = scale_choices(head.width, head.height, &format!("{:.4}", head.scale * 100.0));
        let scale_words = options
            .iter()
            .find(|c| same_scale(c.percent / 100.0, head.scale) || (c.percent - head.scale * 100.0).abs() < 0.5)
            .map_or_else(|| ScaleChoice { percent: head.scale * 100.0 }.to_string(), ToString::to_string);
        let hz = ResolutionOption { width: head.width, height: head.height, preferred: false }.to_string();
        vec![
            (Page::Displays, entry("Scale", scale_words, DisplayRow::Scale)),
            (Page::Displays, entry("Resolution", hz, DisplayRow::Resolution)),
            (Page::Displays, entry("Refresh rate", RefreshOption { mhz: head.refresh_mhz }.to_string(), DisplayRow::RefreshRate)),
            (Page::Displays, entry("Orientation", transform_to_label(&head.transform).to_string(), DisplayRow::Orientation)),
            (
                Page::SavedLayouts,
                entry(
                    ANOTHER_SCREEN,
                    policy_label(&editor.stored.extra_output_policy),
                    DisplayRow::Policy,
                ),
            ),
        ]
    }

}

/// What to do with a screen that is plugged in and that the layout in use
/// does not cover: the raw policy and what it is called.
const POLICIES: [(&str, &str); 3] = [
    ("extend_right", "Put it beside the others"),
    ("mirror", "Show the same picture"),
    ("disable", "Leave it off"),
];

/// What a stored policy is called: its words, or itself when it is one a
/// hand-written file holds.
fn policy_label(raw: &str) -> String {
    POLICIES.iter().find(|(r, _)| *r == raw).map_or_else(|| raw.to_string(), |(_, label)| (*label).to_string())
}

/// What the Resolution and Refresh rate dropdowns hold, and which entry is
/// chosen in each.
struct ModeOptions {
    resolutions: Vec<ResolutionOption>,
    resolution: Option<ResolutionOption>,
    refresh_rates: Vec<RefreshOption>,
    refresh: Option<RefreshOption>,
}

/// The selected screen's modes as two dropdowns: its resolutions, largest
/// first with the preferred one marked, and **only the chosen resolution's**
/// refresh rates, fastest first. The stored mode is always among them, even
/// when the live list is not there, so there is never a bare text box on the
/// common path.
fn mode_options(editor: &LayoutEditor) -> ModeOptions {
    let stored = editor.field_width.trim().parse::<i32>().ok().zip(editor.field_height.trim().parse::<i32>().ok());
    let stored_refresh = editor.field_refresh.trim().parse::<f64>().map(|hz| (hz * 1000.0).round() as i32).ok();

    let mut resolutions: Vec<ResolutionOption> = Vec::new();
    for m in &editor.available_modes {
        if let Some(existing) = resolutions.iter_mut().find(|r| r.width == m.width && r.height == m.height) {
            existing.preferred |= m.preferred;
        } else {
            resolutions.push(ResolutionOption { width: m.width, height: m.height, preferred: m.preferred });
        }
    }
    if let Some((w, h)) = stored {
        if !resolutions.iter().any(|r| r.width == w && r.height == h) {
            resolutions.push(ResolutionOption { width: w, height: h, preferred: false });
        }
    }
    // Largest first — the order every other display panel uses.
    resolutions.sort_by_key(|r| std::cmp::Reverse((r.width, r.height)));
    let resolution = stored.map(|(w, h)| ResolutionOption {
        width: w,
        height: h,
        preferred: resolutions.iter().any(|r| r.width == w && r.height == h && r.preferred),
    });

    let mut refresh_rates: Vec<RefreshOption> = editor
        .available_modes
        .iter()
        .filter(|m| stored.is_none_or(|(w, h)| m.width == w && m.height == h))
        .map(|m| RefreshOption { mhz: m.refresh_mhz })
        .collect();
    if let Some(mhz) = stored_refresh {
        if !refresh_rates.iter().any(|r| r.mhz == mhz) {
            refresh_rates.push(RefreshOption { mhz });
        }
    }
    refresh_rates.sort_by_key(|r| std::cmp::Reverse(r.mhz));
    refresh_rates.dedup();
    let refresh = stored_refresh.map(|mhz| RefreshOption { mhz });
    ModeOptions { resolutions, resolution, refresh_rates, refresh }
}

#[derive(Debug, Clone)]
struct PolicyChoice {
    raw: String,
    label: String,
}

impl PartialEq for PolicyChoice {
    fn eq(&self, other: &Self) -> bool {
        self.raw == other.raw
    }
}

impl std::fmt::Display for PolicyChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

/// A number as config writes it: no trailing zeros, no trailing point.
fn config_number(n: f64) -> String {
    let text = format!("{n:.4}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

impl SettingsModule for DisplaysModule {
    type Message = Message;

    /// A layout edited and not yet handed to the daemon, counted in the
    /// things that differ. The same bar on Displays and on Saved layouts: one
    /// draft, one Apply.
    fn pending(&self) -> Option<crate::module::Pending<Message>> {
        let editor = self.editor.as_ref().filter(|e| e.is_dirty())?;
        Some(crate::module::Pending {
            summary: pending_label(editor.change_count().max(1)),
            preview: None,
            apply: Message::ApplyEditor,
            discard: Some(Message::DiscardEdits),
        })
    }

    /// After a revert, and only then: "Went back to the old settings", with no
    /// button, for as long as an Undo would have been on offer. **Never an
    /// Undo, and nothing at all after Keep**: displayd's countdown is this
    /// page's Undo, and a "Saved · Undo" after Keep would start a second
    /// countdown for the one question already answered.
    fn applied(&self) -> Option<Applied<Message>> {
        self.went_back.map(|_| Applied { summary: WENT_BACK.to_string(), undo: None, why_not: None })
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Refresh => self.load(),
            // An answer to a read that has since been asked again: dropped.
            Message::Loaded(generation, _) if generation != self.load_gen => Task::none(),
            Message::Loaded(generation, Ok(state)) => {
                self.service = Service::Running;
                self.settle_start(generation, true);
                self.profiles = state.profiles;
                self.current_fingerprint = state.current_fingerprint;
                self.competing_monitor_rules = state.competing_monitor_rules;
                // Only covers the exact-match case (profile id == connected
                // fingerprint); superset/subset matches are only known once
                // a ProfileApplied signal arrives. Never clobber an already
                // -known current profile with "unknown" just because this
                // particular load can't derive it.
                if !state.current_profile.is_empty() {
                    self.current_profile_id = Some(state.current_profile.clone());
                } else if let Some(p) = self.profiles.iter().find(|p| p.id == self.current_fingerprint) {
                    self.current_profile_id = Some(p.id.clone());
                }
                // A layout forgotten somewhere else takes its dialog with it:
                // what is on the card is no longer there to be renamed.
                if self.renaming.as_ref().is_some_and(|form| !self.profiles.iter().any(|p| p.id == form.id)) {
                    self.renaming = None;
                }
                let follow = self.follow_current(false);
                // The current layout may be a different one than last time
                // (a dock, a hotplug); Home says what is on the desk.
                let read = self.read_current_layout(false);
                Task::batch([follow, read])
            }
            Message::Loaded(generation, Err(failure)) => {
                self.settle_start(generation, false);
                self.service = match failure.why {
                    Why::NotRunning => Service::NotRunning,
                    Why::NotAnswering => Service::NotAnswering,
                    Why::Refused => Service::Unreadable(failure.text),
                };
                if self.service == Service::NotRunning {
                    self.ask_unit()
                } else {
                    Task::none()
                }
            }
            Message::Viewing(page) => {
                // A dialog belongs to the page it opened on, and what was typed
                // in it is not kept across a visit elsewhere.
                if page != Some(Page::SavedLayouts) {
                    self.renaming = None;
                }
                // Opening the page asks again: the person may have started the
                // service, or plugged something in, since it last looked.
                match page {
                    Some(_) => self.load(),
                    None => Task::none(),
                }
            }
            // The shell opens it; nothing here.
            Message::Open(_) => Task::none(),
            Message::Apply(id) => {
                // A second press while one runs does nothing.
                if self.using.is_some() {
                    return Task::none();
                }
                self.using = Some(id.clone());
                self.use_failed = None;
                self.went_back = None;
                Task::perform(apply(id), |(id, result)| Message::Applied(id, result))
            }
            Message::Applied(id, Ok(())) => {
                self.using = None;
                self.use_failed = None;
                self.current_profile_id = Some(id);
                // The same profile re-applied after edits holds different
                // monitors: read it again either way.
                let read = self.read_current_layout(true);
                let follow = self.follow_current(true);
                Task::batch([self.load(), read, follow])
            }
            Message::Applied(id, Err(failure)) => {
                tracing::debug!(why = ?failure.why, "displayd refused to apply a saved layout");
                self.using = None;
                self.use_failed = Some(id);
                Task::none()
            }
            Message::OpenLayout(id) => {
                // One dialog at a time: nothing beneath it can be pressed.
                let Some(profile) = self.profiles.iter().find(|p| p.id == id) else { return Task::none() };
                if self.renaming.is_some() {
                    return Task::none();
                }
                self.renaming = Some(RenameForm {
                    id,
                    title: profile.name.clone(),
                    name: profile.name.clone(),
                    busy: false,
                    refused: None,
                });
                self.closed_on = None;
                Task::batch([iced::widget::operation::focus(NAME_ID.clone()), iced::widget::operation::select_all(NAME_ID.clone())])
            }
            Message::RenameInput(Typed(text)) => {
                if let Some(form) = self.renaming.as_mut().filter(|f| !f.busy) {
                    form.name = text;
                    form.refused = None;
                }
                Task::none()
            }
            Message::RenameSubmit => {
                let Some(form) = self.renaming.as_mut() else { return Task::none() };
                // Enter reaches here only while the verb can be pressed; a
                // message that arrives anyway renames nothing.
                if form.busy || name_problem(&form.name, &form.id, &self.profiles).is_some() {
                    return Task::none();
                }
                let (id, name) = (form.id.clone(), form.name.trim().to_string());
                // The name it already has is not a change: nothing to ask displayd.
                if self.profiles.iter().any(|p| p.id == id && p.name == name) {
                    self.closed_on = Some(id);
                    self.renaming = None;
                    return Task::none();
                }
                form.busy = true;
                form.refused = None;
                Task::perform(rename(id, name), Message::Renamed)
            }
            Message::RenameCancelled => {
                if let Some(form) = self.renaming.take() {
                    self.closed_on = Some(form.id);
                }
                Task::none()
            }
            Message::Renamed(Ok(())) => {
                if let Some(form) = self.renaming.take() {
                    self.closed_on = Some(form.id);
                }
                self.load()
            }
            Message::Renamed(Err(failure)) => {
                tracing::debug!(why = ?failure.why, "displayd refused to rename a saved layout");
                // Stays where it is, with what was typed.
                if let Some(form) = self.renaming.as_mut().filter(|f| f.busy) {
                    form.busy = false;
                    form.refused = Some(failure.text);
                }
                Task::none()
            }
            Message::ForgetNow => {
                // Acts at once and asks nothing; not while a rename is on its way.
                let Some(form) = self.renaming.take_if(|f| !f.busy) else { return Task::none() };
                if self.forgetting.is_some() {
                    self.renaming = Some(form);
                    return Task::none();
                }
                self.forgetting = Some(form.id.clone());
                self.forget_failed = None;
                let id = form.id;
                Task::perform(delete(id.clone()), move |result| Message::Forgotten(id.clone(), result))
            }
            Message::Forgotten(id, Ok(())) => {
                self.forgetting = None;
                self.forget_failed = None;
                // The editor must not keep editing a layout that no longer
                // exists: every write would fail with "no such profile".
                if self.editor.as_ref().is_some_and(|e| e.profile.id == id) {
                    self.editor = None;
                }
                // displayd learns the layout in use again the next time it
                // settles; until then nothing says which is in use.
                if self.current_profile_id.as_deref() == Some(id.as_str()) {
                    self.current_profile_id = None;
                    self.current_monitors = None;
                }
                self.load()
            }
            Message::Forgotten(id, Err(failure)) => {
                tracing::debug!(why = ?failure.why, "displayd refused to forget a saved layout");
                self.forgetting = None;
                self.forget_failed = Some(id);
                Task::none()
            }
            Message::CurrentLayoutRead(generation, id, result) => {
                // Only the answer to the latest request, for the layout that
                // is still current. Anything else describes a desk that is
                // no longer there.
                if generation != self.current_gen || self.current_profile_id.as_ref() != Some(&id) {
                    return Task::none();
                }
                self.current_fetching = None;
                match result {
                    Ok(profile) => {
                        self.current_silent = false;
                        let on = profile
                            .heads
                            .iter()
                            .filter(|h| h.enabled)
                            .map(|h| crate::states::Monitor { connector: h.connector_hint.clone(), model: h.model.clone() })
                            .collect();
                        self.current_monitors = Some((id, on));
                    }
                    // Not shown on this page, which has its own way of
                    // failing: Home just does not say.
                    Err(_) => {
                        self.current_silent = true;
                        self.current_monitors = None;
                    }
                }
                Task::none()
            }
            Message::SignalReceived(kind) => {
                let applied = matches!(kind, SignalKind::ProfileApplied { .. });
                match kind {
                    SignalKind::ProfileApplied { id, tier } => {
                        self.current_profile_id = Some(id);
                        self.last_event = Some(format!("applied a layout ({tier})"));
                    }
                    SignalKind::NewTopologySeen { summary } => self.last_event = Some(format!("new topology: {summary}")),
                    SignalKind::RevertPending { seconds } => {
                        self.revert_seconds_left = Some(seconds);
                        self.revert_seconds_total = Some(seconds);
                        self.revert_changes.clear();
                        self.went_back = None;
                        return Task::perform(pending_changes(), Message::RevertChanges);
                    }
                    SignalKind::RevertResolved { reverted } => {
                        self.revert_seconds_left = None;
                        self.revert_seconds_total = None;
                        self.revert_changes.clear();
                        // Going back says so, for as long as an Undo would have
                        // been offered. Keeping says nothing: the prompt was the
                        // question, and Keep is its answer.
                        let mut tasks = Vec::new();
                        if reverted {
                            self.went_back_gen += 1;
                            let generation = self.went_back_gen;
                            self.went_back = Some(generation);
                            tasks.push(Task::perform(
                                async move {
                                    tokio::time::sleep(UNDO_WINDOW).await;
                                    generation
                                },
                                Message::WentBackExpired,
                            ));
                        } else {
                            self.went_back = None;
                        }
                        self.last_event = Some(if reverted { "went back to the old layout" } else { "kept the layout" }.to_string());
                        // A revert rolls the stored layout back too: the page
                        // shows the old values, unless something is waiting.
                        tasks.push(self.load());
                        tasks.push(self.follow_current(true));
                        // And what is on the desk is read again.
                        tasks.push(self.read_current_layout(true));
                        return Task::batch(tasks);
                    }
                }
                let reload = self.load();
                let read = self.read_current_layout(applied);
                // A layout that was applied may have changed under the same
                // id: read again, unless a draft waits.
                let follow = self.follow_current(applied);
                Task::batch([reload, read, follow])
            }
            Message::WentBackExpired(generation) => {
                if self.went_back == Some(generation) {
                    self.went_back = None;
                }
                Task::none()
            }
            Message::RevertTick => {
                // Purely cosmetic: the daemon's timer is the one that counts.
                // Floor at 1 rather than 0 so the prompt never reads "0s" for
                // however long the round trip to the daemon takes.
                if let Some(left) = self.revert_seconds_left {
                    self.revert_seconds_left = Some(left.saturating_sub(1).max(1));
                }
                Task::none()
            }
            Message::RevertChanges(changes) => {
                // Only while the prompt is up: an answer arriving after it
                // was resolved describes a change that is no longer pending.
                if self.revert_seconds_left.is_some() {
                    self.revert_changes = changes;
                }
                Task::none()
            }
            Message::KeepLayout => {
                self.revert_seconds_left = None;
                self.revert_seconds_total = None;
                self.revert_changes.clear();
                self.went_back = None;
                Task::perform(confirm_layout(), Message::RevertActionDone)
            }
            Message::RevertLayoutNow => {
                self.revert_seconds_left = None;
                self.revert_seconds_total = None;
                self.revert_changes.clear();
                Task::perform(revert_layout(), Message::RevertActionDone)
            }
            Message::RevertActionDone(Ok(())) => Task::none(),
            Message::RevertActionDone(Err(failure)) => {
                tracing::debug!(why = ?failure.why, "displayd refused to settle the countdown");
                Task::none()
            }
            Message::LayoutLoaded(generation, result) => {
                // Not the answer to the latest request — or a draft has been
                // started since, which no read replaces.
                if generation != self.editor_gen {
                    return Task::none();
                }
                match result {
                    Ok(profile) => {
                        // The same screen stays selected through a reload.
                        let keep = self
                            .editor
                            .as_ref()
                            .and_then(|e| e.selected.clone())
                            .filter(|hint| profile.heads.iter().any(|h| &h.connector_hint == hint));
                        let mut editor = LayoutEditor::new(profile);
                        if let Some(hint) = keep {
                            editor.selected = Some(hint);
                            editor.reseed();
                        }
                        let hint = editor.selected.clone();
                        self.editor = Some(editor);
                        match hint {
                            Some(hint) => Self::fetch_modes_task(hint),
                            None => Task::none(),
                        }
                    }
                    // Said nowhere on this page: the rows stay as they were.
                    Err(failure) => {
                        tracing::debug!(why = ?failure.why, "couldn't read the layout in use");
                        Task::none()
                    }
                }
            }
            Message::SelectHead(hint) => {
                if let Some(editor) = &mut self.editor {
                    editor.selected = Some(hint.clone());
                    editor.reseed();
                    editor.available_modes = Vec::new();
                    editor.modes_answered = false;
                    return Self::fetch_modes_task(hint);
                }
                Task::none()
            }
            Message::ModesLoaded(hint, modes) => {
                if let Some(editor) = &mut self.editor {
                    // Discard if the user already selected a different
                    // head before this (possibly slow) D-Bus round trip
                    // returned.
                    if editor.selected.as_deref() == Some(hint.as_str()) {
                        editor.available_modes = modes
                            .into_iter()
                            .map(|(width, height, refresh_mhz, preferred)| ModeOption { width, height, refresh_mhz, preferred })
                            .collect();
                        editor.modes_answered = true;
                    }
                }
                Task::none()
            }
            Message::FieldTransform(label) => {
                self.edit(|editor| editor.field_transform = label);
                Task::none()
            }
            Message::HeadDragMoved(connector_hint, x, y) => {
                if let Some(editor) = &mut self.editor {
                    if let Some(head) = editor.profile.heads.iter_mut().find(|h| h.connector_hint == connector_hint) {
                        head.x = x;
                        head.y = y;
                    }
                    if editor.selected.as_deref() == Some(connector_hint.as_str()) {
                        editor.field_x = x.to_string();
                        editor.field_y = y.to_string();
                    }
                }
                // Fires per frame while dragging, and none of them applies
                // anything — the whole gesture is one edit, and Apply is what
                // puts it on screen.
                self.edited();
                Task::none()
            }
            Message::FieldWidth(v) => {
                self.edit(|editor| editor.field_width = v);
                Task::none()
            }
            Message::FieldHeight(v) => {
                self.edit(|editor| editor.field_height = v);
                Task::none()
            }
            Message::FieldRefresh(v) => {
                self.edit(|editor| editor.field_refresh = v);
                Task::none()
            }
            Message::FieldScale(v) => {
                self.edit(|editor| editor.field_scale = v);
                Task::none()
            }
            Message::SwapThem => {
                if let Some(editor) = &mut self.editor {
                    if let Some((a, b)) = identical_pair(&editor.profile.heads) {
                        let pair = normal_pair(&(a, b));
                        // The pair is in the draft or it is not: pressing again
                        // takes it back, and the layout is as it was.
                        let mut swaps = swap_set(&editor.profile.head_swaps);
                        match swaps.iter().position(|p| *p == pair) {
                            Some(at) => {
                                swaps.remove(at);
                            }
                            None => swaps.push(pair),
                        }
                        editor.profile.head_swaps = swaps;
                    }
                }
                self.edited();
                Task::none()
            }
            Message::PolicyChosen(policy) => {
                if let Some(editor) = &mut self.editor {
                    editor.profile.extra_output_policy = policy;
                }
                self.edited();
                Task::none()
            }
            Message::ApplyEditor => {
                let Some(editor) = self.editor.as_ref().filter(|e| e.is_dirty()) else { return Task::none() };
                // A second press while the first is on its way does nothing.
                if self.applying.is_some() {
                    return Task::none();
                }
                let is_current = self.current_profile_id.as_ref() == Some(&editor.profile.id);
                let draft = editor.profile.clone();
                self.applying = Some(draft.clone());
                self.failure = None;
                self.went_back = None;
                Task::perform(save_geometry(draft, is_current), Message::LayoutSaved)
            }
            Message::DiscardEdits => {
                // Back to what displayd stores, which is what the compositor
                // is running — nothing to ask it.
                if let Some(editor) = &mut self.editor {
                    editor.profile = editor.stored.clone();
                    editor.reseed();
                }
                self.edited();
                Task::none()
            }
            Message::ResolutionSelected(res) => {
                self.edit(|editor| {
                    editor.field_width = res.width.to_string();
                    editor.field_height = res.height.to_string();
                    // The old refresh rate may not exist at the new
                    // resolution; snap to the fastest one that does.
                    if let Some(best) = editor
                        .available_modes
                        .iter()
                        .filter(|m| m.width == res.width && m.height == res.height)
                        .map(|m| m.refresh_mhz)
                        .max()
                    {
                        let current = editor
                            .field_refresh
                            .trim()
                            .parse::<f64>()
                            .map(|hz| (hz * 1000.0).round() as i32)
                            .unwrap_or(0);
                        let still_valid = editor
                            .available_modes
                            .iter()
                            .any(|m| m.width == res.width && m.height == res.height && m.refresh_mhz == current);
                        if !still_valid {
                            editor.field_refresh = format!("{:.3}", best as f64 / 1000.0);
                        }
                    }
                    // Which scales are achievable depends on the resolution
                    // — they're the divisors of its gcd — so one that was
                    // valid a moment ago need not be at the new size. Same
                    // reasoning as the refresh rate above.
                    if let Ok(pct) = editor.field_scale.trim().parse::<f64>() {
                        let snapped = nearest_valid_scale(res.width, res.height, pct / 100.0) * 100.0;
                        editor.field_scale = format!("{snapped:.4}");
                    }
                });
                Task::none()
            }
            Message::RefreshSelected(rate) => {
                self.edit(|editor| editor.field_refresh = format!("{:.3}", rate.mhz as f64 / 1000.0));
                Task::none()
            }
            Message::LayoutSaved(result) => {
                let written = self.applying.take();
                match result {
                    Ok(()) => {
                        self.failure = None;
                        // What displayd stores is now what was sent; an edit
                        // made while it was on its way stays waiting.
                        if let (Some(editor), Some(written)) = (&mut self.editor, written) {
                            editor.stored = written;
                        }
                        self.load()
                    }
                    Err(failure) => {
                        // The draft is kept; displayd's words are config.
                        tracing::debug!(why = ?failure.why, "displayd refused the layout");
                        self.failure = Some(failure);
                        Task::none()
                    }
                }
            }
            Message::StartService => {
                // Drawn only for an installed unit, and a second press while
                // the first runs does nothing.
                if self.starting || self.unit_installed != Some(true) {
                    return Task::none();
                }
                self.starting = true;
                self.start_failed = false;
                let units = Arc::clone(&self.units);
                Task::perform(
                    async move {
                        match tokio::task::spawn_blocking(move || units.start(DISPLAYD_UNIT)).await {
                            Ok(result) => result,
                            Err(e) => Err(e.to_string()),
                        }
                    },
                    Message::ServiceStarted,
                )
            }
            Message::UnitChecked(installed) => {
                self.unit_asking = false;
                self.unit_installed = installed;
                Task::none()
            }
            Message::ServiceStarted(Ok(())) => {
                // `systemctl start` returns when the process is started, not
                // when it has taken its name on the bus: look a moment later.
                Task::perform(async { tokio::time::sleep(START_SETTLES_IN).await }, |()| Message::StartSettled)
            }
            Message::ServiceStarted(Err(_)) => {
                // systemctl's words are not the page's.
                self.starting = false;
                self.start_failed = true;
                Task::none()
            }
            Message::StartSettled => {
                let task = self.load();
                self.settling = Some(self.load_gen);
                task
            }
            Message::ImportFromConfig => {
                self.import_review = Some(ImportState::Running);
                Task::perform(import_with_layout(), Message::ImportEvaluated)
            }
            Message::ImportEvaluated((result, live)) => {
                let hyprforge_dir = hyprforge_core::paths::hypr_hyprforge_dir();
                let monitors: Vec<ImportedMonitor> = result
                    .calls
                    .iter()
                    // Hyprforge's own generated `monitors.lua` is
                    // `require()`d from hyprland.lua too, so it gets
                    // evaluated right along with the user's own —
                    // excluded here, or the daemon's own fallback would
                    // show up as something to review.
                    .filter(|call| !call.source_path.starts_with(&hyprforge_dir))
                    .filter_map(|call| parse_monitor_call(&call.kind, &call.args))
                    .map(|mut m| {
                        m.target = m.resolve(&live);
                        // Pre-checked only when it can really be applied.
                        m.checked = m.target.is_some() && m.geometry().is_some();
                        m
                    })
                    .collect();
                self.import_review = Some(ImportState::Ready(ImportSummary { monitors, failures: result.failures }));
                Task::none()
            }
            Message::ImportToggle(i, checked) => {
                if let Some(ImportState::Ready(review)) = &mut self.import_review {
                    if let Some(m) = review.monitors.get_mut(i) {
                        // Only an applicable entry can be ticked; the view
                        // doesn't offer a checkbox for the others, and this
                        // guards the message arriving anyway.
                        if m.target.is_some() && m.geometry().is_some() {
                            m.checked = checked;
                        }
                    }
                }
                Task::none()
            }
            Message::ImportApply => {
                let Some(ImportState::Ready(review)) = &self.import_review else {
                    return Task::none();
                };
                // The profile for what's connected right now. Auto-learn
                // guarantees one exists — "nothing matches" is precisely the
                // condition that creates it — so there is nothing to invent.
                let Some(profile_id) = self.current_profile_id.clone().or_else(|| (!self.current_fingerprint.is_empty()).then(|| self.current_fingerprint.clone())) else {
                    self.failure = Some(Failure::refused("no layout for the current screens yet"));
                    return Task::none();
                };
                let edits: Vec<(String, ImportGeometry)> = review
                    .importable()
                    .filter(|(_, m)| m.checked)
                    .filter_map(|(_, m)| Some((m.target.clone()?, m.geometry()?)))
                    .collect();
                if edits.is_empty() {
                    return Task::none();
                }
                self.import_review = None;
                Task::perform(apply_imported_geometry(profile_id, edits), Message::ImportApplied)
            }
            Message::ImportApplied(result) => {
                self.failure = result.err();
                // What an import wrote is what displayd now stores.
                let follow = self.follow_current(true);
                Task::batch([self.load(), follow])
            }
            Message::ImportClose => {
                self.import_review = None;
                Task::none()
            }
            Message::Highlight(row) => {
                let row = if row == DisplayRow::Closed {
                    match self.closed_on.take() {
                        Some(id) => DisplayRow::Layout(id),
                        None => return Task::none(),
                    }
                } else {
                    row
                };
                reveal::start(&mut self.highlight, row, Message::HighlightEnded)
            }
            Message::HighlightEnded(at) => {
                reveal::end(&mut self.highlight, at);
                Task::none()
            }
        }
    }

    /// Both pages in one view, for whatever hosts a module without knowing
    /// pages: the shell draws each page itself ([`DisplaysModule::displays_page`]).
    fn view(&self, scale: FontScale) -> Element<'_, Message> {
        self.displays_page(scale, false, false, Instant::now())
    }

    fn subscription(&self) -> Subscription<Message> {
        if !matches!(self.service, Service::Running | Service::NotAnswering) {
            return Subscription::none();
        }
        let signals = Subscription::run(signal_stream);
        match self.revert_seconds_left {
            Some(_) => Subscription::batch([signals, iced::time::every(Duration::from_secs(1)).map(|_| Message::RevertTick)]),
            None => signals,
        }
    }
}

impl DisplaysModule {
    /// A read asked by [`Message::StartSettled`] has answered: Start it is
    /// done with, and a service that still is not there says so.
    fn settle_start(&mut self, generation: u64, running: bool) {
        if self.settling == Some(generation) {
            self.settling = None;
            self.starting = false;
            self.start_failed = !running;
        } else if running {
            // Something else started it, or it came up by itself.
            self.starting = false;
            self.start_failed = false;
        }
    }
}

/// How long after `systemctl start` returns the service is asked for: time to
/// take its name on the bus. A service that is not there then is not coming.
const START_SETTLES_IN: Duration = Duration::from_millis(1500);

impl DisplaysModule {
    /// The "Import from config" flow's loading state and summary.
    ///
    /// Unlike Window Rules/Shortcuts' import, this is read-only — there's
    /// nothing to check and add. A hand-written `hl.monitor()` rule only
    /// ever names an `output` selector, never the make/model/serial
    /// triple a stored `Profile` is keyed on, so turning one into a real
    /// profile would mean guessing an identity — a wrong guess is safe
    /// (it just never matches anything) but still not something to do
    /// silently. The common case doesn't need this anyway: displayd
    /// already learns a profile automatically the moment it sees a
    /// display it doesn't recognise.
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
                    "{} file{} couldn't be evaluated:",
                    review.failures.len(),
                    if review.failures.len() == 1 { "" } else { "s" }
                ),
                13.0,
                scale,
            )]
            .spacing(spacing::XS);
            for (path, reason) in &review.failures {
                failures = failures.push(meta_text(format!("{} — {reason}", path.display()), 12.0, scale));
            }
            body = body.push(section("Couldn't evaluate", scale, failures.spacing(spacing::XS)));
        }

        if review.monitors.is_empty() {
            body = body.push(meta_text(
                "No hand-written hl.monitor() rules found outside Hyprforge's own \
                 generated files.",
                BASE_TEXT_SIZE,
                scale,
            ));
        } else {
            let mut list = column![].spacing(spacing::SM);
            for (i, m) in review.monitors.iter().enumerate() {
                let summary = if m.disabled {
                    format!("{} — disabled", m.selector)
                } else {
                    format!(
                        "{}  mode {}  position {}  scale {}",
                        m.selector,
                        m.mode.as_deref().unwrap_or("preferred"),
                        m.position.as_deref().unwrap_or("auto"),
                        m.scale.as_deref().unwrap_or("auto"),
                    )
                };
                let applicable = m.target.is_some() && m.geometry().is_some();
                let mut info = column![scaled_text(summary, 13.0, scale)]
                    .spacing(spacing::XS)
                    .width(Length::Fill);
                // Say which of the three states this entry is in, because
                // "you can't import this" and "you can" look identical
                // otherwise.
                info = info.push(match (&m.target, applicable) {
                    (Some(connector), true) => meta_text(
                        format!("Connected as {connector} — can be imported"),
                        12.0,
                        scale,
                    ),
                    (Some(connector), false) => meta_text(
                        format!(
                            "Connected as {connector}, but this rule leaves the mode or \
                             position up to Hyprland, so there are no numbers to import."
                        ),
                        12.0,
                        scale,
                    ),
                    (None, _) => meta_text(
                        "That display isn't connected right now, so there's nothing to \
                         import it into.",
                        12.0,
                        scale,
                    ),
                });

                let row_content: Element<'_, Message> = if applicable {
                    row![
                        checkbox(m.checked).on_toggle(move |v| Message::ImportToggle(i, v)),
                        info,
                    ]
                    .spacing(spacing::SM)
                    .align_y(iced::Alignment::Center)
                    .into()
                } else {
                    info.into()
                };
                list = list.push(row_content);
            }
            body = body.push(section("Found in your config", scale, list));

            let can_apply = review.importable().any(|(_, m)| m.checked);
            body = body.push(meta_text(
                "Checked entries write their position, size, refresh and scale into \
                 the profile for the displays you're using now. Transform is left \
                 alone — Hyprland numbers it its own way, and getting that wrong \
                 rotates a screen.\n\nAnything not connected can't be imported: a \
                 profile is keyed on the panel's make/model/serial, and an output \
                 selector doesn't carry that. Plug the display in once and Hyprforge \
                 learns a correct profile from it on its own.",
                12.0,
                scale,
            ));

            body = body.push(
                container(
                    row![
                        secondary_button("Close").on_press(Message::ImportClose),
                        {
                            let b = primary_button("Import checked");
                            if can_apply { b.on_press(Message::ImportApply) } else { b }
                        },
                    ]
                    .spacing(spacing::SM),
                )
                .width(Length::Fill)
                .align_x(iced::alignment::Horizontal::Right),
            );
            return container(body).padding(spacing::LG).into();
        }

        body = body.push(
            container(secondary_button("Close").on_press(Message::ImportClose)).width(Length::Fill),
        );

        container(body).padding(spacing::LG).into()
    }
}

/// How long any displayd query may take before the app gives up on it.
///
/// zbus has no reply timeout on a `#[proxy]`-generated method, and no
/// attribute to ask for one, so the bound has to be applied at the call
/// site — which is what the `command::TIMEOUT` rule already says for
/// anything that waits on another process. Without it a wedged daemon
/// leaves the screen showing "Applying…" with no way out, which is the
/// dead end pillar #3 rules out.
const CALL_TIMEOUT: Duration = hyprforge_core::command::TIMEOUT;

/// Applying is not a query and must not share a query's bound.
///
/// displayd commits to the compositor and waits for it to settle: three
/// attempts at up to 3s to test plus 3s to apply, so 18s of legitimate
/// work before it gives up on its own. A shorter bound here would abandon
/// applies that were about to succeed — and abandon them *after* the
/// compositor had already changed mode, which is the worst moment to stop
/// listening. This sits above the daemon's own ceiling, so reaching it
/// means displayd is genuinely wedged rather than merely busy.
const APPLY_TIMEOUT: Duration = Duration::from_secs(25);

/// Bounds one displayd call and turns whatever happened into a [`Failure`].
///
/// `what` names the call in the user's terms. The words are for the dim
/// config line: a call that did not come back is
/// [`Why::NotAnswering`], one nobody was there to take is
/// [`Why::NotRunning`], and anything displayd answered is a refusal.
async fn bounded<T>(
    what: &str,
    within: Duration,
    call: impl std::future::Future<Output = zbus::Result<T>>,
) -> Result<T, Failure> {
    match tokio::time::timeout(within, call).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(e)) => Err(Failure::from_zbus(&e)),
        Err(_) => Err(Failure::not_answering(format!(
            "{what} timed out after {}s — the display daemon isn't answering. \
             Check `systemctl --user status hyprforge-displayd`.",
            within.as_secs()
        ))),
    }
}

/// The session bus and a proxy on it, both bounded.
///
/// Connecting can hang for the same reason a call can — a bus that
/// accepts the socket and never replies — so the connection is no safer
/// unbounded than the calls that follow it.
async fn connect() -> Result<zbus::Connection, Failure> {
    match tokio::time::timeout(CALL_TIMEOUT, zbus::Connection::session()).await {
        Ok(result) => result.map_err(|e| Failure::from_zbus(&e)),
        Err(_) => Err(Failure::not_answering("the session bus isn't answering")),
    }
}

async fn displayd(conn: &zbus::Connection) -> Result<DisplaydProxy<'_>, Failure> {
    bounded("connecting to the display daemon", CALL_TIMEOUT, DisplaydProxy::new(conn)).await
}

/// One stored layout, parsed. What `GetProfile` sends that this page does not
/// read is left out; what it fails to send is a refusal.
async fn profile_of(proxy: &DisplaydProxy<'_>, id: &str) -> Result<ProfileDetail, Failure> {
    let json = bounded("reading the layout", CALL_TIMEOUT, proxy.get_profile(id)).await?;
    serde_json::from_str(&json).map_err(|e| Failure::refused(e.to_string()))
}

async fn read_layouts() -> Result<LoadedState, Failure> {
    let conn = connect().await?;
    let proxy = displayd(&conn).await?;
    let mut profiles: Vec<ProfileInfo> = bounded("listing display profiles", CALL_TIMEOUT, proxy.list_profiles())
        .await?
        .into_iter()
        .map(|(id, name, _head_count, _last_used)| ProfileInfo { id, name, screens: None })
        .collect();
    let current_fingerprint =
        bounded("reading the current displays", CALL_TIMEOUT, proxy.get_current_fingerprint()).await?;
    let competing_monitor_rules =
        bounded("checking for competing monitor rules", CALL_TIMEOUT, proxy.competing_monitor_rules()).await?;
    let current_profile = bounded("reading the active profile", CALL_TIMEOUT, proxy.get_current_profile()).await?;
    // Each layout's screens, for the hint under its name. One that could not
    // be read has no hint — never an empty layout — and once one has not
    // answered the rest are not waited for: the list is not worth a wedged
    // daemon's patience times the number of layouts.
    for profile in &mut profiles {
        match profile_of(&proxy, &profile.id).await {
            Ok(detail) => {
                let names: Vec<String> = detail
                    .heads
                    .iter()
                    .filter(|h| h.enabled)
                    .map(|h| screen_name(h, &detail.heads))
                    .collect();
                profile.screens = Some(screens_phrase(&names));
            }
            Err(failure) if failure.why == Why::NotAnswering => break,
            Err(_) => {}
        }
    }
    Ok(LoadedState { profiles, current_fingerprint, competing_monitor_rules, current_profile })
}

async fn apply(id: String) -> (String, Result<(), Failure>) {
    let result = apply_inner(&id).await;
    (id, result)
}

/// Always the reversible variant here: a GUI apply is exactly the case the
/// confirm/revert window exists for. `ApplyProfile` stays immediate for
/// scripted `displayctl` use, which has no prompt to click.
async fn apply_inner(id: &str) -> Result<(), Failure> {
    let conn = connect().await?;
    let proxy = displayd(&conn).await?;
    bounded("applying the layout", APPLY_TIMEOUT, proxy.apply_profile_reversible(id)).await.map(|_seconds| ())
}

/// What the pending change changed. Any failure — a daemon older than
/// the method, one that doesn't answer — is an empty list: the prompt
/// still asks, only without naming the change, which is no worse than
/// before it could.
async fn pending_changes() -> Vec<String> {
    let lines = async {
        let conn = connect().await?;
        let proxy = displayd(&conn).await?;
        bounded("describing the pending change", CALL_TIMEOUT, proxy.pending_changes()).await
    };
    lines.await.unwrap_or_else(|e: Failure| {
        tracing::debug!(why = ?e.why, "the display daemon didn't describe the pending change");
        Vec::new()
    })
}

async fn confirm_layout() -> Result<(), Failure> {
    let conn = connect().await?;
    let proxy = displayd(&conn).await?;
    bounded("confirming the layout", CALL_TIMEOUT, proxy.confirm_layout()).await
}

async fn revert_layout() -> Result<(), Failure> {
    let conn = connect().await?;
    let proxy = displayd(&conn).await?;
    bounded("reverting the layout", APPLY_TIMEOUT, proxy.revert_layout()).await
}

async fn rename(id: String, new_name: String) -> Result<(), Failure> {
    let conn = connect().await?;
    let proxy = displayd(&conn).await?;
    bounded("renaming the profile", CALL_TIMEOUT, proxy.rename_profile(&id, &new_name)).await
}

/// Writes imported geometry into the profile for the currently-connected
/// displays, one head at a time.
///
/// Deliberately reuses `SetHeadGeometry` rather than adding a
/// "create profile from a config file" RPC. Every profile in this system is
/// born from really-observed hardware, and that invariant is what makes
/// matching trustworthy — a profile conjured from a `desc:` string carries
/// no serial and could never match anything. For a display that *is*
/// plugged in, the profile already exists and only its numbers need
/// changing, which is exactly what this RPC is for.
///
/// Transform is left alone: `hl.monitor`'s transform is an integer with
/// Hyprland's own numbering, and mapping it wrong would rotate someone's
/// screen. Position, size, refresh and scale are the fields worth importing.
async fn apply_imported_geometry(
    profile_id: String,
    edits: Vec<(String, ImportGeometry)>,
) -> Result<(), Failure> {
    let conn = connect().await?;
    let proxy = displayd(&conn).await?;
    let detail = profile_of(&proxy, &profile_id).await?;

    for (connector, geometry) in edits {
        // The stored head to write into. `connector_hint` is the connector
        // the profile was learned on, so for the connected case it is the
        // live connector — but an unmatched name is skipped rather than
        // guessed at, since writing to the wrong head moves the wrong
        // display.
        let Some(head) = detail.heads.iter().find(|h| h.connector_hint == connector) else {
            continue;
        };
        bounded(
            "saving the display position",
            CALL_TIMEOUT,
            proxy.set_head_geometry(
                &profile_id,
                &head.connector_hint,
                geometry.x,
                geometry.y,
                geometry.width,
                geometry.height,
                geometry.refresh_mhz,
                geometry.scale,
                &head.transform,
            ),
        )
        .await?;
    }
    Ok(())
}

async fn delete(id: String) -> Result<(), Failure> {
    let conn = connect().await?;
    let proxy = displayd(&conn).await?;
    bounded("deleting the profile", CALL_TIMEOUT, proxy.delete_profile(&id)).await
}

async fn load_profile(id: String) -> Result<ProfileDetail, Failure> {
    let conn = connect().await?;
    let proxy = displayd(&conn).await?;
    profile_of(&proxy, &id).await
}

/// `(connector_hint, x, y, width, height, refresh_mhz, scale, transform)`.
type HeadGeometry = (String, i32, i32, i32, i32, i32, f64, String);

/// Hands `draft` to displayd: its policy and swap differences, then every
/// head's geometry, then — only when `apply` — the reversible apply that
/// starts the countdown. Editing a layout that isn't the one in use must
/// never switch the user's displays out from under them just because they
/// touched a dropdown: those edits are saved and take effect the next time
/// that setup is plugged in.
///
/// What displayd stores is read **first**, here, and the plan is made from
/// that and not from what the page remembers: a swap is a toggle, and a page
/// that retried after a half-finished Apply from a stale memory would turn
/// the swap back.
async fn save_geometry(draft: ProfileDetail, apply: bool) -> Result<(), Failure> {
    let conn = connect().await?;
    let proxy = displayd(&conn).await?;
    let stored = profile_of(&proxy, &draft.id).await?;
    for call in apply_plan(&draft, &stored, apply) {
        match call {
            Call::SetPolicy { profile, policy } => {
                bounded("saving the extra-display policy", CALL_TIMEOUT, proxy.set_extra_output_policy(&profile, &policy)).await?;
            }
            Call::SwapHeads { profile, a, b } => {
                bounded("swapping the displays", CALL_TIMEOUT, proxy.swap_heads(&profile, &a, &b)).await?;
            }
            Call::SetGeometry { profile, head: (connector_hint, x, y, width, height, refresh_mhz, scale, transform) } => {
                bounded(
                    "saving the display position",
                    CALL_TIMEOUT,
                    proxy.set_head_geometry(&profile, &connector_hint, x, y, width, height, refresh_mhz, scale, &transform),
                )
                .await?;
            }
            Call::ApplyReversible { profile } => {
                bounded("applying the layout", APPLY_TIMEOUT, proxy.apply_profile_reversible(&profile)).await?;
            }
        }
    }
    Ok(())
}

async fn fetch_modes(connector_hint: String) -> Vec<(i32, i32, i32, bool)> {
    let Ok(conn) = connect().await else {
        return Vec::new();
    };
    let Ok(proxy) = displayd(&conn).await else {
        return Vec::new();
    };
    bounded("listing display modes", CALL_TIMEOUT, proxy.get_available_modes(&connector_hint))
        .await
        .unwrap_or_default()
}



/// `None` if this isn't a `monitor` call, or it has no `output` at all
/// (Hyprland requires one).
///
/// Never attempts to reconstruct an `Identity` (make/model/serial) from
/// the `output` selector — see [`ImportedMonitor`]'s doc comment for why
/// that would risk a profile that silently never matches anything. This
/// only extracts what's safe to show as information.
fn parse_monitor_call(kind: &str, args: &[serde_json::Value]) -> Option<ImportedMonitor> {
    if kind != "monitor" {
        return None;
    }
    let table = args.first()?.as_object()?;
    let selector = table.get("output")?.as_str()?.to_string();
    if selector.is_empty() {
        return None;
    }
    let field_as_string = |key: &str| -> Option<String> {
        match table.get(key)? {
            serde_json::Value::String(s) => Some(s.clone()),
            serde_json::Value::Number(n) => Some(n.to_string()),
            _ => None,
        }
    };
    Some(ImportedMonitor {
        selector,
        disabled: table.get("disabled").and_then(serde_json::Value::as_bool).unwrap_or(false),
        mode: field_as_string("mode"),
        position: field_as_string("position"),
        scale: field_as_string("scale"),
        // Filled in once the live layout is known — see
        // `Message::ImportEvaluated`.
        target: None,
        checked: false,
    })
}

/// The currently-connected outputs, for resolving imported `output`
/// selectors. An unreachable daemon yields an empty list, which makes every
/// entry unresolvable and therefore read-only — the honest outcome, since
/// without knowing what's plugged in nothing can be safely applied.
async fn current_layout() -> Vec<LiveHead> {
    let Ok(conn) = connect().await else {
        return Vec::new();
    };
    let Ok(proxy) = displayd(&conn).await else {
        return Vec::new();
    };
    let Ok(json) =
        bounded("reading the current layout", CALL_TIMEOUT, proxy.get_current_layout()).await
    else {
        return Vec::new();
    };
    serde_json::from_str(&json).unwrap_or_default()
}

/// Evaluates the user's config and reads the live layout together, since an
/// imported entry is only meaningful next to what's actually connected.
async fn import_with_layout() -> (hyprforge_lua_import::ImportResult, Vec<LiveHead>) {
    let (result, live) = tokio::join!(super::evaluate_user_config(), current_layout());
    (result, live)
}

fn signal_stream() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(100, |mut output| async move {
        loop {
            if let Err(e) = forward_signals(&mut output).await {
                tracing::warn!(error = %e, "displayd signal stream disconnected; retrying in 3s");
            }
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }
    })
}

async fn forward_signals(
    output: &mut iced::futures::channel::mpsc::Sender<Message>,
) -> anyhow::Result<()> {
    use iced::futures::SinkExt;
    use iced::futures::StreamExt;

    // Deliberately *not* bounded by `CALL_TIMEOUT`, unlike every method
    // call above it. These are subscriptions: waiting is what they do, and
    // a signal stream that gave up after five seconds would simply stop
    // reporting that the displays had changed. The bound belongs on calls
    // that owe an answer, not on a stream that owes one only when
    // something happens.
    let conn = zbus::Connection::session().await?;
    let proxy = DisplaydProxy::new(&conn).await?;
    let mut applied = proxy.receive_profile_applied().await?;
    let mut seen = proxy.receive_new_topology_seen().await?;
    let mut revert_pending = proxy.receive_revert_pending().await?;
    let mut revert_resolved = proxy.receive_revert_resolved().await?;

    loop {
        tokio::select! {
            next = revert_pending.next() => {
                let Some(signal) = next else { break };
                let args = signal.args()?;
                let _ = output
                    .send(Message::SignalReceived(SignalKind::RevertPending {
                        seconds: args.seconds,
                    }))
                    .await;
            }
            next = revert_resolved.next() => {
                let Some(signal) = next else { break };
                let args = signal.args()?;
                let _ = output
                    .send(Message::SignalReceived(SignalKind::RevertResolved {
                        reverted: args.reverted,
                    }))
                    .await;
            }
            next = applied.next() => {
                let Some(signal) = next else { break };
                let args = signal.args()?;
                let _ = output
                    .send(Message::SignalReceived(SignalKind::ProfileApplied {
                        id: args.id.clone(),
                        tier: args.tier.clone(),
                    }))
                    .await;
            }
            next = seen.next() => {
                let Some(signal) = next else { break };
                let args = signal.args()?;
                let _ = output
                    .send(Message::SignalReceived(SignalKind::NewTopologySeen {
                        summary: args.summary.clone(),
                    }))
                    .await;
            }
        }
    }
    Ok(())
}

// --- what the offscreen render draws ----------------------------------------

/// The states the offscreen render draws Displays and Saved layouts in.
/// Invented: nothing here is read from this machine, and nothing asks displayd.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DisplaysFixture {
    /// The laptop alone: one screen, and two layouts remembered.
    OneScreen,
    /// Docked: the Dell and the built-in screen.
    TwoScreens,
    /// Docked, with the Dell's scale changed to 150% and not applied.
    TwoScreensDraft,
    /// Docked, the built-in screen selected.
    BuiltInSelected,
    /// Two screens that report one name, so the swap is offered.
    Identical,
    /// ... and the swap pressed, waiting.
    IdenticalSwapped,
    /// The display service is not running, and its unit is installed.
    NotRunning,
    /// ... and nothing says its unit is installed.
    NotRunningNoUnit,
    /// ... and starting it did not bring it up.
    StartFailed,
    /// The page has not heard from displayd yet.
    NotYetKnown,
    /// displayd answers, and has not matched a layout to these screens yet.
    NoLayoutYet,
    /// displayd did not answer the last read: the rows stay.
    NotAnswering,
    /// displayd cannot read its own settings.
    Unreadable,
    /// The built-in screen's modes could not be read.
    ModesUnreadable,
    /// The person's own Hyprland config also sets screens.
    ConfigAlsoSets,
    /// Apply was refused, and the draft is kept.
    ApplyRefused,
    /// The prompt ran out: "Went back to the old settings".
    WentBack,
    /// The built-in screen is mirrored by a hand-written config.
    Mirrored,
    /// Saved layouts, nothing waiting.
    SavedLayouts,
    /// Saved layouts with a Use that was refused.
    UseRefused,
    /// A layout's dialog, its name as it is.
    RenameOpen,
    /// ... with a name that is another layout's.
    RenameDuplicate,
    /// ... with nothing typed.
    RenameEmpty,
    /// ... a new name that displayd refused.
    RenameRefused,
    /// Saved layouts with the policy changed and waiting.
    PolicyDraft,
}

#[cfg(test)]
pub(crate) fn fixture_head(model: &str, connector: &str, (x, y): (i32, i32), (w, h): (i32, i32), mhz: i32, scale: f64) -> serde_json::Value {
    serde_json::json!({
        "make": "Fixture Maker", "model": model, "serial": "0", "connector_hint": connector,
        "x": x, "y": y, "width": w, "height": h, "refresh_mhz": mhz,
        "scale": scale, "transform": "Normal", "enabled": true,
    })
}

#[cfg(test)]
pub(crate) fn fixture_profile(id: &str, name: &str, heads: Vec<serde_json::Value>) -> ProfileDetail {
    serde_json::from_value(serde_json::json!({
        "id": id, "name": name, "extra_output_policy": "extend_right", "head_swaps": [], "head": heads,
    }))
    .expect("the fixture is a profile")
}

#[cfg(test)]
impl DisplaysModule {
    /// A module in a given state, built by feeding `update` what displayd
    /// would have answered — the tasks it returns are dropped, so nothing
    /// asks displayd, runs `systemctl`, or touches this machine.
    pub(crate) fn render_fixture(&mut self, fixture: DisplaysFixture) {
        use super::user_service::fake::FakeUnits;
        use DisplaysFixture as F;
        let units = match fixture {
            F::NotRunning | F::StartFailed => FakeUnits::new(Some(true), Ok(())),
            _ => FakeUnits::new(Some(false), Ok(())),
        };
        *self = DisplaysModule::fresh(Arc::new(units), HyprConfig::Lua(std::path::PathBuf::new()), None);
        let dell = || fixture_head("Dell U2723QE", "DP-1", (0, 0), (3840, 2160), 60000, 1.0);
        let built_in = |at: (i32, i32)| fixture_head("0x0BC9", "eDP-1", at, (2560, 1600), 165000, 1.6);
        let home = fixture_profile("home", "Home desk", vec![dell(), built_in((3840, 1160))]);
        let laptop = fixture_profile("laptop", "Laptop only", vec![built_in((0, 0))]);
        let twins = fixture_profile(
            "twins",
            "Home desk",
            vec![
                fixture_head("Dell U2723QE", "DP-1", (0, 0), (2560, 1440), 60000, 1.0),
                fixture_head("Dell U2723QE", "DP-2", (2560, 0), (2560, 1440), 60000, 1.0),
            ],
        );
        let (in_use, others): (ProfileDetail, Vec<ProfileDetail>) = match fixture {
            F::OneScreen => (laptop.clone(), vec![home.clone()]),
            F::Identical | F::IdenticalSwapped => (twins.clone(), vec![laptop.clone()]),
            _ => (home.clone(), vec![laptop.clone()]),
        };
        let info = |p: &ProfileDetail| ProfileInfo {
            id: p.id.clone(),
            name: p.name.clone(),
            screens: Some(screens_phrase(&p.heads.iter().map(|h| screen_name(h, &p.heads)).collect::<Vec<_>>())),
        };
        let mut listed: Vec<ProfileInfo> = std::iter::once(&in_use).chain(others.iter()).map(info).collect();
        // Home desk first, as displayd lists by what was used last.
        listed.sort_by(|a, b| a.name.cmp(&b.name));
        let loaded = |m: &mut DisplaysModule| {
            let state = LoadedState {
                profiles: listed.clone(),
                current_fingerprint: "0000000000000000".to_string(),
                competing_monitor_rules: if fixture == F::ConfigAlsoSets { vec!["hyprland.lua".to_string()] } else { Vec::new() },
                current_profile: in_use.id.clone(),
            };
            let _ = m.update(Message::Loaded(m.load_gen, Ok(state)));
        };
        match fixture {
            F::NotRunning | F::NotRunningNoUnit | F::StartFailed => {
                let _ = self.update(Message::Loaded(self.load_gen, Err(Failure { why: Why::NotRunning, text: "no one owns the name".into() })));
                let _ = self.update(Message::UnitChecked(self.units.installed(DISPLAYD_UNIT)));
                if fixture == F::StartFailed {
                    self.starting = true;
                    let _ = self.update(Message::ServiceStarted(Err("exit status 5".into())));
                }
                return;
            }
            F::NotYetKnown => return,
            F::Unreadable => {
                let _ = self.update(Message::Loaded(self.load_gen, Err(Failure::refused("profiles.toml: expected a table"))));
                return;
            }
            _ => {}
        }
        loaded(self);
        if fixture == F::NoLayoutYet {
            self.current_profile_id = None;
            self.editor = None;
            return;
        }
        // The layout in use, read for the editor, and the screen's modes.
        let _ = self.update(Message::LayoutLoaded(self.editor_gen, Ok(in_use.clone())));
        let _ = self.update(Message::CurrentLayoutRead(self.current_gen, in_use.id.clone(), Ok(in_use.clone())));
        let modes_dell = vec![(3840, 2160, 60000, true), (3840, 2160, 30000, false), (2560, 1440, 60000, false), (1920, 1080, 60000, false)];
        let modes_built_in = vec![(2560, 1600, 165000, true), (2560, 1600, 60000, false), (1920, 1200, 60000, false)];
        let selected = self.editor.as_ref().and_then(|e| e.selected.clone()).unwrap_or_default();
        let _ = self.update(Message::ModesLoaded(selected.clone(), if selected == "eDP-1" { modes_built_in.clone() } else { modes_dell }));
        match fixture {
            F::BuiltInSelected => {
                let _ = self.update(Message::SelectHead("eDP-1".into()));
                let _ = self.update(Message::ModesLoaded("eDP-1".into(), modes_built_in));
            }
            F::ModesUnreadable => {
                let _ = self.update(Message::SelectHead("eDP-1".into()));
                let _ = self.update(Message::ModesLoaded("eDP-1".into(), Vec::new()));
            }
            F::TwoScreensDraft | F::ApplyRefused => {
                let _ = self.update(Message::FieldScale("150.0000".into()));
                if fixture == F::ApplyRefused {
                    let _ = self.update(Message::ApplyEditor);
                    let _ = self.update(Message::LayoutSaved(Err(Failure::refused("the compositor refused the mode"))));
                }
            }
            F::IdenticalSwapped => {
                let _ = self.update(Message::SwapThem);
            }
            F::WentBack => {
                let _ = self.update(Message::SignalReceived(SignalKind::RevertResolved { reverted: true }));
            }
            F::Mirrored => {
                if let Some(editor) = &mut self.editor {
                    for head in editor.profile.heads.iter_mut().chain(editor.stored.heads.iter_mut()) {
                        if head.connector_hint == "eDP-1" {
                            head.transform = "Flipped".to_string();
                        }
                    }
                }
                let _ = self.update(Message::SelectHead("eDP-1".into()));
                let _ = self.update(Message::ModesLoaded("eDP-1".into(), modes_built_in));
            }
            F::UseRefused => {
                let _ = self.update(Message::Apply("laptop".into()));
                let _ = self.update(Message::Applied("laptop".into(), Err(Failure::refused("no such mode"))));
            }
            F::RenameOpen | F::RenameDuplicate | F::RenameEmpty | F::RenameRefused => {
                let _ = self.update(Message::OpenLayout("home".into()));
                match fixture {
                    F::RenameDuplicate => {
                        let _ = self.update(Message::RenameInput(Typed("Laptop only".into())));
                    }
                    F::RenameEmpty => {
                        let _ = self.update(Message::RenameInput(Typed(String::new())));
                    }
                    F::RenameRefused => {
                        let _ = self.update(Message::RenameInput(Typed("Office".into())));
                        let _ = self.update(Message::RenameSubmit);
                        let _ = self.update(Message::Renamed(Err(Failure::refused("no such profile"))));
                    }
                    _ => {}
                }
            }
            F::PolicyDraft => {
                let _ = self.update(Message::PolicyChosen("mirror".into()));
            }
            F::NotAnswering => {
                let _ = self.update(Message::Loaded(self.load_gen, Err(Failure::not_answering("listing display profiles timed out"))));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod call_bounds {
    use super::*;

    /// zbus has no reply timeout on a generated proxy method, so a daemon
    /// that accepts the call and never answers used to leave the screen on
    /// "Applying…" with nothing to click. The bound is what turns that into
    /// an error the user can read.
    #[tokio::test(start_paused = true)]
    async fn a_daemon_that_never_answers_becomes_an_error_not_a_wait() {
        let never = std::future::pending::<zbus::Result<()>>();
        let result = bounded("applying the layout", APPLY_TIMEOUT, never).await;
        let message = result.expect_err("a call that never returns must not resolve to Ok").to_string();
        assert!(message.contains("applying the layout"), "{message}");
        assert!(message.contains("isn't answering"), "{message}");
    }

    /// The bound must not truncate work that was going to succeed. displayd
    /// gives the compositor three attempts at 3s to test plus 3s to apply,
    /// so 18s is legitimate; anything at or under that has to survive.
    #[tokio::test(start_paused = true)]
    async fn an_apply_that_takes_the_daemons_full_18_seconds_still_succeeds() {
        let slow = async {
            tokio::time::sleep(Duration::from_secs(18)).await;
            Ok(7u32)
        };
        assert_eq!(bounded("applying the layout", APPLY_TIMEOUT, slow).await, Ok(7));
    }

    /// A query is not an apply and must not inherit its patience: a wedged
    /// read should report back quickly rather than making the screen look
    /// frozen for half a minute.
    #[tokio::test(start_paused = true)]
    async fn a_query_gives_up_far_sooner_than_an_apply() {
        assert!(CALL_TIMEOUT < APPLY_TIMEOUT);
        let never = std::future::pending::<zbus::Result<()>>();
        assert!(bounded("listing display profiles", CALL_TIMEOUT, never).await.is_err());
    }
}
#[cfg(test)]
mod tests {
    use super::*;


    /// A verbatim `GetProfile` payload, captured from the daemon running
    /// against its mock backend. Kept literal so a rename on the daemon side
    /// (`heads` vs the serialized `head`, say) fails here instead of
    /// silently producing an editor with no monitors in it.
    const GET_PROFILE_JSON: &str = r#"{
        "id": "eb0c69588ccaf30b4715a073d1d7776b6291232267e08088fa6ccb0e5d81119f",
        "name": "1 display incl. BOE 0x0BC9",
        "last_used": "2026-08-06T01:04:31Z",
        "extra_output_policy": "extend_right",
        "head_swaps": [],
        "head": [{
            "make": "BOE", "model": "0x0BC9", "serial": "",
            "connector_hint": "MOCK-1",
            "x": 0, "y": 0, "width": 1920, "height": 1080,
            "refresh_mhz": 60000, "scale": 1.0,
            "transform": "Normal", "enabled": true
        }]
    }"#;

    fn detail() -> ProfileDetail {
        serde_json::from_str(GET_PROFILE_JSON).expect("GetProfile payload must decode")
    }

    /// A profile with the given heads: connector, model, switched on.
    fn profile(id: &str, heads: &[(&str, &str, bool)]) -> ProfileDetail {
        let head = |(connector, model, on): &(&str, &str, bool)| {
            serde_json::json!({
                "make": "Maker", "model": model, "serial": "0", "connector_hint": connector,
                "x": 0, "y": 0, "width": 1920, "height": 1080, "refresh_mhz": 60000,
                "scale": 1.0, "transform": "Normal", "enabled": on,
            })
        };
        serde_json::from_value(serde_json::json!({
            "id": id, "name": id, "extra_output_policy": "extend_right", "head_swaps": [],
            "head": heads.iter().map(head).collect::<Vec<_>>(),
        }))
        .expect("a profile")
    }

    /// What Home says about the screens is what is switched on in the
    /// layout that is current — not every monitor the profile lists, not a
    /// profile opened for editing, and not the last layout once another is.
    #[test]
    fn home_counts_only_screens_that_are_on_and_only_of_the_current_layout() {
        use crate::states::{displays_phrase, Reading};
        let phrase = |m: &DisplaysModule| match m.reading() {
            Reading::Ready(screens) => displays_phrase(&screens),
            _ => None,
        };
        // The daemon's answer to the request just made.
        let answer = |m: &mut DisplaysModule, id: &str, heads: &[(&str, &str, bool)]| {
            let _ = m.update(Message::CurrentLayoutRead(m.current_gen, id.into(), Ok(profile(id, heads))));
        };
        crate::modules::with_temp_env(|_dir| {
            let (mut m, _) = DisplaysModule::new();
            assert_eq!(m.reading(), Reading::Pending, "nothing answered yet");
            m.service = Service::Running;
            m.current_profile_id = Some("clamshell".into());
            let _ = m.read_current_layout(false);
            assert_eq!(m.current_fetching.as_deref(), Some("clamshell"), "the module asks for the current layout");
            // The lid is closed: the built-in panel is off and one monitor on.
            answer(&mut m, "clamshell", &[("eDP-1", "Built-in", false), ("DP-2", "Dell U2723QE", true)]);
            assert_eq!(phrase(&m).as_deref(), Some("Dell U2723QE"), "a switched-off screen is not counted");

            // Edit on another saved profile replaces the editor, and not
            // what is on the desk: the snapshot is not written by it.
            let _ = m.update(Message::LayoutLoaded(m.editor_gen, Ok(profile(
                "desk",
                &[("eDP-1", "Built-in", true), ("DP-2", "A", true), ("DP-3", "B", true)],
            ))));
            assert_eq!(phrase(&m).as_deref(), Some("Dell U2723QE"));
        });
    }

    /// A dock or a hotplug changes the current layout under a running
    /// window: the signal that says so makes the module ask for the new
    /// one, and Home says what that one holds — not the layout before, and
    /// not an answer for a layout that has since stopped being current.
    #[test]
    fn a_new_current_layout_is_read_and_a_late_answer_for_an_old_one_is_dropped() {
        use crate::states::{displays_phrase, Reading};
        let phrase = |m: &DisplaysModule| match m.reading() {
            Reading::Ready(screens) => displays_phrase(&screens),
            _ => None,
        };
        let applied = |id: &str| {
            Message::SignalReceived(SignalKind::ProfileApplied { id: id.into(), tier: "exact".into() })
        };
        crate::modules::with_temp_env(|_dir| {
            let (mut m, _) = DisplaysModule::new();
            m.service = Service::Running;
            m.current_profile_id = Some("desk".into());
            let _ = m.read_current_layout(false);
            let _ = m.update(Message::CurrentLayoutRead(
                m.current_gen,
                "desk".into(),
                Ok(profile("desk", &[("eDP-1", "Built-in", true)])),
            ));
            assert_eq!(phrase(&m).as_deref(), Some("Built-in screen"));

            // Docked: a signal names another profile.
            let _ = m.update(applied("docked"));
            assert_eq!(m.current_profile_id.as_deref(), Some("docked"));
            assert_eq!(m.current_fetching.as_deref(), Some("docked"), "the module asks for the layout that became current");
            assert_eq!(phrase(&m), None, "nothing, not the desk it left, while that is read");
            let asked_for_docked = m.current_gen;

            // An answer for the layout it left arrives late: dropped.
            let _ = m.update(Message::CurrentLayoutRead(
                asked_for_docked - 1,
                "desk".into(),
                Ok(profile("desk", &[("eDP-1", "Built-in", true)])),
            ));
            assert_eq!(phrase(&m), None);

            let _ = m.update(Message::CurrentLayoutRead(
                asked_for_docked,
                "docked".into(),
                Ok(profile("docked", &[("eDP-1", "Built-in", false), ("DP-2", "Dell U2723QE", true), ("DP-3", "B", true)])),
            ));
            assert_eq!(phrase(&m).as_deref(), Some("2 screens"));

            // Undocked again; before the answer comes, the layout changes
            // once more: the first answer is for a layout no longer current.
            let _ = m.update(applied("desk"));
            let first = m.current_gen;
            let _ = m.update(applied("lid-closed"));
            let _ = m.update(Message::CurrentLayoutRead(
                first,
                "desk".into(),
                Ok(profile("desk", &[("eDP-1", "Built-in", true)])),
            ));
            assert_eq!(phrase(&m), None, "the answer for 'desk' is not for what is current");

            // A read that failed says nothing: not the layout before.
            let _ = m.update(Message::CurrentLayoutRead(m.current_gen, "lid-closed".into(), Err("timed out".into())));
            assert_eq!(m.reading(), Reading::Silent);
            // And the next read that works says it again.
            let _ = m.update(applied("desk"));
            let _ = m.update(Message::CurrentLayoutRead(
                m.current_gen,
                "desk".into(),
                Ok(profile("desk", &[("eDP-1", "Built-in", true)])),
            ));
            assert_eq!(phrase(&m).as_deref(), Some("Built-in screen"));

            // The same layout applied again after edits holds different
            // monitors: it is read again, and the answer to the earlier
            // request — same id, older request — is dropped.
            let before = m.current_gen;
            let _ = m.update(applied("desk"));
            assert!(m.current_gen > before, "re-applied: asked again");
            assert_eq!(phrase(&m), None);
            let _ = m.update(Message::CurrentLayoutRead(
                before,
                "desk".into(),
                Ok(profile("desk", &[("eDP-1", "Built-in", true), ("DP-2", "Old", true)])),
            ));
            assert_eq!(phrase(&m), None, "an answer to an earlier request is not what was just asked");
            let _ = m.update(Message::CurrentLayoutRead(
                m.current_gen,
                "desk".into(),
                Ok(profile("desk", &[("eDP-1", "Built-in", false), ("DP-2", "Dell U2723QE", true)])),
            ));
            assert_eq!(phrase(&m).as_deref(), Some("Dell U2723QE"));
        });
    }

    /// Two reads of the same layout, the newer answered first: the older
    /// one arriving late must not replace what the newer said. Same id, so
    /// only the generation tells them apart.
    #[test]
    fn an_older_read_of_the_same_layout_that_arrives_after_a_newer_one_is_dropped() {
        use crate::states::{displays_phrase, Reading};
        let phrase = |m: &DisplaysModule| match m.reading() {
            Reading::Ready(screens) => displays_phrase(&screens),
            _ => None,
        };
        crate::modules::with_temp_env(|_dir| {
            let (mut m, _) = DisplaysModule::new();
            m.service = Service::Running;
            m.current_profile_id = Some("desk".into());
            let _ = m.read_current_layout(false);
            let older = m.current_gen;
            // Applied again after edits: the same id, asked for again.
            let _ = m.read_current_layout(true);
            let newer = m.current_gen;
            assert!(newer > older);
            let _ = m.update(Message::CurrentLayoutRead(
                newer,
                "desk".into(),
                Ok(profile("desk", &[("eDP-1", "Built-in", false), ("DP-2", "Dell U2723QE", true)])),
            ));
            assert_eq!(phrase(&m).as_deref(), Some("Dell U2723QE"));
            // The slower, older request answers now.
            let _ = m.update(Message::CurrentLayoutRead(
                older,
                "desk".into(),
                Ok(profile("desk", &[("eDP-1", "Built-in", true)])),
            ));
            assert_eq!(phrase(&m).as_deref(), Some("Dell U2723QE"), "the older answer is dropped");
            let _ = m.update(Message::CurrentLayoutRead(older, "desk".into(), Err("timed out".into())));
            assert_eq!(phrase(&m).as_deref(), Some("Dell U2723QE"), "nor does a failure of the older one blank it");
        });
    }

    #[test]
    fn decodes_a_real_get_profile_payload() {
        let p = detail();
        assert_eq!(p.name, "1 display incl. BOE 0x0BC9");
        assert_eq!(p.extra_output_policy, "extend_right");
        assert_eq!(p.heads.len(), 1, "the daemon serializes heads as \"head\"");
        assert_eq!(p.heads[0].connector_hint, "MOCK-1");
        assert_eq!(p.heads[0].refresh_mhz, 60000);
    }

    fn head(connector: &str, make: &str, model: &str) -> HeadDetail {
        let mut h = detail().heads.remove(0);
        h.connector_hint = connector.to_string();
        h.make = make.to_string();
        h.model = model.to_string();
        h
    }





    #[test]
    fn canvas_geometry_is_logical_so_scaled_panels_draw_at_their_real_size() {
        // The real pair that exposed this: a heavily-scaled 2560x1600 laptop
        // panel next to an unscaled 2560x1440 external. In pixels they look
        // near-identical in width, with the laptop *taller*; in layout space
        // the external is much the larger of the two, which is what every
        // other display arranger draws.
        let mut laptop = head("eDP-2", "BOE", "0x0BC9");
        laptop.width = 2560;
        laptop.height = 1600;
        // 5/3 as it arrives over wl_fixed. The compositor lays this panel
        // out as 1536x960; the drawn size must not come out under that, or
        // a monitor snapped to its edge lands inside it.
        laptop.scale = 1.66796875;
        let (lw, lh) = laptop.logical_size();
        assert!(
            (1536..=1539).contains(&lw),
            "width {lw} should cover the compositor's 1536 without overshooting"
        );
        assert!((960..=963).contains(&lh), "height {lh} should cover 960");

        let mut external = head("DP-3", "GWD", "ARZOPA");
        external.width = 2560;
        external.height = 1440;
        external.scale = 1.0;
        assert_eq!(external.logical_size(), (2560, 1440));

        let (lw, _) = laptop.logical_size();
        let (ew, _) = external.logical_size();
        assert!(ew > lw, "the external covers more layout space than the panel");
    }

    #[test]
    fn canvas_geometry_swaps_axes_for_a_quarter_turn() {
        let mut portrait = head("DP-4", "DELL", "U2720Q");
        portrait.width = 2560;
        portrait.height = 1440;
        portrait.scale = 1.0;
        portrait.transform = "Rotate90".to_string();
        assert_eq!(portrait.logical_size(), (1440, 2560));
    }

    #[test]
    fn canvas_geometry_survives_a_zero_scale() {
        let mut h = head("DP-4", "DELL", "U2720Q");
        h.width = 1920;
        h.height = 1080;
        h.scale = 0.0;
        assert_eq!(h.logical_size(), (1920, 1080));
    }




    #[test]
    fn refresh_rates_render_without_losing_fractional_values() {
        // 59.94Hz is a real mode; rounding it to 60 would offer the user a
        // rate their monitor doesn't have.
        assert_eq!(RefreshOption { mhz: 165000 }.to_string(), "165 Hz");
        assert_eq!(RefreshOption { mhz: 59940 }.to_string(), "59.94 Hz");
    }

    /// Every entry in the dropdown has to be one the panel can take, or
    /// picking it hands the compositor something it will swap out.
    #[test]
    fn the_scale_dropdown_only_offers_achievable_scales() {
        let (options, _) = scale_choices(2560, 1600, "100");
        assert!(!options.is_empty());
        for c in &options {
            let s = c.percent / 100.0;
            assert!(
                (nearest_valid_scale(2560, 1600, s) - s).abs() < 1e-9,
                "{}% isn't achievable on a 2560x1600 panel",
                c.percent
            );
        }
    }

    /// 150% doesn't exist on this panel — 180 doesn't divide 38400 — so the
    /// preset has to show up as the 160% it will really be.
    #[test]
    fn a_preset_the_panel_cannot_take_is_offered_as_the_one_it_becomes() {
        let (options, _) = scale_choices(2560, 1600, "100");
        assert!(
            options.iter().any(|c| (c.percent - 160.0).abs() < 0.5),
            "expected a 160% entry, got {:?}",
            options.iter().map(|c| c.percent).collect::<Vec<_>>()
        );
        assert!(
            !options.iter().any(|c| (c.percent - 150.0).abs() < 0.5),
            "150% is not achievable here and must not be offered"
        );
    }

    /// A profile written before the 120ths rule was understood holds
    /// 150.23%. It must come back as the 160% the compositor will actually
    /// run, not as a selectable 150%.
    #[test]
    fn a_stored_scale_the_panel_cannot_take_is_shown_as_what_will_run() {
        let (options, current) = scale_choices(2560, 1600, "150.2347");
        let current = current.expect("a parseable field should select something");
        assert!((current - 160.0).abs() < 0.5, "selected {current}%, expected 160%");
        assert_eq!(
            options.iter().filter(|c| (c.percent - current).abs() < 0.5).count(),
            1,
            "the selected value must appear exactly once"
        );
    }

    /// Presets collapsing onto the same achievable scale must not produce
    /// two identical-looking rows.
    #[test]
    fn snapped_presets_are_not_offered_twice() {
        let (options, _) = scale_choices(2560, 1600, "100");
        let mut labels: Vec<String> = options.iter().map(|c| c.to_string()).collect();
        labels.sort();
        let before = labels.len();
        labels.dedup();
        assert_eq!(before, labels.len(), "duplicate entries: {labels:?}");
    }

    #[test]
    fn a_mid_edit_scale_field_selects_nothing_rather_than_panicking() {
        let (options, current) = scale_choices(2560, 1600, "");
        assert!(current.is_none());
        assert!(!options.is_empty(), "the steps are still offered");
    }

    #[test]
    fn resolutions_mark_the_preferred_mode() {
        let r = ResolutionOption { width: 2560, height: 1600, preferred: true };
        assert_eq!(r.to_string(), "2560 × 1600 (recommended)");
        let plain = ResolutionOption { width: 1920, height: 1080, preferred: false };
        assert_eq!(plain.to_string(), "1920 × 1080");
    }

    #[test]
    fn editor_seeds_its_fields_from_the_first_head() {
        let editor = LayoutEditor::new(detail());
        assert_eq!(editor.selected.as_deref(), Some("MOCK-1"));
        assert_eq!(editor.field_width, "1920");
        // mHz is shown as Hz, and scale as a percentage.
        assert_eq!(editor.field_refresh, "60");
        assert_eq!(editor.field_scale.trim().parse::<f64>().unwrap(), 100.0);
    }

    /// Seeding the scale field used to round it to a whole percent, so
    /// touching an unrelated field wrote a scale the panel can't take back
    /// onto the head — and the compositor would silently run something else.
    #[test]
    fn editing_another_field_leaves_an_off_round_scale_achievable() {
        let mut editor = LayoutEditor::new(detail());
        let head = &mut editor.profile.heads[0];
        head.width = 2560;
        head.height = 1600;
        // What 175% actually becomes on this panel: 5/3, an unroundable
        // 166.67%.
        head.scale = nearest_valid_scale(2560, 1600, 1.75);
        let expected = head.scale;
        let (x, y, w, h, r, s, t) = fields_from_head(&editor.profile.heads[0].clone());
        editor.field_x = x;
        editor.field_y = y;
        editor.field_width = w;
        editor.field_height = h;
        editor.field_refresh = r;
        editor.field_scale = s;
        editor.field_transform = t;

        // Nudge the position, as dragging on the canvas does.
        editor.field_x = "10".to_string();
        commit_selected_head(&mut editor);

        let got = editor.profile.heads[0].scale;
        assert!(
            (got - expected).abs() < 1e-6,
            "committed {got}, which the compositor would replace with {expected}"
        );
        assert!(
            (2560.0 / got).fract().abs() < 1e-9,
            "{got} doesn't divide 2560 cleanly"
        );
    }

    #[test]
    fn a_mid_edit_field_leaves_the_head_untouched() {
        let mut editor = LayoutEditor::new(detail());
        // "-" is what you have after typing the first character of "-100".
        editor.field_x = "-".to_string();
        commit_selected_head(&mut editor);
        assert_eq!(editor.profile.heads[0].x, 0, "a half-typed value must not commit");
    }

    #[test]
    fn zero_or_negative_dimensions_are_rejected() {
        let mut editor = LayoutEditor::new(detail());
        editor.field_width = "0".to_string();
        commit_selected_head(&mut editor);
        assert_eq!(
            editor.profile.heads[0].width, 1920,
            "a zero width would be applied to a real monitor"
        );

        editor.field_width = "1920".to_string();
        editor.field_scale = "0".to_string();
        commit_selected_head(&mut editor);
        assert_eq!(editor.profile.heads[0].scale, 1.0);
    }

    #[test]
    fn valid_fields_commit_with_unit_conversion() {
        let mut editor = LayoutEditor::new(detail());
        editor.field_x = "-1920".to_string();
        editor.field_refresh = "144".to_string();
        editor.field_scale = "150".to_string();
        commit_selected_head(&mut editor);

        let head = &editor.profile.heads[0];
        assert_eq!(head.x, -1920, "negative positions are valid — monitor to the left");
        assert_eq!(head.refresh_mhz, 144000);
        assert_eq!(head.scale, 1.5);
    }

    fn live(connector: &str, description: &str) -> LiveHead {
        LiveHead { connector: connector.to_string(), description: description.to_string() }
    }

    fn imported(selector: &str, mode: Option<&str>, position: Option<&str>) -> ImportedMonitor {
        ImportedMonitor {
            selector: selector.to_string(),
            disabled: false,
            mode: mode.map(str::to_string),
            position: position.map(str::to_string),
            scale: Some("1.6".to_string()),
            target: None,
            checked: false,
        }
    }

    /// Hyprland accepts either form, so both have to resolve — against what
    /// is really connected, never against a guess.
    #[test]
    fn a_selector_resolves_by_description_or_connector() {
        let heads = vec![live("eDP-2", "BOE 0x0BC9"), live("DP-3", "GWD ARZOPA")];

        let by_desc = imported("desc:BOE 0x0BC9", None, None);
        assert_eq!(by_desc.resolve(&heads).as_deref(), Some("eDP-2"));

        let by_connector = imported("DP-3", None, None);
        assert_eq!(by_connector.resolve(&heads).as_deref(), Some("DP-3"));
    }

    /// A rule for a display that isn't plugged in must resolve to nothing.
    /// This is the whole reason import is limited: without the panel
    /// present there is no make/model/serial to key a profile on.
    #[test]
    fn a_selector_for_a_disconnected_display_resolves_to_nothing() {
        let heads = vec![live("eDP-2", "BOE 0x0BC9")];
        assert_eq!(imported("desc:DELL U2720Q", None, None).resolve(&heads), None);
        assert_eq!(imported("HDMI-A-1", None, None).resolve(&heads), None);
        // ...and with nothing connected at all, nothing is importable.
        assert_eq!(imported("desc:BOE 0x0BC9", None, None).resolve(&[]), None);
    }

    #[test]
    fn a_full_rule_yields_geometry() {
        let m = imported("desc:BOE 0x0BC9", Some("2560x1600@165.00"), Some("0x0"));
        let g = m.geometry().expect("a complete rule is importable");
        assert_eq!((g.width, g.height), (2560, 1600));
        assert_eq!(g.refresh_mhz, 165000, "Hz are stored as millihertz");
        assert_eq!((g.x, g.y), (0, 0));
        assert_eq!(g.scale, 1.6);
    }

    /// `preferred`/`auto` are Hyprland deciding for itself. There are no
    /// numbers to import, and inventing them would move someone's display.
    #[test]
    fn a_rule_that_defers_to_hyprland_has_nothing_to_import() {
        assert!(imported("eDP-2", Some("preferred"), Some("0x0")).geometry().is_none());
        assert!(imported("eDP-2", Some("2560x1600@165.00"), Some("auto")).geometry().is_none());
        assert!(imported("eDP-2", None, Some("0x0")).geometry().is_none());
    }

    /// A negative position is ordinary — a monitor to the left of the origin.
    #[test]
    fn negative_positions_parse() {
        let m = imported("eDP-2", Some("1920x1080@60.00"), Some("-1920x0"));
        let g = m.geometry().unwrap();
        assert_eq!((g.x, g.y), (-1920, 0));
    }

    /// Scale is the one field with a safe default: Hyprland's own is 1.
    #[test]
    fn a_missing_scale_defaults_to_one() {
        let mut m = imported("eDP-2", Some("1920x1080@60.00"), Some("0x0"));
        m.scale = None;
        assert_eq!(m.geometry().unwrap().scale, 1.0);
    }

    /// The other half of the `GetProfile` contract.
    ///
    /// [`ProfileDetail`] and [`HeadDetail`] are hand-written mirrors of
    /// `hyprforge_displayd::profile::Profile` and `HeadRecord`, because
    /// depending on the daemon crate would pull Wayland into this GUI's
    /// build. Two declarations of one wire format, in two crates, with
    /// nothing between them that the compiler can see.
    ///
    /// So the daemon has a test asserting it still *sends* these names —
    /// `get_profile_names_every_field_the_displays_screen_reads` in
    /// `hyprforge-displayd/src/dbus.rs` — and this one asserts we can
    /// still *read* them. The JSON below is what that daemon-side test
    /// builds. Renaming a field on either side fails exactly one of the
    /// two, which is how you find out which side moved.
    #[test]
    fn a_profile_detail_parses_the_json_the_daemon_actually_sends() {
        let json = r#"{
            "id": "abc123",
            "name": "Desk",
            "last_used": "2026-09-12T10:00:00Z",
            "extra_output_policy": "extend_right",
            "head_swaps": [["DP-1", "DP-2"]],
            "head": [{
                "make": "Dell",
                "model": "U2720Q",
                "serial": "ABC",
                "connector_hint": "DP-1",
                "x": 0,
                "y": 0,
                "width": 3840,
                "height": 2160,
                "refresh_mhz": 59997,
                "scale": 1.5,
                "transform": "Normal",
                "enabled": true
            }]
        }"#;

        let detail: ProfileDetail =
            serde_json::from_str(json).expect("GetProfile's JSON parses into ProfileDetail");

        assert_eq!(detail.id, "abc123");
        assert_eq!(detail.name, "Desk");
        assert_eq!(detail.extra_output_policy, "extend_right");
        // `head`, not `heads`: the daemon renames the field, and this is
        // the rename actually being exercised rather than assumed.
        assert_eq!(detail.heads.len(), 1);

        let head = &detail.heads[0];
        assert_eq!(head.connector_hint, "DP-1");
        assert_eq!((head.width, head.height), (3840, 2160));
        assert_eq!(head.refresh_mhz, 59997);
        assert_eq!(head.scale, 1.5);
        assert_eq!(head.transform, "Normal");
        assert!(head.enabled);
    }

    /// `last_used` is sent and this screen does not read it. That is
    /// fine — serde ignores unknown fields — but it means the parse
    /// succeeding is not by itself proof the field names line up, which
    /// is why the test above asserts values rather than just `is_ok`.
    #[test]
    fn a_field_the_screen_does_not_use_does_not_break_the_parse() {
        let json = r#"{
            "id": "x", "name": "n", "last_used": "whenever",
            "extra_output_policy": "mirror", "head_swaps": [],
            "head": [], "a_field_added_later": 5
        }"#;
        let detail: ProfileDetail = serde_json::from_str(json).expect("unknown fields are ignored");
        assert_eq!(detail.extra_output_policy, "mirror");
    }

    /// The two fields the `desc:` selector resolution needs out of
    /// `GetCurrentLayout`. Paired with
    /// `get_current_layout_names_the_two_fields_that_resolve_a_monitor_selector`
    /// on the daemon side.
    #[test]
    fn a_live_head_parses_the_layout_json_the_daemon_actually_sends() {
        let json = r#"[{
            "connector": "DP-1",
            "identity": {"make": "Dell", "model": "U2720Q", "serial": "ABC"},
            "description": "Dell U2720Q (DP-1)",
            "modes": [], "current_mode": null,
            "position": [0, 0], "transform": "Normal",
            "scale": 1.0, "enabled": true
        }]"#;
        let live: Vec<LiveHead> =
            serde_json::from_str(json).expect("GetCurrentLayout's JSON parses into LiveHead");
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].connector, "DP-1");
        assert_eq!(live[0].description, "Dell U2720Q (DP-1)");
    }

    // --- the pictures' pages, asked what they say --------------------------

    use super::super::user_service::fake::FakeUnits;
    use hyprforge_ui::density::{self, Density};
    use std::sync::atomic::Ordering;

    fn module(fixture: DisplaysFixture) -> DisplaysModule {
        let mut m = DisplaysModule::fresh(Arc::new(FakeUnits::new(None, Ok(()))), HyprConfig::Lua(std::path::PathBuf::new()), None);
        m.render_fixture(fixture);
        m
    }

    fn simulator(element: Element<'_, Message>) -> iced_test::Simulator<'_, Message> {
        density::init(Density::Comfortable);
        iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1100.0, 2400.0), element)
    }

    fn page(m: &DisplaysModule, names: bool) -> Element<'_, Message> {
        m.displays_page(FontScale::default(), names, false, Instant::now())
    }

    fn layouts(m: &DisplaysModule, names: bool) -> Element<'_, Message> {
        m.saved_layouts_page(FontScale::default(), names, Instant::now())
    }

    fn says(element: Element<'_, Message>, text: &str) -> bool {
        simulator(element).find(text).is_ok()
    }

    fn pressing(element: Element<'_, Message>, text: &str) -> Vec<Message> {
        let mut sim = simulator(element);
        sim.click(text).unwrap_or_else(|_| panic!("a row or button saying {text:?}"));
        sim.into_messages().collect()
    }

    fn card_says(m: &DisplaysModule, text: &str) -> bool {
        let scale = FontScale::default();
        says(m.dialog(scale, false).expect("the dialog is open").card.view(1100.0, scale), text)
    }

    fn can_press_save(m: &DisplaysModule) -> bool {
        m.dialog(FontScale::default(), false).expect("the dialog is open").card.confirm_message().is_some()
    }

    /// Whether `task` has anything for the runtime to do. **Never run**: what
    /// a Displays task does is ask displayd, and no test does that.
    fn does_something(task: Task<Message>) -> bool {
        task.units() > 0
    }

    fn named(connector: &str, make: &str, model: &str) -> HeadDetail {
        let mut h = detail().heads.remove(0);
        h.connector_hint = connector.to_string();
        h.make = make.to_string();
        h.model = model.to_string();
        h
    }

    // --- how a screen is named ---------------------------------------------

    #[test]
    fn a_screen_is_named_by_its_model_and_the_laptop_panel_is_the_built_in_screen_everywhere() {
        let heads = vec![named("DP-1", "Dell Inc.", "Dell U2723QE"), named("eDP-1", "BOE", "0x0BC9")];
        assert_eq!(screen_name(&heads[0], &heads), "Dell U2723QE", "the model, not the make and model");
        assert_eq!(screen_name(&heads[1], &heads), "Built-in screen", "whatever its EDID says");
        for connector in ["LVDS-1", "DSI-1", "eDP-2"] {
            let panel = vec![named(connector, "", "")];
            assert_eq!(screen_name(&panel[0], &panel), "Built-in screen", "{connector}");
        }
        // The make when there is no model; "Screen N" when it says nothing.
        let make_only = vec![named("DP-1", "Maker", "")];
        assert_eq!(screen_name(&make_only[0], &make_only), "Maker");
        let nameless = vec![named("HDMI-A-1", "", ""), named("DP-4", "", "")];
        assert_eq!(screen_name(&nameless[1], &nameless), "Screen 1", "counted in connector order");
        assert_eq!(screen_name(&nameless[0], &nameless), "Screen 2");

        // "everywhere": Home says the same two words for the same panel.
        let home = crate::states::displays_phrase(&[crate::states::Monitor { connector: "eDP-1".into(), model: "0x0BC9".into() }]);
        assert_eq!(home.as_deref(), Some(screen_name(&heads[1], &heads).as_str()));
    }

    #[test]
    fn two_identical_screens_are_numbered_and_never_named_by_their_socket() {
        // Listed the other way round: the connector decides which is which.
        let heads = vec![named("DP-2", "Dell Inc.", "Dell U2723QE"), named("DP-1", "Dell Inc.", "Dell U2723QE")];
        assert_eq!(screen_name(&heads[1], &heads), "Dell U2723QE 1");
        assert_eq!(screen_name(&heads[0], &heads), "Dell U2723QE 2");
        let m = module(DisplaysFixture::Identical);
        assert!(!says(page(&m, false), "DP-1") && !says(page(&m, false), "DP-2"), "no socket without config names");
        assert!(says(page(&m, true), "DP-1"), "with them, the selected one's");
        // Three of a kind are numbered the same way, and an unlike one is left alone.
        let mixed = vec![named("DP-3", "A", "Same"), named("DP-1", "A", "Same"), named("DP-2", "A", "Same"), named("HDMI-A-1", "B", "Other")];
        let said: Vec<String> = mixed.iter().map(|h| screen_name(h, &mixed)).collect();
        assert_eq!(said, ["Same 3", "Same 1", "Same 2", "Other"]);
    }

    #[test]
    fn the_connector_appears_only_while_config_names_are_shown() {
        let m = module(DisplaysFixture::TwoScreens);
        assert!(!says(page(&m, false), "DP-1"));
        assert!(says(page(&m, true), "DP-1"), "the selected screen's connector, on the dim line");
        let one = module(DisplaysFixture::OneScreen);
        assert!(!says(page(&one, false), "eDP-1"));
        assert!(says(page(&one, true), "eDP-1"), "a lone screen has no Screen row, so its Scale row carries it");
        // And the fingerprint and the files, nowhere else.
        let competing = module(DisplaysFixture::ConfigAlsoSets);
        assert!(!says(page(&competing, false), "hyprland.lua") && !says(page(&competing, false), "fingerprint 0000000000000000"));
        assert!(says(page(&competing, true), "hyprland.lua"));
        assert!(says(page(&competing, true), "fingerprint 0000000000000000"));
    }

    // --- the rows ----------------------------------------------------------

    #[test]
    fn one_screen_shows_scale_resolution_refresh_and_orientation_and_no_arrangement() {
        let m = module(DisplaysFixture::OneScreen);
        for label in ["Scale", "Resolution", "Refresh rate", "Orientation"] {
            assert!(says(page(&m, false), label), "{label}");
        }
        assert!(!m.editor.as_ref().unwrap().shows_arrangement(), "nothing to arrange with one screen");
        assert!(!says(page(&m, false), "Screen"), "and nothing to pick between");
        assert!(!says(page(&m, false), "Use this screen"), "that is D3's, and waits for displayd's SetHeadEnabled");
    }

    #[test]
    fn two_screens_add_the_arrangement_and_the_screen_picker() {
        let m = module(DisplaysFixture::TwoScreens);
        assert!(m.editor.as_ref().unwrap().shows_arrangement());
        assert!(says(page(&m, false), "Screen"));
        for label in ["Scale", "Resolution", "Refresh rate", "Orientation"] {
            assert!(says(page(&m, false), label), "{label}");
        }
    }

    #[test]
    fn scale_is_offered_as_the_percentages_hyprland_takes_and_a_stored_value_off_the_list_is_shown_as_itself() {
        // 2560 × 1600: 150% is not a scale it can take, so 160% is what is offered.
        let (options, _) = scale_choices(2560, 1600, "100");
        let words: Vec<String> = options.iter().map(ToString::to_string).collect();
        assert!(words.contains(&"160%".to_string()) && !words.contains(&"150%".to_string()), "{words:?}");
        // No "(recommended)" on any: the design says percentages and nothing else.
        assert!(words.iter().all(|w| w.ends_with('%') && !w.contains('(')), "{words:?}");
        // A stored 5/3 is a percentage of its own, to two places.
        let (options, current) = scale_choices(2560, 1600, &format!("{:.4}", 500.0 / 3.0));
        let current = current.expect("a stored scale is read");
        assert_eq!(ScaleChoice { percent: current }.to_string(), "166.67%");
        assert!(options.iter().any(|c| c.to_string() == "166.67%"), "listed, so it can be seen and kept");
        // Dell at 100%: whole percentages are written whole.
        assert_eq!(ScaleChoice { percent: 100.0 }.to_string(), "100%");
        assert_eq!(ScaleChoice { percent: 125.0000001 }.to_string(), "125%");
    }

    #[test]
    fn refresh_rate_is_a_dropdown_fastest_first_with_only_the_chosen_resolutions_rates() {
        let m = module(DisplaysFixture::TwoScreens);
        let options = mode_options(m.editor.as_ref().unwrap());
        let hz: Vec<String> = options.refresh_rates.iter().map(ToString::to_string).collect();
        // The Dell at 3840 × 2160 has 60 and 30; its 2560 × 1440 and 1920 × 1080 modes are not offered here.
        assert_eq!(hz, ["60 Hz", "30 Hz"]);
        let res: Vec<String> = options.resolutions.iter().map(ToString::to_string).collect();
        assert_eq!(res, ["3840 × 2160 (recommended)", "2560 × 1440", "1920 × 1080"], "largest first, the preferred mode marked");
        // Choosing another resolution changes the rates it offers — and never raises anything not asked for.
        let mut m = m;
        let _ = m.update(Message::ResolutionSelected(ResolutionOption { width: 1920, height: 1080, preferred: false }));
        let hz: Vec<String> = mode_options(m.editor.as_ref().unwrap()).refresh_rates.iter().map(ToString::to_string).collect();
        assert_eq!(hz, ["60 Hz"]);
        // Always a dropdown: with four rates and with one, the row has the same control.
        assert!(says(page(&m, false), "Refresh rate"));
    }

    #[test]
    fn orientation_reads_in_words_and_a_mirrored_one_set_elsewhere_is_shown_not_offered() {
        assert_eq!(orientation_options("Normal"), ["Landscape", "Portrait", "Landscape, upside down", "Portrait, upside down"]);
        // A mirrored one is a hand-written config's: offered only while it is what is stored.
        let kept = orientation_options("Flipped");
        assert_eq!(kept.len(), 5);
        assert_eq!(kept.last().map(String::as_str), Some("Landscape, mirrored"));
        assert!(!orientation_options("Rotate90").iter().any(|o| o.contains("mirrored")));
        for (raw, label) in TRANSFORM_RAW.iter().zip(TRANSFORM_LABELS) {
            assert_eq!(transform_to_label(raw), label);
            assert_eq!(label_to_transform(label), *raw, "a label picked maps back to what is written");
        }
        assert!(TRANSFORM_LABELS.iter().all(|l| !l.contains('°') && !l.contains('(')), "no degrees, no parentheses");
        // Shown as itself: the box holds the mirrored one while it is what is stored.
        let m = module(DisplaysFixture::Mirrored);
        let editor = m.editor.as_ref().unwrap();
        assert_eq!(editor.field_transform, "Landscape, mirrored");
        assert!(orientation_options(&editor.stored_head("eDP-1").unwrap().transform).contains(&editor.field_transform));
    }

    #[test]
    fn swapping_is_offered_only_for_two_screens_of_one_name_and_waits_for_apply() {
        let mixed = module(DisplaysFixture::Identical);
        assert!(says(page(&mixed, false), MIXED_UP) && says(page(&mixed, false), "Swap them"));
        for fixture in [DisplaysFixture::TwoScreens, DisplaysFixture::OneScreen] {
            assert!(!says(page(&module(fixture), false), MIXED_UP), "{fixture:?}");
        }
        let mut m = mixed;
        assert!(m.pending().is_none());
        // Pressing sends the shell's message, and the message calls nobody.
        assert!(matches!(pressing(page(&m, false), "Swap them").as_slice(), [Message::SwapThem]));
        assert!(!does_something(m.update(Message::SwapThem)), "no displayd call until Apply");
        assert!(m.pending().is_some(), "it is the layout's draft");
        let editor = m.editor.as_ref().unwrap();
        let plan = apply_plan(&editor.profile, &editor.stored, true);
        assert!(matches!(plan.first(), Some(Call::SwapHeads { a, b, .. }) if a == "DP-1" && b == "DP-2"), "{plan:?}");
        // And again: there and back leaves nothing waiting.
        let _ = m.update(Message::SwapThem);
        assert!(m.pending().is_none() && !m.editor.as_ref().unwrap().is_dirty());
    }

    #[test]
    fn the_extra_screen_choice_waits_for_apply_with_the_layout() {
        let mut m = module(DisplaysFixture::SavedLayouts);
        assert!(says(layouts(&m, false), ANOTHER_SCREEN));
        assert_eq!(policy_label(&m.editor.as_ref().unwrap().profile.extra_output_policy), "Put it beside the others");
        assert!(!does_something(m.update(Message::PolicyChosen("mirror".into()))), "nothing is sent");
        assert!(m.pending().is_some() && m.saved_layouts_has_changes(), "one bar, and the dot on the link to this page");
        let editor = m.editor.as_ref().unwrap();
        assert!(matches!(apply_plan(&editor.profile, &editor.stored, true).first(), Some(Call::SetPolicy { policy, .. }) if policy == "mirror"));
        let _ = m.update(Message::PolicyChosen("extend_right".into()));
        assert!(m.pending().is_none(), "back to what is stored");
        // The three words, and a hand-written policy shown as itself.
        assert_eq!(policy_label("mirror"), "Show the same picture");
        assert_eq!(policy_label("disable"), "Leave it off");
        assert_eq!(policy_label("wibble"), "wibble");
    }

    #[test]
    fn there_and_back_leaves_nothing_waiting() {
        let mut m = module(DisplaysFixture::TwoScreens);
        assert!(m.pending().is_none());
        // A dropdown returned to its stored value.
        let _ = m.update(Message::FieldScale("150.0000".into()));
        assert!(m.pending().is_some());
        let _ = m.update(Message::FieldScale("100.0000".into()));
        assert!(m.pending().is_none(), "scale back");
        let _ = m.update(Message::FieldTransform("Portrait".into()));
        assert!(m.pending().is_some());
        let _ = m.update(Message::FieldTransform("Landscape".into()));
        assert!(m.pending().is_none(), "orientation back");
        // A screen dragged away and back.
        let _ = m.update(Message::HeadDragMoved("eDP-1".into(), 100, 100));
        assert!(m.pending().is_some());
        let _ = m.update(Message::HeadDragMoved("eDP-1".into(), 3840, 1160));
        assert!(m.pending().is_none(), "dragged back");
        // And what Discard does.
        let _ = m.update(Message::FieldScale("150.0000".into()));
        let _ = m.update(Message::DiscardEdits);
        assert!(m.pending().is_none());
    }

    #[test]
    fn nothing_is_sent_to_displayd_until_apply() {
        let mut m = module(DisplaysFixture::TwoScreens);
        let edits = [
            Message::FieldScale("150.0000".into()),
            Message::FieldTransform("Portrait".into()),
            Message::HeadDragMoved("eDP-1".into(), 10, 10),
            Message::ResolutionSelected(ResolutionOption { width: 1920, height: 1080, preferred: false }),
            Message::RefreshSelected(RefreshOption { mhz: 60000 }),
            Message::FieldRefresh("30".into()),
            Message::FieldWidth("1920".into()),
            Message::FieldHeight("1080".into()),
            Message::PolicyChosen("disable".into()),
            Message::DiscardEdits,
        ];
        for edit in edits {
            let shown = format!("{edit:?}");
            assert!(!does_something(m.update(edit)), "{shown} sent something");
        }
        // Apply is the one press that does: and a second while it runs does not.
        let _ = m.update(Message::FieldScale("150.0000".into()));
        assert!(does_something(m.update(Message::ApplyEditor)));
        assert!(!does_something(m.update(Message::ApplyEditor)), "a second press waits for the first");
        // One bar for all of it.
        let summary = m.pending().expect("waiting").summary;
        assert_eq!(summary, "1 pending change");
    }

    #[test]
    fn applying_sends_policy_and_swap_before_the_geometry_and_then_asks_for_the_countdown() {
        let stored = fixture_profile("home", "Home desk", vec![
            fixture_head("Dell U2723QE", "DP-1", (0, 0), (3840, 2160), 60000, 1.0),
            fixture_head("Dell U2723QE", "DP-2", (3840, 0), (3840, 2160), 60000, 1.0),
        ]);
        let mut draft = stored.clone();
        draft.extra_output_policy = "mirror".into();
        draft.head_swaps = vec![("DP-2".into(), "DP-1".into())];
        draft.heads[0].scale = 1.5;
        draft.heads[1].x = 2560;
        let plan = apply_plan(&draft, &stored, true);
        let kinds: Vec<&str> = plan
            .iter()
            .map(|c| match c {
                Call::SetPolicy { .. } => "policy",
                Call::SwapHeads { .. } => "swap",
                Call::SetGeometry { .. } => "geometry",
                Call::ApplyReversible { .. } => "apply",
            })
            .collect();
        assert_eq!(kinds, ["policy", "swap", "geometry", "geometry", "apply"], "{plan:?}");
        // Every head's geometry, as this page always sent it.
        assert!(matches!(&plan[2], Call::SetGeometry { head, .. } if head.0 == "DP-1" && head.6 == 1.5));
        assert!(matches!(&plan[3], Call::SetGeometry { head, .. } if head.0 == "DP-2" && head.1 == 2560));
        // The swap is one toggle, in either order of the pair.
        assert!(matches!(&plan[1], Call::SwapHeads { a, b, .. } if (a.as_str(), b.as_str()) == ("DP-1", "DP-2")));
        // Another saved layout is written and never put on the screens.
        let saved_only = apply_plan(&draft, &stored, false);
        assert!(!saved_only.iter().any(|c| matches!(c, Call::ApplyReversible { .. })));
        // A layout with nothing else to say is geometry and the countdown alone.
        let plain = apply_plan(&stored, &stored, true);
        assert!(matches!(plain.as_slice(), [Call::SetGeometry { .. }, Call::SetGeometry { .. }, Call::ApplyReversible { .. }]));
        // A swap already stored and still wanted is not toggled off again.
        let mut both = stored.clone();
        both.head_swaps = vec![("DP-1".into(), "DP-2".into())];
        assert!(!apply_plan(&both, &both, true).iter().any(|c| matches!(c, Call::SwapHeads { .. })));
        // A swap stored and no longer wanted is one toggle.
        assert_eq!(apply_plan(&stored, &both, true).iter().filter(|c| matches!(c, Call::SwapHeads { .. })).count(), 1);
    }

    // --- displayd: not there, not answering, answering no -------------------

    #[test]
    fn the_display_service_not_running_is_one_plain_row_that_names_no_program_or_command() {
        let m = module(DisplaysFixture::NotRunning);
        for names in [false, true] {
            assert!(says(page(&m, names), NOT_RUNNING));
            for row in ["Scale", "Resolution", "Refresh rate", "Orientation", "Screen"] {
                assert!(!says(page(&m, names), row), "{row} stays while there is nothing to change");
            }
        }
        for forbidden in ["hyprforge-displayd", "displayd", "systemctl", "`", "daemon"] {
            assert!(!NOT_RUNNING.contains(forbidden), "{forbidden:?} in the sentence");
        }
        // Night light does not need displayd: its link stays.
        assert!(says(page(&m, false), "Night light"));
        assert!(!says(page(&m, false), "Saved layouts"), "nothing is known about layouts");
        assert_eq!(m.reading(), crate::states::Reading::NotRunning);
    }

    #[test]
    fn start_it_is_offered_only_when_the_service_is_installed_and_a_second_press_waits() {
        let installed = Arc::new(FakeUnits::new(Some(true), Ok(())));
        let mut m = module(DisplaysFixture::NotRunning);
        m.units = installed.clone();
        assert_eq!(m.unit_installed, Some(true));
        assert!(says(page(&m, false), "Start it"));
        assert!(matches!(pressing(page(&m, false), "Start it").as_slice(), [Message::StartService]));
        assert!(does_something(m.update(Message::StartService)), "asks systemctl, on the blocking pool");
        assert!(!does_something(m.update(Message::StartService)), "a second press while one runs does nothing");
        // Not run: the fake was never asked to start anything.
        assert_eq!(installed.started.load(Ordering::SeqCst), 0);
        // Not installed, and not known: no button, and a stray press does nothing either.
        for unit in [Some(false), None] {
            let mut m = module(DisplaysFixture::NotRunning);
            let _ = m.update(Message::UnitChecked(unit));
            assert!(!says(page(&m, false), "Start it"), "{unit:?}");
            assert!(!does_something(m.update(Message::StartService)), "{unit:?}");
        }
        // The unit is asked once per time it is found not running, not on every read.
        let mut m = module(DisplaysFixture::NotYetKnown);
        let asked = Arc::new(FakeUnits::new(Some(true), Ok(())));
        m.units = asked.clone();
        assert!(does_something(m.update(Message::Loaded(m.load_gen, Err(Failure { why: Why::NotRunning, text: String::new() })))));
        assert!(!does_something(m.update(Message::Loaded(m.load_gen, Err(Failure { why: Why::NotRunning, text: String::new() })))), "already asking");
    }

    #[test]
    fn a_failed_start_says_couldnt_start_it_on_its_row() {
        let m = module(DisplaysFixture::StartFailed);
        assert!(says(page(&m, false), COULDNT_START));
        assert!(says(page(&m, false), "Start it"), "and it can be pressed again");
        assert!(!m.starting);
        // A start that worked and a service that did not come up is the same failure.
        let mut m = module(DisplaysFixture::NotRunning);
        let _ = m.update(Message::StartService);
        let _ = m.update(Message::ServiceStarted(Ok(())));
        assert!(m.starting && !m.start_failed, "still waiting for it to take its name");
        let _ = m.update(Message::StartSettled);
        let asked = m.load_gen;
        let _ = m.update(Message::Loaded(asked, Err(Failure { why: Why::NotRunning, text: String::new() })));
        assert!(!m.starting && m.start_failed);
        assert!(says(page(&m, false), COULDNT_START));
        // One that did come up clears it.
        let _ = m.update(Message::StartService);
        let _ = m.update(Message::StartSettled);
        let asked = m.load_gen;
        let _ = m.update(Message::Loaded(asked, Ok(LoadedState { profiles: Vec::new(), current_fingerprint: String::new(), competing_monitor_rules: Vec::new(), current_profile: String::new() })));
        assert!(!m.starting && !m.start_failed);
        // systemctl's own words are never the page's.
        assert!(!says(page(&module(DisplaysFixture::StartFailed), true), "exit status 5"));
    }

    #[test]
    fn not_yet_known_draws_the_title_alone() {
        let m = module(DisplaysFixture::NotYetKnown);
        for text in ["Scale", "Resolution", NOT_RUNNING, UNREADABLE, "Loading current setup…", "Loading…"] {
            assert!(!says(page(&m, false), text), "{text:?}");
        }
        assert_eq!(m.reading(), crate::states::Reading::Pending);
        // And a layout that has not been matched yet is the same: nothing is invented.
        let unmatched = module(DisplaysFixture::NoLayoutYet);
        assert!(!says(page(&unmatched, false), "Scale"));
        assert!(!says(page(&unmatched, false), "Hyprforge hasn't matched"));
    }

    #[test]
    fn modes_that_cannot_be_read_turn_resolution_into_two_fields_with_no_paragraph() {
        let m = module(DisplaysFixture::ModesUnreadable);
        let editor = m.editor.as_ref().unwrap();
        assert!(editor.types_its_mode());
        for words in ["Supported modes", "couldn't be read", "Custom resolution", "Width (px)"] {
            assert!(!says(page(&m, false), words), "{words:?}");
        }
        assert!(says(page(&m, false), "Resolution") && says(page(&m, false), "Refresh rate"));
        // Typing a width reaches the draft, and still nothing is sent.
        let mut m = m;
        assert!(!does_something(m.update(Message::FieldWidth("1920".into()))));
        assert_eq!(m.editor.as_ref().unwrap().profile.heads.iter().find(|h| h.connector_hint == "eDP-1").unwrap().width, 1920);
        // Until displayd has answered, the stored mode is offered and nothing is typed.
        let mut waiting = module(DisplaysFixture::TwoScreens);
        let _ = waiting.update(Message::SelectHead("eDP-1".into()));
        assert!(!waiting.editor.as_ref().unwrap().types_its_mode());
    }

    #[test]
    fn a_failed_read_keeps_the_screens_and_claims_no_values() {
        let mut m = module(DisplaysFixture::TwoScreens);
        assert!(says(layouts(&m, false), IN_USE));
        assert!(says(page(&m, false), "Home desk"), "the link says which is in use");
        let _ = &mut m;
        let m = module(DisplaysFixture::NotAnswering);
        assert!(says(page(&m, false), "Scale") && says(page(&m, false), "Resolution"), "the rows stay");
        assert!(says(page(&m, false), "Saved layouts"), "so does the link");
        assert!(!says(page(&m, false), "Home desk"), "but not what it claims is in use");
        assert!(!says(layouts(&m, false), IN_USE), "no claim about which is in use");
        assert!(!says(page(&m, false), NOT_RUNNING) && !says(page(&m, false), UNREADABLE), "and no words of its own for not answering");
        assert_eq!(m.reading(), crate::states::Reading::Silent, "Home says nothing");
        assert!(m.editor.is_some());
        // The rows come back with the next answer.
        let mut m = m;
        let ok = LoadedState { profiles: m.profiles.clone(), current_fingerprint: String::new(), competing_monitor_rules: Vec::new(), current_profile: "home".into() };
        let _ = m.update(Message::Loaded(m.load_gen, Ok(ok)));
        assert_eq!(m.service, Service::Running);
        let _ = &mut m;
    }

    #[test]
    fn displayd_not_running_not_answering_and_saying_no_are_three_different_things() {
        for (name, why) in [
            ("org.freedesktop.DBus.Error.ServiceUnknown", Why::NotRunning),
            ("org.freedesktop.DBus.Error.NameHasNoOwner", Why::NotRunning),
            ("org.freedesktop.DBus.Error.NoReply", Why::NotAnswering),
            ("org.freedesktop.DBus.Error.Failed", Why::Refused),
            ("dev.hyprforge.Displayd1.Error.NoSuchProfile", Why::Refused),
        ] {
            assert_eq!(why_of_error_name(name), why, "{name}");
        }
        let mut m = module(DisplaysFixture::TwoScreens);
        let asked = |m: &mut DisplaysModule, why: Why| {
            m.load_gen += 1;
            let _ = m.update(Message::Loaded(m.load_gen, Err(Failure { why, text: "why".into() })));
            m.service.clone()
        };
        assert_eq!(asked(&mut m, Why::NotRunning), Service::NotRunning);
        assert_eq!(asked(&mut m, Why::NotAnswering), Service::NotAnswering);
        assert_eq!(asked(&mut m, Why::Refused), Service::Unreadable("why".into()));
        assert!(says(page(&m, false), UNREADABLE));
        assert!(!says(page(&m, false), "Scale"), "nothing is applied over what could not be read");
        assert!(!says(page(&m, false), "why") && says(page(&m, true), "why"), "the reason is the dim line");
    }

    #[test]
    fn your_config_also_sets_screens_is_one_row_and_names_files_only_with_config_names() {
        let m = module(DisplaysFixture::ConfigAlsoSets);
        assert!(says(page(&m, false), CONFIG_ALSO_SETS) && says(page(&m, false), MAY_UNDO));
        assert!(!says(page(&module(DisplaysFixture::TwoScreens), false), CONFIG_ALSO_SETS), "only when there is something");
        assert!(!says(page(&m, false), "hyprland.lua") && says(page(&m, true), "hyprland.lua"));
    }

    // --- the layouts ---------------------------------------------------------

    #[test]
    fn saved_layouts_is_linked_only_with_two_or_more_and_says_the_one_in_use() {
        let mut m = module(DisplaysFixture::TwoScreens);
        assert!(says(page(&m, false), "Saved layouts") && says(page(&m, false), "Home desk"));
        m.profiles.truncate(1);
        assert!(!says(page(&m, false), "Saved layouts"), "one layout is nothing to choose between");
        let one = module(DisplaysFixture::OneScreen);
        assert!(says(page(&one, false), "Laptop only"), "the laptop alone, in use");
    }

    #[test]
    fn the_saved_layouts_link_is_the_first_row_under_the_title() {
        let m = module(DisplaysFixture::TwoScreens);
        let mut sim = simulator(page(&m, false));
        let y = |sim: &mut iced_test::Simulator<'_, Message>, text: &str| sim.find(text).unwrap_or_else(|_| panic!("{text}")).bounds().y;
        let (saved, night, scale) = (y(&mut sim, "Saved layouts"), y(&mut sim, "Night light"), y(&mut sim, "Scale"));
        assert!(saved < night && night < scale, "links first: Saved layouts {saved}, Night light {night}, Scale {scale}");
        assert!(saved < 80.0, "directly under the title");
    }

    #[test]
    fn use_is_absent_on_the_layout_in_use_and_starts_the_countdown_elsewhere() {
        let mut m = module(DisplaysFixture::SavedLayouts);
        assert!(says(layouts(&m, false), IN_USE));
        // One Use, on the layout that is not in use.
        assert!(matches!(pressing(layouts(&m, false), "Use").as_slice(), [Message::Apply(id)] if id == "laptop"));
        assert!(does_something(m.update(Message::Apply("laptop".into()))), "asks displayd for the reversible apply");
        assert!(!does_something(m.update(Message::Apply("laptop".into()))), "a second press while one runs does nothing");
        // A refusal puts it back and says so on its own row.
        let _ = m.update(Message::Applied("laptop".into(), Err(Failure::refused("no mode"))));
        assert!(says(layouts(&m, false), "Couldn't switch to Laptop only"));
        assert!(!says(layouts(&m, false), "no mode"), "displayd's words are not the page's");
        assert!(m.pending().is_none(), "never a bar for a verb");
        // Pressing again clears it, and success makes it the one in use.
        let _ = m.update(Message::Apply("laptop".into()));
        assert!(!says(layouts(&m, false), "Couldn't switch to Laptop only"));
        let _ = m.update(Message::Applied("laptop".into(), Ok(())));
        assert_eq!(m.current_profile_id.as_deref(), Some("laptop"));
    }

    #[test]
    fn forget_acts_at_once_and_asks_nothing() {
        let mut m = module(DisplaysFixture::SavedLayouts);
        let _ = m.update(Message::OpenLayout("laptop".into()));
        assert!(card_says(&m, "Forget"));
        assert!(does_something(m.update(Message::ForgetNow)), "asks displayd, with no question first");
        assert!(!m.dialog_open(), "and the card is gone");
        assert!(!does_something(m.update(Message::ForgetNow)), "nothing is open to forget twice");
        assert!(m.pending().is_none(), "a verb, never a bar");
        // Refused: said on its row.
        let _ = m.update(Message::Forgotten("laptop".into(), Err(Failure::refused("no"))));
        assert!(says(layouts(&m, false), "Couldn't forget Laptop only"));
        // Forgetting the layout in use empties the editor rather than editing what is gone.
        let _ = m.update(Message::OpenLayout("home".into()));
        let _ = m.update(Message::ForgetNow);
        let _ = m.update(Message::Forgotten("home".into(), Ok(())));
        assert!(m.editor.is_none() && m.current_profile_id.is_none());
    }

    #[test]
    fn pressing_a_layout_opens_its_dialog_titled_with_its_name_and_save_renames_at_once() {
        let mut m = module(DisplaysFixture::SavedLayouts);
        assert!(!m.dialog_open());
        // The row opens it, along its whole width.
        assert!(matches!(pressing(layouts(&m, false), "Home desk").as_slice(), [Message::OpenLayout(id)] if id == "home"));
        assert!(does_something(m.update(Message::OpenLayout("home".into()))), "focuses the field and selects the name");
        assert!(m.dialog_open());
        for text in ["Home desk", "Name", "Save", "Cancel", "Forget"] {
            assert!(card_says(&m, text), "{text:?}");
        }
        assert!(can_press_save(&m), "its own name is not another layout's");
        // Opening a second while one is up does nothing.
        assert!(!does_something(m.update(Message::OpenLayout("laptop".into()))));
        let _ = m.update(Message::RenameInput(Typed("Office".into())));
        assert!(card_says(&m, "Home desk"), "titled as it was when the card opened");
        assert!(does_something(m.update(Message::RenameSubmit)), "displayd renames at once");
        assert!(m.pending().is_none(), "and it never raises the bar");
        assert!(!does_something(m.update(Message::RenameSubmit)), "a second press while it runs does nothing");
        // It worked: the dialog closes, the layouts are read again, the row is outlined.
        assert!(does_something(m.update(Message::Renamed(Ok(())))));
        assert!(!m.dialog_open());
        let _ = m.update(Message::Highlight(DisplayRow::Closed));
        assert!(reveal::is_outlined(&m.highlight, DisplayRow::Layout("home".into()), Instant::now()));
        // The same name again asks displayd nothing.
        let mut m = module(DisplaysFixture::RenameOpen);
        assert!(!does_something(m.update(Message::RenameSubmit)));
        assert!(!m.dialog_open());
    }

    #[test]
    fn a_refused_rename_stays_in_its_dialog_and_says_so() {
        let m = module(DisplaysFixture::RenameRefused);
        assert!(m.dialog_open(), "it stays where it is");
        assert!(card_says(&m, COULDNT_RENAME));
        assert!(!card_says(&m, "no such profile"), "displayd's words are the dim line");
        let scale = FontScale::default();
        assert!(says(m.dialog(scale, true).unwrap().card.view(1100.0, scale), "no such profile"));
        assert!(can_press_save(&m), "what was typed stays, and can be tried again");
        assert_eq!(m.renaming.as_ref().unwrap().name, "Office");
        assert!(m.pending().is_none());
        let mut m = m;
        let _ = m.update(Message::RenameInput(Typed("Office 2".into())));
        assert!(!card_says(&m, COULDNT_RENAME), "typing again clears it");
    }

    #[test]
    fn a_name_that_is_empty_or_another_layouts_cannot_be_saved_and_says_why() {
        let empty = module(DisplaysFixture::RenameEmpty);
        assert!(!can_press_save(&empty) && card_says(&empty, NEEDS_A_NAME));
        let taken = module(DisplaysFixture::RenameDuplicate);
        assert!(!can_press_save(&taken) && card_says(&taken, NAME_TAKEN));
        // A message that arrives anyway renames nothing.
        let (mut empty, mut taken) = (empty, taken);
        assert!(!does_something(empty.update(Message::RenameSubmit)) && !does_something(taken.update(Message::RenameSubmit)));
        let profiles = taken.profiles.clone();
        for (typed, expected) in [
            ("", Some(NEEDS_A_NAME)),
            ("   ", Some(NEEDS_A_NAME)),
            ("Laptop only", Some(NAME_TAKEN)),
            ("  laptop ONLY ", Some(NAME_TAKEN)),
            ("Home desk", None),
            ("Office", None),
        ] {
            assert_eq!(name_problem(typed, "home", &profiles), expected, "{typed:?}");
        }
    }

    #[test]
    fn a_dialog_survives_a_reload_and_goes_when_its_layout_is_gone_or_the_page_is_left() {
        let mut m = module(DisplaysFixture::RenameOpen);
        let state = |profiles: Vec<ProfileInfo>| LoadedState { profiles, current_fingerprint: String::new(), competing_monitor_rules: Vec::new(), current_profile: "home".into() };
        let _ = m.update(Message::RenameInput(Typed("Offi".into())));
        // A reload that still has the layout: the card and what was typed stay.
        let all = m.profiles.clone();
        m.load_gen += 1;
        let _ = m.update(Message::Loaded(m.load_gen, Ok(state(all.clone()))));
        assert!(m.dialog_open() && m.renaming.as_ref().unwrap().name == "Offi");
        // One that no longer has it: the card closes.
        let rest: Vec<ProfileInfo> = all.iter().filter(|p| p.id != "home").cloned().collect();
        m.load_gen += 1;
        let _ = m.update(Message::Loaded(m.load_gen, Ok(state(rest))));
        assert!(!m.dialog_open());
        // There and back leaves nothing waiting: leaving the page drops the card.
        let mut m = module(DisplaysFixture::RenameOpen);
        let _ = m.update(Message::Viewing(Some(Page::SavedLayouts)));
        assert!(m.dialog_open(), "still on the page it opened on");
        let _ = m.update(Message::Viewing(Some(Page::Displays)));
        assert!(!m.dialog_open());
        let mut m = module(DisplaysFixture::RenameOpen);
        let _ = m.update(Message::Viewing(None));
        assert!(!m.dialog_open() && m.pending().is_none());
    }

    #[test]
    fn nothing_typed_is_ever_printed() {
        let m = module(DisplaysFixture::RenameOpen);
        let mut m = m;
        let _ = m.update(Message::RenameInput(Typed("Voldemort's lair".into())));
        let said = format!("{:?} {:?}", m.renaming, Message::RenameInput(Typed("Voldemort's lair".into())));
        assert!(!said.contains("Voldemort"), "{said}");
        assert!(said.contains("16 chars"));
        // Nor is a layout's name, which a person typed once.
        let named = format!("{:?} {:?}", m.editor.as_ref().unwrap().profile, m.profiles);
        assert!(!format!("{:?}", m.editor.as_ref().unwrap().profile).contains("Home desk"), "{named}");
        let loaded = format!("{:?}", LoadedState { profiles: m.profiles.clone(), current_fingerprint: String::new(), competing_monitor_rules: Vec::new(), current_profile: String::new() });
        assert!(!loaded.contains("Home desk") && !loaded.contains("Laptop only"), "{loaded}");
    }

    // --- Apply, the countdown, and what the bar says -------------------------

    #[test]
    fn a_refused_apply_keeps_the_draft_and_says_couldnt_change_the_screens() {
        let m = module(DisplaysFixture::ApplyRefused);
        assert!(m.pending().is_some(), "the draft is kept");
        assert!(says(page(&m, false), COULDNT_CHANGE));
        assert!(!says(page(&m, false), "the compositor refused the mode") && says(page(&m, true), "the compositor refused the mode"));
        assert!(m.applying.is_none(), "and it can be pressed again");
        // The next edit says nothing of it.
        let mut m = m;
        let _ = m.update(Message::FieldScale("125.0000".into()));
        assert!(!says(page(&m, false), COULDNT_CHANGE));
        // A write that works: what is stored is what was sent; an edit made while it ran stays waiting.
        let mut m = module(DisplaysFixture::TwoScreensDraft);
        let _ = m.update(Message::ApplyEditor);
        let _ = m.update(Message::FieldTransform("Portrait".into()));
        let _ = m.update(Message::LayoutSaved(Ok(())));
        let editor = m.editor.as_ref().unwrap();
        assert_eq!(editor.stored.heads[0].scale, 1.5, "the sent scale is stored now");
        assert!(editor.is_dirty(), "the orientation made meanwhile is still waiting");
    }

    #[test]
    fn going_back_says_so_for_ten_seconds_with_no_button_and_keep_says_nothing() {
        let mut m = module(DisplaysFixture::WentBack);
        let applied = m.applied().expect("the note is up");
        assert_eq!(applied.summary, "Went back to the old settings");
        assert!(applied.undo.is_none() && applied.why_not.is_none(), "no button, no excuse");
        assert_eq!(UNDO_WINDOW, Duration::from_secs(10));
        // An older note's timer takes down nothing of a newer one; its own does.
        let shown = m.went_back.unwrap();
        let _ = m.update(Message::WentBackExpired(shown - 1));
        assert!(m.applied().is_some());
        let _ = m.update(Message::WentBackExpired(shown));
        assert!(m.applied().is_none());
        // The old values are shown: the editor was asked for again, and nothing waits.
        assert!(m.pending().is_none());
        // Keep says nothing.
        let mut kept = module(DisplaysFixture::TwoScreens);
        let _ = kept.update(Message::SignalReceived(SignalKind::RevertPending { seconds: 12 }));
        let _ = kept.update(Message::KeepLayout);
        let _ = kept.update(Message::SignalReceived(SignalKind::RevertResolved { reverted: false }));
        assert!(kept.applied().is_none());
        // And an edit takes the note away.
        let mut m = module(DisplaysFixture::WentBack);
        let _ = m.update(Message::FieldScale("125.0000".into()));
        assert!(m.applied().is_none());
    }

    #[test]
    fn displays_never_shows_saved_undo_after_keep() {
        // Every state the page has been drawn in: no Undo, ever — displayd's
        // countdown is the Undo, and a second one would start a second countdown.
        use DisplaysFixture::*;
        for fixture in [OneScreen, TwoScreens, TwoScreensDraft, ApplyRefused, WentBack, SavedLayouts, RenameOpen, NotAnswering] {
            let m = module(fixture);
            assert!(m.applied().is_none_or(|a| a.undo.is_none()), "{fixture:?}");
        }
        // The whole Apply and Keep: sent, the prompt runs, kept.
        let mut m = module(TwoScreensDraft);
        let _ = m.update(Message::ApplyEditor);
        let _ = m.update(Message::LayoutSaved(Ok(())));
        assert!(m.pending().is_none() && m.applied().is_none(), "while the prompt runs: the new values and no bar");
        let _ = m.update(Message::SignalReceived(SignalKind::RevertPending { seconds: 12 }));
        assert!(m.revert_seconds_left().is_some() && m.applied().is_none());
        let _ = m.update(Message::KeepLayout);
        let _ = m.update(Message::SignalReceived(SignalKind::RevertResolved { reverted: false }));
        assert!(m.applied().is_none() && m.pending().is_none(), "kept: no bar at all");
        // Went back: a note, still no Undo.
        let _ = m.update(Message::SignalReceived(SignalKind::RevertPending { seconds: 12 }));
        let _ = m.update(Message::SignalReceived(SignalKind::RevertResolved { reverted: true }));
        assert!(m.applied().is_some_and(|a| a.undo.is_none()));
    }

    // --- layouts that change under a draft, and answers that come late ------

    #[test]
    fn a_layout_change_arriving_under_a_waiting_draft_keeps_the_draft_and_applies_nothing() {
        let mut m = module(DisplaysFixture::TwoScreensDraft);
        let laptop = fixture_profile("laptop", "Laptop only", vec![fixture_head("0x0BC9", "eDP-1", (0, 0), (2560, 1600), 165000, 1.6)]);
        // displayd says another layout is now in use (a screen unplugged).
        let task = m.update(Message::SignalReceived(SignalKind::ProfileApplied { id: "laptop".into(), tier: "exact".into() }));
        assert_eq!(m.current_profile_id.as_deref(), Some("laptop"));
        assert!(does_something(task), "it reads again, which is not the same as replacing");
        // The answer that reads the new layout for the editor is not taken over a draft.
        let _ = m.update(Message::LayoutLoaded(m.editor_gen, Ok(laptop.clone())));
        let editor = m.editor.as_ref().unwrap();
        assert_eq!(editor.profile.id, "home", "the draft is where it was");
        assert!(editor.is_dirty() && m.pending().is_some(), "and still waiting");
        // Nothing applied it: Apply still has to be pressed, and for the layout
        // that is no longer in use it saves and does not start the countdown.
        assert!(m.applying.is_none());
        let plan = apply_plan(&editor.profile, &editor.stored, m.current_profile_id.as_ref() == Some(&editor.profile.id));
        assert!(!plan.iter().any(|c| matches!(c, Call::ApplyReversible { .. })));
        // Without a draft the page follows the layout in use.
        let mut free = module(DisplaysFixture::TwoScreens);
        let _ = free.update(Message::SignalReceived(SignalKind::ProfileApplied { id: "laptop".into(), tier: "exact".into() }));
        let _ = free.update(Message::LayoutLoaded(free.editor_gen, Ok(laptop)));
        assert_eq!(free.editor.as_ref().unwrap().profile.id, "laptop");
    }

    #[test]
    fn a_late_read_never_replaces_a_newer_one_or_a_draft() {
        let mut m = module(DisplaysFixture::TwoScreens);
        let laptop = fixture_profile("laptop", "Laptop only", vec![fixture_head("0x0BC9", "eDP-1", (0, 0), (2560, 1600), 165000, 1.6)]);
        let home = m.editor.as_ref().unwrap().profile.clone();
        // Two requests: the older answers last and is dropped.
        let _ = m.request_editor("laptop".into());
        let older = m.editor_gen;
        let _ = m.request_editor("home".into());
        let newer = m.editor_gen;
        let _ = m.update(Message::LayoutLoaded(newer, Ok(home)));
        let _ = m.update(Message::LayoutLoaded(older, Ok(laptop.clone())));
        assert_eq!(m.editor.as_ref().unwrap().profile.id, "home", "the older answer is dropped");
        // An edit made while a read is on its way: the read is older than the edit.
        let _ = m.request_editor("laptop".into());
        let asked = m.editor_gen;
        let _ = m.update(Message::FieldScale("150.0000".into()));
        let _ = m.update(Message::LayoutLoaded(asked, Ok(laptop)));
        assert_eq!(m.editor.as_ref().unwrap().profile.id, "home");
        assert!(m.pending().is_some());
        // A read of the layouts asked again is the same: only the latest counts.
        let _ = m.load();
        let first = m.load_gen;
        let _ = m.load();
        let _ = m.update(Message::Loaded(first, Err(Failure { why: Why::NotRunning, text: String::new() })));
        assert_eq!(m.service, Service::Running, "an answer to a read asked since is not believed");
    }

    // --- the shell's questions -------------------------------------------------

    #[test]
    fn one_draft_is_one_bar_on_both_pages_and_the_policy_lights_its_own_link() {
        let mut m = module(DisplaysFixture::TwoScreensDraft);
        assert!(m.has_pending() && !m.saved_layouts_has_changes(), "a scale is on Displays, not on Saved layouts");
        let _ = m.update(Message::DiscardEdits);
        let _ = m.update(Message::PolicyChosen("disable".into()));
        assert!(m.has_pending() && m.saved_layouts_has_changes());
        assert!(says(page(&m, false), "Saved layouts"));
    }

    #[test]
    fn scale_resolution_and_orientation_are_found_by_search_and_outlined_when_opened() {
        let m = module(DisplaysFixture::TwoScreens);
        let entries = m.placed_search_entries();
        let found: Vec<(Page, &str, Option<&str>)> = entries.iter().map(|(p, e)| (*p, e.label, e.shown.as_deref())).collect();
        assert_eq!(
            found,
            [
                (Page::Displays, "Scale", Some("100%")),
                (Page::Displays, "Resolution", Some("3840 × 2160")),
                (Page::Displays, "Refresh rate", Some("60 Hz")),
                (Page::Displays, "Orientation", Some("Landscape")),
                (Page::SavedLayouts, ANOTHER_SCREEN, Some("Put it beside the others")),
            ]
        );
        // They report what is stored, not what is waiting.
        let mut m = module(DisplaysFixture::TwoScreensDraft);
        assert_eq!(m.placed_search_entries()[0].1.shown.as_deref(), Some("100%"));
        // Opening one outlines its row, for a moment, and the timer takes it down.
        let reveal = m.placed_search_entries()[0].1.reveal.clone();
        let mut timer = Task::none();
        for message in reveal {
            timer = m.update(message);
        }
        assert!(does_something(timer));
        assert!(reveal::is_outlined(&m.highlight, DisplayRow::Scale, Instant::now()));
        assert!(!reveal::is_outlined(&m.highlight, DisplayRow::Resolution, Instant::now()));
        // Nothing is offered that is not drawn.
        assert!(module(DisplaysFixture::NotRunning).placed_search_entries().is_empty());
        assert!(module(DisplaysFixture::NotYetKnown).placed_search_entries().is_empty());
    }

    #[test]
    fn choosing_a_resolution_from_the_displays_dropdown_sends_it() {
        let m = module(DisplaysFixture::TwoScreens);
        let mut sim = simulator(page(&m, false));
        let y = crate::modules::testing::row_y(&mut sim, "Resolution");
        // The dropdown is the row's control, at its end less the row's own.
        let x = 1100.0 - 40.0 - 60.0;
        crate::modules::testing::press_at(&mut sim, iced::Point::new(x, y));
        // The list opens under the field, 36 an option: the first.
        crate::modules::testing::press_at(&mut sim, iced::Point::new(x, y + 18.0 + 18.0));
        let sent: Vec<Message> = sim.into_messages().collect();
        assert!(
            matches!(sent.as_slice(), [Message::ResolutionSelected(_)]),
            "one resolution chosen, nothing else: {sent:?}"
        );
    }
}
