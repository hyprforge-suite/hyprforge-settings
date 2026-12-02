//! The outline a row wears for a moment after a search result opens on it.
//!
//! Every page that offers rows to the search does the same thing when one
//! is chosen: the shell opens the page and sends the module a
//! `Highlight(row)`, the row is drawn with a one-pixel outline, and a timer
//! takes the outline down again. It began inside the Power module and moved
//! here when Network and Bluetooth needed it too, so that all of them draw
//! the same outline for the same length of time.
//!
//! A module keeps one `Option<Highlighted<Row>>`, its own `Row` enum saying
//! which rows can be revealed, and a message that carries the `Instant` the
//! outline was drawn at — so a timer started for an old outline cannot take
//! down a newer one.

use hyprforge_ui::theme;
use iced::widget::container;
use iced::{Element, Task};
use std::time::{Duration, Instant};

/// How long a revealed row stays outlined.
pub(crate) const OUTLINE_FOR: Duration = Duration::from_millis(1500);

/// A row that is outlined, and when it was outlined.
pub(crate) type Highlighted<R> = (R, Instant);

/// The outline of a revealed row: one pixel in the dim text colour. Not the
/// accent, which already means "selected" everywhere else.
pub(crate) fn outline_style() -> container::Style {
    container::Style {
        border: iced::Border { color: theme::text_dim(), width: 1.0, radius: hyprforge_ui::density::card_radius().into() },
        ..container::Style::default()
    }
}

/// Outlines `row` from now, and returns the timer that ends it: `ended` is
/// the module's own message, sent with the moment the outline was drawn.
pub(crate) fn start<R, M: Send + 'static>(
    slot: &mut Option<Highlighted<R>>,
    row: R,
    ended: fn(Instant) -> M,
) -> Task<M> {
    let at = Instant::now();
    *slot = Some((row, at));
    Task::perform(
        async move {
            tokio::time::sleep(OUTLINE_FOR).await;
            at
        },
        ended,
    )
}

/// The timer for the outline drawn at `at` has run out. An outline drawn
/// since is a different one, and stays.
pub(crate) fn end<R>(slot: &mut Option<Highlighted<R>>, at: Instant) {
    if slot.as_ref().is_some_and(|(_, drawn)| *drawn == at) {
        *slot = None;
    }
}

/// Whether `row` is outlined at `now`: revealed less than [`OUTLINE_FOR`]
/// ago. Time is an argument so a test can ask it at any moment without
/// waiting.
pub(crate) fn is_outlined<R: PartialEq>(slot: &Option<Highlighted<R>>, row: R, now: Instant) -> bool {
    slot.as_ref().is_some_and(|(r, at)| *r == row && now.saturating_duration_since(*at) < OUTLINE_FOR)
}

/// `element`, outlined in the dim text colour while `on`.
pub(crate) fn outline<'a, M: 'a>(element: Element<'a, M>, on: bool) -> Element<'a, M> {
    if !on {
        return element;
    }
    container(element).style(|_t: &iced::Theme| outline_style()).into()
}
