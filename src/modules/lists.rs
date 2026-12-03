//! Pieces of a list that more than one page draws the same way: the dim row
//! that says what is still being looked for, and how many of a long run to
//! show before "Show N more".

use hyprforge_ui::density;
use hyprforge_ui::theme::{self, FontScale};
use hyprforge_ui::widgets::{hint_text, scaled_text, SettingRow};
use iced::widget::{column, container};
use iced::{Element, Length};

/// A row that only says something, quietly: "Looking for networks…", "No
/// networks found". No control, no hint, nothing to press — the last row of a
/// run, in the dim colour, level with the labels above it and as tall as the
/// least row.
///
/// `SettingRow` cannot draw this: its label is always the text colour, and the
/// dim label is `hyprforge-ui`'s own (`show_more_row` uses it). So the row is
/// built here from the same numbers a `SettingRow`'s label stands on — the
/// gutter and the row's 4 of padding — and a test pins its height to a row's.
pub(crate) fn dim_row<'a, M: 'a>(text: &str, scale: FontScale) -> Element<'a, M> {
    container(scaled_text(text.to_string(), density::ROW_TEXT_BASE, scale).color(theme::text_dim()))
        .width(Length::Fill)
        .height(Length::Fixed(density::setting_row_height(scale)))
        .align_y(iced::Alignment::Center)
        .padding(iced::Padding { left: label_left(scale), ..iced::Padding::ZERO })
        .into()
}

/// Where a row's label starts: the gutter and the row's 4 in Comfortable, and
/// Compact's 14 of padding (it has no gutter).
fn label_left(scale: FontScale) -> f32 {
    match density::active() {
        density::Density::Comfortable => density::row_gutter(scale) + scale.apply(4.0),
        density::Density::Compact => scale.apply(14.0),
    }
}

/// A dim line under a row's label, in the warning colour.
pub(crate) fn warning_hint<'a, M: 'a>(text: &str, scale: FontScale) -> Element<'a, M> {
    hint_text(text.to_string(), scale).color(theme::warning()).into()
}

/// A row's hint: whatever lines it has, one above the other.
pub(crate) fn stacked<'a, M: 'a>(lines: Vec<Element<'a, M>>) -> Option<Element<'a, M>> {
    match lines.len() {
        0 => None,
        1 => lines.into_iter().next(),
        _ => Some(column(lines).spacing(2.0).into()),
    }
}

/// A row that only says something: a label, nothing else.
pub(crate) fn plain_row<'a, M: 'a>(label: &str, scale: FontScale) -> Element<'a, M> {
    SettingRow::new(label.to_string(), scale).into()
}

/// How many of a run's `total` entries to draw: `first` of them until it is
/// expanded, all of them after. And how many that leaves for "Show N more".
pub(crate) fn shown_of(total: usize, first: usize, expanded: bool) -> (usize, usize) {
    let shown = if expanded { total } else { total.min(first) };
    (shown, total - shown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::testing::layout;
    use hyprforge_ui::widgets::SettingRow;

    #[test]
    fn a_dim_row_is_as_tall_as_the_least_row_and_starts_where_a_label_does() {
        // The density Settings runs in, where the gutter is part of the answer.
        density::init(density::Density::Comfortable);
        let scale = FontScale::default();
        let mut dim: Element<'_, ()> = dim_row("Looking for networks…", scale);
        let mut plain: Element<'_, ()> = SettingRow::new("Home-5G", scale).into();
        let (d, p) = (layout(&mut dim, 900.0), layout(&mut plain, 900.0));
        assert!((d.bounds().height - p.bounds().height).abs() < 0.5, "{} against {}", d.bounds().height, p.bounds().height);
        // And it starts where a label does: the first thing drawn in each is
        // the text, so the text's left edge is what is compared.
        let left = |node: &iced::advanced::layout::Node| -> f32 {
            fn leftmost(node: &iced::advanced::layout::Node, at: f32, best: &mut f32) {
                let here = at + node.bounds().x;
                // A leaf wide enough to be words, not the gutter's or the padding's space.
                if node.children().is_empty() && node.bounds().width > 30.0 {
                    *best = best.min(here);
                }
                for child in node.children() {
                    leftmost(child, here, best);
                }
            }
            let mut best = f32::MAX;
            leftmost(node, 0.0, &mut best);
            best
        };
        assert!((left(&d) - left(&p)).abs() < 0.5, "{} against {}", left(&d), left(&p));
    }

    #[test]
    fn a_run_shows_its_first_few_and_counts_the_rest_until_it_is_expanded() {
        assert_eq!(shown_of(9, 6, false), (6, 3));
        assert_eq!(shown_of(9, 6, true), (9, 0));
        assert_eq!(shown_of(4, 6, false), (4, 0), "a short run has nothing to show more of");
        assert_eq!(shown_of(0, 6, false), (0, 0));
    }
}
