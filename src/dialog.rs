//! Settings hosts one dialog: the shell's side of `hyprforge_ui`'s
//! `FormDialog`.
//!
//! The owner's rule is that anything more than a switch or a dropdown opens
//! a card over the page. What the card says is the page's module's business
//! — it answers `dialog(&self, scale, names)` with an [`OpenDialog`] while
//! one of its dialogs is open. What this file and `main.rs` own is everything
//! around it: which module is asked (only the module whose page is on
//! screen), that the card is stacked over the whole window through
//! `dialog_host` (always — never a window that swaps itself for a stack when
//! a dialog opens, which scrambles the page's scroll and field state), what
//! the keys mean while it is open, and which row is outlined when it closes.
//!
//! One dialog at a time, and nothing beneath it can be pressed. Escape,
//! Cancel and a press on the dim layer all cancel and ask nothing more —
//! not even with text typed: the dialog was the whole edit. Enter does the
//! verb when it can be pressed, and does nothing otherwise.
//!
//! Nothing here reads or logs a keystroke: a dialog may hold a password.
//! The key grammar reads `key` only to recognise Escape and Enter, which
//! produce no text a dialog would want.

use crate::Message;
use hyprforge_ui::theme::FontScale;
use hyprforge_ui::widgets::FormDialog;
use iced::Element;

/// A module's open dialog, in the module's own messages.
///
/// `escape` is what Escape sends. It is the dialog's own cancel unless the
/// dialog has something to end first (a shortcut being recorded ends its
/// recording on the first Escape, and only a second one cancels).
pub(crate) struct OpenDialog<'a, M> {
    pub(crate) card: FormDialog<'a, M>,
    pub(crate) escape: M,
}

impl<'a, M: Clone + 'a> OpenDialog<'a, M> {
    /// `card`, whose Escape is its cancel.
    pub(crate) fn new(card: FormDialog<'a, M>) -> Self {
        let escape = card.cancel_message();
        OpenDialog { card, escape }
    }

    /// Into the shell's messages, with the card drawn for a pane `pane`
    /// wide: the card as an element, and the three messages the shell wires
    /// to the dim layer, Escape and Enter.
    pub(crate) fn into_shell(
        self,
        pane: f32,
        scale: FontScale,
        wrap: impl Fn(M) -> Message + Clone + 'a,
    ) -> Opened<'a> {
        let dismiss = wrap(self.card.cancel_message());
        let confirm = self.card.confirm_message().map(&wrap);
        let escape = wrap(self.escape);
        let card: Element<'a, Message> = self.card.view(pane, scale).map(wrap);
        Opened { card, dismiss, escape, confirm }
    }
}

/// An open dialog as the shell sees it.
pub(crate) struct Opened<'a> {
    pub(crate) card: Element<'a, Message>,
    /// A press on the dim layer.
    pub(crate) dismiss: Message,
    /// Escape.
    pub(crate) escape: Message,
    /// Enter, while the verb can be pressed.
    pub(crate) confirm: Option<Message>,
}

/// What an open dialog's closing says about the row it came from: the row
/// the shell outlines for a moment, because iced 0.14 cannot give focus
/// back to a row (buttons take none) and the outline is how a person sees
/// where they are again. `message` is what closed the dialog; the answer is
/// the message that outlines.
///
/// `None` for a close that leaves nothing to point at.
pub(crate) fn reveal_after(message: &Message) -> Option<Message> {
    use crate::modules::bluetooth::{Message as Bluetooth, Row as BluetoothRow};
    use crate::modules::displays::{DisplayRow, Message as Displays};
    use crate::modules::input::Message as Input;
    use crate::modules::gesture_form;
    use crate::modules::kb_layouts as kb;
    use crate::modules::session::Message as Session;
    use crate::modules::network::{Message as Network, Row};
    match message {
        // Joining a network: closed by Cancel (Escape and the dim send it
        // too) or by success, either way the row it was about is outlined —
        // after a success, the network that is now the connected row.
        Message::Network(Network::JoinCancel | Network::Connected(Ok(()))) => {
            Some(Message::Network(Network::Highlight(Row::Joined)))
        }
        // Pairing: closed by Cancel (Escape and the dim send it too), by Pair
        // or Allow when nothing more is coming, or by the pairing succeeding —
        // the device is outlined, now in the paired list. The shell asks only
        // when a dialog was open and is not any more, so a Pair that leaves
        // "Pairing…" up outlines nothing.
        Message::Bluetooth(
            Bluetooth::PairingCancelled(..) | Bluetooth::PairingAccepted(..) | Bluetooth::Paired(_, Ok(())),
        ) => Some(Message::Bluetooth(Bluetooth::Highlight(BluetoothRow::Asked))),
        // Add a layout: Cancel (Escape and the dim send it too) outlines the row
        // that opened it, Add outlines the layout it added.
        Message::Input(Input::Keyboard(kb::Edit::Cancel)) => Some(Message::Input(Input::Highlight(kb::ROW_ADD))),
        Message::Input(Input::Keyboard(kb::Edit::Confirm)) => Some(Message::Input(Input::Highlight(kb::ROW_NEWEST))),
        // A gesture's dialog: Cancel (Escape and the dim send it too) and Remove
        // leave the row it came from outlined; Add or Save, the gesture it put in
        // the draft.
        Message::Session(Session::Gesture(gesture_form::Edit::Cancel | gesture_form::Edit::Confirm | gesture_form::Edit::Remove)) => {
            Some(Message::Session(Session::Highlight(gesture_form::GestureRow::Closed)))
        }
        // A saved layout's dialog: Cancel (Escape and the dim send it too) and a
        // Rename that worked leave its row outlined. Forget leaves no row to point at.
        Message::Displays(Displays::RenameCancelled | Displays::Renamed(Ok(()))) => {
            Some(Message::Displays(Displays::Highlight(DisplayRow::Closed)))
        }
        #[cfg(test)]
        Message::Stub(stub::StubMessage::Cancel | stub::StubMessage::Confirm) => {
            Some(Message::Stub(stub::StubMessage::Highlight))
        }
        _ => None,
    }
}

/// A page with a dialog, for the tests of what is around one: the shell has
/// no module with a real dialog until the first section pass opens one.
#[cfg(test)]
pub(crate) mod stub {
    use super::OpenDialog;
    use crate::places::Page;
    use hyprforge_ui::density::ControlWidth;
    use hyprforge_ui::theme::FontScale;
    use hyprforge_ui::widgets::{text_field, FormDialog, SettingRow};

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) enum StubMessage {
        Open,
        Cancel,
        Confirm,
        /// Text typed into the dialog's one field.
        Typed(String),
        /// The row the dialog came from is outlined.
        Highlight,
    }

    /// A dialog that belongs to `page`, with one field and a verb that can
    /// be pressed once the field holds something.
    #[derive(Debug, Default)]
    pub(crate) struct StubDialog {
        pub(crate) page: Option<Page>,
        pub(crate) open: bool,
        pub(crate) typed: String,
        /// What the verb may be pressed for, whatever is typed.
        pub(crate) always_confirmable: bool,
        pub(crate) cancelled: u32,
        pub(crate) confirmed: u32,
        pub(crate) highlighted: bool,
    }

    impl StubDialog {
        pub(crate) fn on(page: Page) -> Self {
            StubDialog { page: Some(page), ..StubDialog::default() }
        }

        pub(crate) fn update(&mut self, message: StubMessage) {
            match message {
                StubMessage::Open => self.open = true,
                StubMessage::Cancel => {
                    self.open = false;
                    self.typed.clear();
                    self.cancelled += 1;
                }
                StubMessage::Confirm => {
                    if self.can_confirm() {
                        self.open = false;
                        self.typed.clear();
                        self.confirmed += 1;
                    }
                }
                StubMessage::Typed(typed) => self.typed = typed,
                StubMessage::Highlight => self.highlighted = true,
            }
        }

        fn can_confirm(&self) -> bool {
            self.always_confirmable || !self.typed.is_empty()
        }

        pub(crate) fn dialog(&self, scale: FontScale) -> Option<OpenDialog<'_, StubMessage>> {
            if !self.open {
                return None;
            }
            let card = FormDialog::new("Add a thing", StubMessage::Cancel)
                .row(
                    SettingRow::new("Name", scale)
                        .control(text_field("Name", &self.typed, ControlWidth::M, scale).on_input(StubMessage::Typed)),
                )
                .verb("Add", self.can_confirm().then_some(StubMessage::Confirm));
            Some(OpenDialog::new(card))
        }
    }
}
