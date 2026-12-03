//! What a page shows against what was last written, and the one step back
//! an Apply leaves behind.
//!
//! Nothing in Settings applies at the touch of a control: a page edits a
//! **draft**, and the bar at the foot offers Apply and Discard while the
//! draft differs from what is stored. This is that rule as a value, pure and
//! without iced, so every page that stages says the same things in the same
//! order and the order can be tested without a window.
//!
//! The order is the one lesson `desktop.rs`'s `commit` learned the hard way:
//! **nothing counts as applied until the write reports success.**
//! [`Staged::to_apply`] hands out the value and changes nothing; the page
//! writes it; only then does [`Staged::applied_ok`] move it into `applied`.
//! A write that fails ([`Staged::applied_err`]) leaves `applied` exactly what
//! is on disk and the draft exactly what the person chose, so the page can
//! show the failure and Apply can be pressed again. Applying into the stored
//! value *before* the write and dropping the draft shows an unsaved value as
//! the saved one.
//!
//! **Undo keeps the previous in-memory model, not the previous file bytes.**
//! Every apply here is model, then generate, then write, then make the
//! running thing follow (reload, an IPC push, gsettings). Putting bytes back
//! would skip the last step and leave Hyprland changed with the file
//! restored. [`Staged::take_undo`] makes the previous model the draft, and
//! the page's own apply path replays the whole pipeline with it.
//!
//! One Undo, never a history: an Undo's own apply offers nothing further.
//!
//! A page that types text keeps that text as a layer *above* its `Staged`
//! (a draft map that must parse first) and parses it into the draft on Apply.
//!
//! Nothing in here is logged and `Debug` never prints a value: a draft can
//! hold what someone typed.

// How a page uses this: its Undo expiry is a one-shot `Task` that sleeps
// `UNDO_WINDOW` and answers with the generation `applied_ok` returned, then
// calls `expire` — never a standing subscription, which would tick for as long
// as the page lived. Keyboard and mouse (`catalog_screen.rs`) is the first
// page to do so.
//
// The pages that use the rest of this arrive one pass at a time
// (`settings-staged.md` step 4 onward); the two counting helpers below say
// which are still waiting for theirs.

use std::collections::BTreeMap;
use std::time::Duration;

/// How long Undo is offered after an Apply. Long enough to read the bar and
/// decide, short enough that "Saved" is not still sitting there when the
/// person has moved on. The owner judges it on screen.
pub const UNDO_WINDOW: Duration = Duration::from_secs(10);

/// What an Apply leaves to go back to.
#[derive(Clone, PartialEq)]
pub struct UndoOffer<T> {
    /// What was applied before the Apply this offer is for.
    pub previous: T,
    /// The apply this offer belongs to: a timer started for an earlier one
    /// carries a smaller number and withdraws nothing.
    pub generation: u64,
    /// `None` when Undo is on offer. `Some` when this page's apply cannot be
    /// taken back honestly, and the reason is what the bar says instead of
    /// showing a button that would leave things half-undone.
    pub refused: Option<&'static str>,
}

impl<T> std::fmt::Debug for UndoOffer<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UndoOffer")
            .field("generation", &self.generation)
            .field("refused", &self.refused)
            .finish_non_exhaustive()
    }
}

/// What a page shows (`draft`) against what was last written (`applied`).
#[derive(Clone)]
pub struct Staged<T> {
    applied: T,
    draft: T,
    undo: Option<UndoOffer<T>>,
    /// Bumped by every apply, so a late expiry timer from an earlier apply
    /// cannot withdraw a newer offer (Files' notice does the same).
    generation: u64,
    /// The draft is an Undo's `previous`, on its way to being written: its
    /// own success offers nothing, and its failure puts everything back.
    undoing: bool,
}

impl<T> std::fmt::Debug for Staged<T> {
    /// Whether anything waits and whether Undo is on offer — never a value.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Staged")
            .field("undo", &self.undo)
            .field("generation", &self.generation)
            .field("undoing", &self.undoing)
            .finish_non_exhaustive()
    }
}

impl<T: Clone + PartialEq> Staged<T> {
    /// A page showing exactly what is stored.
    pub fn new(applied: T) -> Self {
        Staged { draft: applied.clone(), applied, undo: None, generation: 0, undoing: false }
    }

    /// What the page shows.
    pub fn draft(&self) -> &T {
        &self.draft
    }

    /// What was last written: what is on disk, as far as this page knows.
    pub fn applied(&self) -> &T {
        &self.applied
    }

    /// Edits the draft. Withdraws any Undo offer: the bar shows one thing,
    /// and once the page is edited again it is about the edit — an Undo
    /// pressed then would put back a state older than what the person is
    /// looking at.
    pub fn edit(&mut self, f: impl FnOnce(&mut T)) {
        f(&mut self.draft);
        self.undo = None;
        // An edit made while an Undo is being written makes the draft the
        // person's own again.
        self.undoing = false;
    }

    /// Whether the draft differs from what is stored: the whole question
    /// "is there anything waiting for the bar".
    pub fn is_dirty(&self) -> bool {
        self.draft != self.applied
    }

    /// Takes the draft back to what is stored.
    pub fn discard(&mut self) {
        self.draft = self.applied.clone();
        self.undoing = false;
    }

    /// The value to write. Leaves everything alone: nothing counts as applied
    /// until the write reports success.
    pub fn to_apply(&self) -> T {
        self.draft.clone()
    }

    /// The write succeeded and `written` is what is now stored. `refused` is
    /// the page's own verdict on whether this apply can be taken back (see
    /// [`UndoOffer::refused`]). Returns the generation to time the offer out
    /// with ([`Staged::expire`]).
    ///
    /// `written` rather than the draft, because a page may store a normalised
    /// form of what it was given — and it is what the file now says that
    /// `applied` must equal.
    ///
    /// An offer is made only when the draft is still what was written: an
    /// edit made while the write was running is a change the bar is already
    /// about, and an Undo beside it would be about something older.
    pub fn applied_ok(&mut self, written: T, refused: Option<&'static str>) -> u64 {
        self.generation += 1;
        let previous = std::mem::replace(&mut self.applied, written);
        let undone = std::mem::take(&mut self.undoing);
        self.undo = (!undone && self.draft == self.applied)
            .then_some(UndoOffer { previous, generation: self.generation, refused });
        self.generation
    }

    /// The write failed. The draft stays, still waiting, and `applied` is
    /// still what is on disk; the page says why, in its own words.
    ///
    /// A failed *Undo* changes nothing at all: the person did not choose the
    /// state it was putting back, so it does not stay as a draft — it goes,
    /// and the offer it was taken from comes back, because the apply it
    /// would reverse is still the last thing that happened.
    pub fn applied_err(&mut self) {
        if std::mem::take(&mut self.undoing) {
            self.draft = self.applied.clone();
            // `take_undo` left the offer in place (see there), so nothing to
            // put back: the same offer, the same generation.
        }
    }

    /// What Undo would put back, if it is on offer: for the bar.
    pub fn offer(&self) -> Option<&UndoOffer<T>> {
        self.undo.as_ref()
    }

    /// Undo pressed: the previous state becomes the draft, ready for the
    /// page's own apply path. `None` if nothing is offered or the page
    /// refused it.
    ///
    /// The offer stays until the write reports: if it fails, the offer is
    /// still true; if it succeeds, [`Staged::applied_ok`] replaces it with
    /// nothing, since one Undo is not a history.
    pub fn take_undo(&mut self) -> Option<T> {
        // A second press before the first write reports must not start a second
        // write (a file, a reload, an IPC push, twice).
        if self.undoing {
            return None;
        }
        let offer = self.undo.as_ref().filter(|o| o.refused.is_none())?;
        let previous = offer.previous.clone();
        self.draft = previous.clone();
        self.undoing = true;
        Some(previous)
    }

    /// The window for the apply numbered `generation` has passed. Withdraws
    /// the offer only if it is still that apply's: a newer apply's offer
    /// outlives an older one's timer.
    pub fn expire(&mut self, generation: u64) {
        if self.undo.as_ref().is_some_and(|o| o.generation == generation) {
            self.undo = None;
        }
    }

    /// The store changed under the page — Set up wrote a file, or what was
    /// written could not be taken back — and `new_applied` is what is on disk
    /// now. It becomes `applied`; the draft becomes it too, with what the
    /// person had changed **replayed on top**: `replay(old_applied, draft,
    /// new_draft)` copies the draft's own differences from the old stored
    /// value into the new one. So an outside write survives the page's next
    /// Apply, and so does every change waiting. (A reload that refused while a
    /// draft waited left the page's next Apply writing the whole file from the
    /// old draft over what the other writer added: that is what this is for.)
    ///
    /// Withdraws the Undo offer: its `previous` is no longer what the file
    /// had before the apply it was for.
    pub fn rebase(&mut self, new_applied: T, replay: impl FnOnce(&T, &T, &mut T)) {
        let mut draft = new_applied.clone();
        replay(&self.applied, &self.draft, &mut draft);
        self.applied = new_applied;
        self.draft = draft;
        self.undo = None;
        self.undoing = false;
    }

    /// Takes the Undo offer back, for a page whose bar must not offer one
    /// (an unreadable file's row).
    pub fn withdraw_offer(&mut self) {
        self.undo = None;
    }
}

/// How many keys differ between two maps: present in one and not the other,
/// or present in both with different values. What the bar counts for a page
/// whose settings are a map.
#[allow(dead_code)] // the map-shaped pages count with it as each stages (`settings-staged.md` steps 6–8)
pub fn changed_keys<K: Ord, V: PartialEq>(a: &BTreeMap<K, V>, b: &BTreeMap<K, V>) -> usize {
    let differing = a.iter().filter(|(key, value)| b.get(*key).is_none_or(|other| other != *value)).count();
    let only_in_b = b.keys().filter(|key| !a.contains_key(*key)).count();
    differing + only_in_b
}

/// How many entries differ between two lists: those that differ at the same
/// position, plus the difference in length (an entry added or removed at the
/// end is one change, not however many sit after a removal in the middle).
#[allow(dead_code)] // the list-shaped pages count with it as each stages (`settings-staged.md` steps 10–12)
pub fn changed_entries<T: PartialEq>(a: &[T], b: &[T]) -> usize {
    let at_same_place = a.iter().zip(b).filter(|(x, y)| x != y).count();
    at_same_place + a.len().abs_diff(b.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Copies what `draft` changed from `old` into `new`, for a map.
    fn replay(old: &BTreeMap<&'static str, i32>, draft: &BTreeMap<&'static str, i32>, new: &mut BTreeMap<&'static str, i32>) {
        for key in old.keys().chain(draft.keys()) {
            if old.get(key) != draft.get(key) {
                match draft.get(key) {
                    Some(v) => new.insert(key, *v),
                    None => new.remove(key),
                };
            }
        }
    }

    fn map(pairs: &[(&'static str, i32)]) -> BTreeMap<&'static str, i32> {
        pairs.iter().copied().collect()
    }

    #[test]
    fn a_rebase_keeps_what_another_writer_added_and_what_the_page_changed() {
        let mut page = Staged::new(map(&[("a", 1)]));
        page.edit(|m| {
            m.insert("b", 2);
            m.remove("a");
        });
        // Set up wrote `c` meanwhile.
        page.rebase(map(&[("a", 1), ("c", 3)]), replay);
        assert_eq!(page.applied(), &map(&[("a", 1), ("c", 3)]), "the file as read is what is stored");
        assert_eq!(page.draft(), &map(&[("b", 2), ("c", 3)]), "the outside key and the page's own changes both stay");
        assert!(page.is_dirty(), "and the changes still wait");
    }

    #[test]
    fn a_rebase_of_a_clean_page_is_just_the_new_file() {
        let mut page = Staged::new(map(&[("a", 1)]));
        page.rebase(map(&[("a", 1), ("c", 3)]), replay);
        assert_eq!(page.draft(), page.applied());
        assert!(!page.is_dirty());
    }

    #[test]
    fn a_rebase_withdraws_the_undo_offer_and_an_undo_in_flight() {
        let mut page = Staged::new(1);
        page.edit(|v| *v = 2);
        page.applied_ok(2, None);
        assert!(page.offer().is_some());
        page.rebase(5, |_, _, _| {});
        assert!(page.offer().is_none(), "its previous is not what the file had before");
        assert_eq!(page.take_undo(), None);
    }

    #[test]
    fn a_fresh_page_has_nothing_to_apply_and_nothing_to_undo() {
        let page = Staged::new(3);
        assert!(!page.is_dirty());
        assert!(page.offer().is_none());
        assert_eq!((page.draft(), page.applied()), (&3, &3));
    }

    #[test]
    fn an_edit_makes_the_page_dirty_and_editing_it_back_makes_it_clean() {
        let mut page = Staged::new(3);
        page.edit(|v| *v = 4);
        assert!(page.is_dirty());
        assert_eq!(page.applied(), &3, "an edit stores nothing");
        page.edit(|v| *v = 3);
        assert!(!page.is_dirty(), "the draft is what is stored again");
    }

    #[test]
    fn discard_puts_the_draft_back_to_what_was_applied() {
        let mut page = Staged::new(vec![1, 2]);
        page.edit(|v| v.push(3));
        page.discard();
        assert_eq!(page.draft(), &vec![1, 2]);
        assert!(!page.is_dirty());
    }

    #[test]
    fn nothing_counts_as_applied_until_the_write_reports_success() {
        let mut page = Staged::new(1);
        page.edit(|v| *v = 2);
        let to_write = page.to_apply();
        assert_eq!(to_write, 2);
        assert_eq!(page.applied(), &1, "asking for the value to write stores nothing");
        assert!(page.is_dirty());
        page.applied_ok(to_write, None);
        assert_eq!(page.applied(), &2);
        assert!(!page.is_dirty());
    }

    #[test]
    fn a_failed_apply_keeps_the_draft_and_offers_no_undo() {
        let mut page = Staged::new(1);
        page.edit(|v| *v = 2);
        page.applied_err();
        assert_eq!(page.applied(), &1, "what is stored is still what is stored");
        assert_eq!(page.draft(), &2, "what was chosen is still waiting");
        assert!(page.is_dirty());
        assert!(page.offer().is_none());
    }

    /// The real thing a page does, not an `Err` handed to the state machine:
    /// the file exists and will not load, so the store refuses it, and the
    /// page must come out exactly as it went in — nothing written, the
    /// stored value what the disk says, the choice still waiting, and Apply
    /// pressable again once the file is fixed.
    #[test]
    fn a_save_the_store_refuses_leaves_the_disk_the_stored_value_and_the_draft_as_they_were() {
        #[derive(Clone, PartialEq, Debug, Default, serde::Serialize, serde::Deserialize)]
        struct Prefs {
            #[serde(default)]
            wide: bool,
        }
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("prefs.toml");
        let broken = "wide = [this is not toml\n";
        std::fs::write(&path, broken).unwrap();

        let mut page = Staged::new(Prefs::default());
        page.edit(|p| p.wide = true);
        let attempt = hyprforge_ecosystem::storage::save(&path, &page.to_apply());
        assert!(attempt.is_err(), "a file that will not load is refused, not written over");
        page.applied_err();

        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken, "the file is untouched");
        assert_eq!(page.applied(), &Prefs::default(), "stored in memory is what is on disk: nothing");
        assert_eq!(page.draft(), &Prefs { wide: true }, "the choice is still waiting");
        assert!(page.is_dirty() && page.offer().is_none());

        // And Apply can be pressed again: the same value, now that the file loads.
        std::fs::write(&path, "wide = false\n").unwrap();
        let again = page.to_apply();
        hyprforge_ecosystem::storage::save(&path, &again).expect("the second try writes");
        page.applied_ok(again, None);
        assert!(!page.is_dirty());
        assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), "wide = true");
    }

    #[test]
    fn a_successful_apply_offers_undo_of_exactly_the_state_before_it() {
        let mut page = Staged::new(vec!["a"]);
        page.edit(|v| v.push("b"));
        let generation = page.applied_ok(page.to_apply(), None);
        let offer = page.offer().expect("Undo is on offer");
        assert_eq!(offer.previous, vec!["a"]);
        assert_eq!(offer.generation, generation);
        assert_eq!(offer.refused, None);
    }

    #[test]
    fn undo_makes_the_previous_state_the_draft_and_offers_nothing_further() {
        let mut page = Staged::new(1);
        page.edit(|v| *v = 2);
        page.applied_ok(2, None);

        let back = page.take_undo().expect("the offer is taken");
        assert_eq!(back, 1);
        assert_eq!(page.draft(), &1, "ready for the page's own apply path");
        assert_eq!(page.applied(), &2, "and nothing is stored until it reports");

        page.applied_ok(back, None);
        assert_eq!(page.applied(), &1);
        assert!(page.offer().is_none(), "one Undo, not a history: no Undo of the Undo");
        assert!(page.take_undo().is_none());
    }

    #[test]
    fn a_second_undo_press_before_the_first_write_reports_starts_nothing() {
        let mut page = Staged::new(1);
        page.edit(|v| *v = 2);
        page.applied_ok(2, None);
        assert_eq!(page.take_undo(), Some(1));
        assert_eq!(page.take_undo(), None, "the first write is still running");
        page.applied_err();
        assert_eq!(page.take_undo(), Some(1), "it failed, so Undo can be tried again");
    }

    #[test]
    fn a_failed_undo_changes_nothing_and_the_offer_is_still_there() {
        let mut page = Staged::new(1);
        page.edit(|v| *v = 2);
        let generation = page.applied_ok(2, None);
        page.take_undo().expect("taken");
        page.applied_err();

        assert_eq!(page.applied(), &2);
        assert_eq!(page.draft(), &2, "the state Undo was putting back is not a choice the person made");
        assert!(!page.is_dirty(), "so there is no bar of waiting changes");
        assert_eq!(page.offer().map(|o| o.generation), Some(generation), "and Undo can be tried again");
    }

    #[test]
    fn an_edit_after_apply_withdraws_the_undo() {
        let mut page = Staged::new(1);
        page.edit(|v| *v = 2);
        page.applied_ok(2, None);
        page.edit(|v| *v = 3);
        assert!(page.offer().is_none(), "an Undo now would put back something older than what is on screen");
        assert!(page.take_undo().is_none());
    }

    #[test]
    fn an_edit_made_while_the_write_was_running_gets_no_undo_beside_it() {
        let mut page = Staged::new(1);
        page.edit(|v| *v = 2);
        let writing = page.to_apply();
        page.edit(|v| *v = 5);
        page.applied_ok(writing, None);
        assert_eq!(page.applied(), &2);
        assert_eq!(page.draft(), &5, "the later edit is still waiting");
        assert!(page.offer().is_none());
    }

    #[test]
    fn a_late_timer_from_an_earlier_apply_does_not_withdraw_a_newer_undo() {
        let mut page = Staged::new(1);
        page.edit(|v| *v = 2);
        let first = page.applied_ok(2, None);
        page.edit(|v| *v = 3);
        let second = page.applied_ok(3, None);
        assert_ne!(first, second);

        page.expire(first);
        assert!(page.offer().is_some(), "the first apply's window passing says nothing about the second's");
        page.expire(second);
        assert!(page.offer().is_none());
    }

    #[test]
    fn an_undo_the_page_refused_is_reported_with_its_reason_and_cannot_be_taken() {
        let mut page = Staged::new(1);
        page.edit(|v| *v = 2);
        page.applied_ok(2, Some("the new picture would stay on DP-2 until you log in again"));
        let offer = page.offer().expect("the bar still has something to say");
        assert_eq!(offer.refused, Some("the new picture would stay on DP-2 until you log in again"));
        assert!(page.take_undo().is_none(), "no button, and pressing nothing changes nothing");
        assert_eq!((page.draft(), page.applied()), (&2, &2));
    }

    #[test]
    fn the_count_is_per_key_for_maps_and_per_entry_for_lists() {
        let a: BTreeMap<&str, i32> = [("x", 1), ("y", 2), ("z", 3)].into();
        let b: BTreeMap<&str, i32> = [("x", 1), ("y", 9), ("w", 4)].into();
        // y changed, z went, w arrived.
        assert_eq!(changed_keys(&a, &b), 3);
        assert_eq!(changed_keys(&a, &a), 0);

        assert_eq!(changed_entries(&[1, 2, 3], &[1, 5, 3]), 1);
        assert_eq!(changed_entries(&[1, 2, 3], &[1, 2, 3, 4, 5]), 2, "two added");
        assert_eq!(changed_entries(&[1, 2, 3], &[1, 2]), 1, "one removed");
        assert_eq!(changed_entries::<i32>(&[], &[]), 0);
    }

    #[test]
    fn what_is_printed_about_a_page_never_includes_what_it_holds() {
        let mut page = Staged::new(String::from("hunter2"));
        page.edit(|v| *v = String::from("correct horse"));
        page.applied_ok(String::from("correct horse"), None);
        let shown = format!("{page:?}");
        assert!(!shown.contains("hunter2") && !shown.contains("correct horse"), "{shown}");
    }
}
