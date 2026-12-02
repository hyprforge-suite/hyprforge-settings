//! What a module's tests share: asking a built view questions, and running
//! a task that was built against a mock.
//!
//! Compiled for tests only (`#[cfg(test)] mod testing;` in `mod.rs`).

use iced::advanced::layout::{Limits, Node};
use iced::advanced::widget::Tree;
use iced::{Element, Size, Task};

/// The layout of `element` at `width`.
pub(crate) fn layout<M>(element: &mut Element<'_, M>, width: f32) -> Node {
    let renderer = iced::Renderer::Secondary(iced_tiny_skia::Renderer::new(iced::Font::DEFAULT, iced::Pixels(14.0)));
    let mut tree = Tree::new(element.as_widget());
    element.as_widget_mut().layout(&mut tree, &renderer, &Limits::new(Size::ZERO, Size::new(width, 6000.0)))
}

/// Whether every part of `node` is inside the part it belongs to.
pub(crate) fn contained(node: &Node) -> bool {
    let (w, h) = (node.bounds().width, node.bounds().height);
    node.children().iter().all(|c| {
        let b = c.bounds();
        b.x >= -0.01 && b.y >= -0.01 && b.x + b.width <= w + 0.01 && b.y + b.height <= h + 0.01 && contained(c)
    })
}

/// Moves the pointer to `at`, presses the left button there and lets go.
pub(crate) fn press_at<M>(sim: &mut iced_test::Simulator<'_, M>, at: iced::Point) {
    use iced::mouse::{Button, Event};
    sim.point_at(at);
    let _ = sim.simulate([
        iced::Event::Mouse(Event::CursorMoved { position: at }),
        iced::Event::Mouse(Event::ButtonPressed(Button::Left)),
        iced::Event::Mouse(Event::ButtonReleased(Button::Left)),
    ]);
}

/// Where the row whose label is `label` is centred, down the page.
pub(crate) fn row_y<M>(sim: &mut iced_test::Simulator<'_, M>, label: &str) -> f32 {
    sim.find(label).unwrap_or_else(|_| panic!("a row labelled {label:?}")).bounds().center_y()
}

/// The widest any node in the tree is, among those no wider than `limit`.
pub(crate) fn widest_within(node: &Node, limit: f32) -> f32 {
    let own = if node.bounds().width <= limit + 0.01 { node.bounds().width } else { 0.0 };
    node.children().iter().map(|c| widest_within(c, limit)).fold(own, f32::max)
}

/// Runs `task` to its end and returns every message it sent, in order.
///
/// **Mock backends only. Never a task from `App`**: `App` holds the real
/// lazy backends, so running one of its tasks scans, connects, pairs or
/// toggles a radio on the machine the test runs on. An `App` test asserts
/// `task.units()` and stops there; this is for a module built on a
/// `MockBackend`, whose task can reach nothing but the mock.
///
/// Only `Action::Output` is kept. A widget operation, a clipboard or window
/// action has no one to act on here, and is dropped rather than pretended
/// to have happened — a test that needs to know one was asked for checks
/// `units()`. The task runs on its own current-thread runtime, so it needs
/// no `#[tokio::test]` around it, and a time-bounded wait inside it
/// (`tokio::time::timeout`) still works.
pub(crate) fn outputs<M: Send + 'static>(task: Task<M>) -> Vec<M> {
    use futures_util::StreamExt;
    let Some(mut stream) = iced_runtime::task::into_stream(task) else { return Vec::new() };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a current-thread runtime builds");
    runtime.block_on(async move {
        let mut sent = Vec::new();
        while let Some(action) = stream.next().await {
            if let iced_runtime::Action::Output(message) = action {
                sent.push(message);
            }
        }
        sent
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_run_against_a_mock_hands_back_the_messages_it_sent() {
        let sent = outputs(Task::batch([Task::done(1), Task::perform(async { 2 }, |n| n), Task::done(3)]));
        assert_eq!(sent.len(), 3, "every message the task sent is returned");
        for n in [1, 2, 3] {
            assert!(sent.contains(&n), "{n} is among them");
        }
        assert!(outputs(Task::<u8>::none()).is_empty(), "a task that sends nothing returns nothing");
    }
}
