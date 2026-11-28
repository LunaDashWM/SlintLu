//! `text-input-unstable-v3`: typing through an input method (fcitx5, IBus), for Chinese,
//! Japanese, Korean and every language a keyboard layout alone cannot type.
//!
//! Slint asks for the input method when a text field takes focus, with the field's text, cursor
//! and where the cursor is on screen (`input_method_request`). That goes to the compositor
//! whenever the window has the seat's text-input focus; the compositor passes it on to the
//! input method and sends back what it composes: pre-edit text shown in the field while
//! composing, then the committed text.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use i_slint_core::input::{InternalKeyEvent, KeyEventType};
use i_slint_core::items::InputType;
use i_slint_core::platform::InternalEvent;
use i_slint_core::window::InputMethodProperties;
use slint::platform::WindowEvent;
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::reexports::client::globals::GlobalList;
use smithay_client_toolkit::reexports::client::protocol::wl_seat::WlSeat;
use smithay_client_toolkit::reexports::client::{Connection, QueueHandle};
use smithay_client_toolkit::reexports::protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3::{self, ZwpTextInputManagerV3},
    zwp_text_input_v3::{self, ContentHint, ContentPurpose, ZwpTextInputV3},
};

use crate::core::context::Context;
use crate::core::state::State;
use crate::window::WaylandWindow;

/// The protocol's limit for the surrounding text.
const MAX_SURROUNDING: usize = 4000;

type ComposingListener = Rc<dyn Fn(bool)>;

thread_local! {
    static COMPOSING_LISTENERS: RefCell<Vec<ComposingListener>> = const { RefCell::new(Vec::new()) };
}

/// Calls `listener` whenever an input method starts or stops composing text (pre-edit text
/// showing in the focused field), e.g. so a field's placeholder can step aside.
pub fn on_composing_changed(listener: impl Fn(bool) + 'static) {
    COMPOSING_LISTENERS.with(|l| l.borrow_mut().push(Rc::new(listener)));
}

fn set_composing(text_input: &TextInput, composing: bool) {
    if text_input.composing.replace(composing) != composing {
        let listeners = COMPOSING_LISTENERS.with(|l| l.borrow().clone());
        listeners.iter().for_each(|listener| listener(composing));
    }
}

/// The bound `zwp_text_input_manager_v3` global.
pub(crate) struct TextInputManager {
    manager: ZwpTextInputManagerV3,
}

impl TextInputManager {
    pub fn bind(globals: &GlobalList, qh: &QueueHandle<State>) -> Option<Self> {
        match globals.bind::<ZwpTextInputManagerV3, State, NoManagerEvents>(
            qh,
            1..=1,
            NoManagerEvents,
        ) {
            Ok(manager) => Some(Self { manager }),
            Err(_) => {
                log::info!("text-input-v3 unavailable: text fields get no input method");
                None
            }
        }
    }
}

/// Creates the text input of the first seat, once.
pub(crate) fn add_seat(ctx: &Context, seat: &WlSeat, qh: &QueueHandle<State>) {
    let Some(manager) = &ctx.text_inputs else { return };
    let mut text_input = ctx.text_input.borrow_mut();
    if text_input.is_none() {
        *text_input = Some(Rc::new(TextInput {
            object: manager.manager.get_text_input(seat, qh, TextInputEvents),
            focus: RefCell::default(),
            enabled: Cell::default(),
            composing: Cell::default(),
            pending: RefCell::default(),
        }));
    }
}

/// What the compositor sent since the last `done`, applied together.
#[derive(Default)]
struct Pending {
    preedit: Option<(String, i32, i32)>,
    commit: Option<String>,
    delete: Option<(u32, u32)>,
}

/// The seat's text input and what it knows.
pub(crate) struct TextInput {
    object: ZwpTextInputV3,
    /// The window the compositor gave the text-input focus.
    focus: RefCell<Option<Weak<WaylandWindow>>>,
    /// Whether `enable` was committed for the focused window.
    enabled: Cell<bool>,
    /// Whether pre-edit text is showing.
    composing: Cell<bool>,
    pending: RefCell<Pending>,
}

impl TextInput {
    fn focused(&self) -> Option<Rc<WaylandWindow>> {
        self.focus.borrow().as_ref().and_then(Weak::upgrade)
    }
}

/// A window's text field asked for the input method or changed (`props`), or let it go
/// (`None`): tells the compositor when that window has the text-input focus.
pub(crate) fn field_changed(
    ctx: &Context,
    window: &WaylandWindow,
    props: Option<&InputMethodProperties>,
) {
    let text_input = ctx.text_input.borrow().clone();
    if let Some(text_input) = text_input
        && text_input.focused().is_some_and(|w| std::ptr::eq(Rc::as_ptr(&w), window))
    {
        text_input.send_state(props);
    }
}

impl TextInput {
    /// Sends the field's state (or disables the input method without one) and commits it.
    fn send_state(&self, props: Option<&InputMethodProperties>) {
        let text_input = &self.object;
        let Some(props) = props else {
            if self.enabled.replace(false) {
                text_input.disable();
                text_input.commit();
            }
            return;
        };
        if !self.enabled.replace(true) {
            text_input.enable();
        }
        let (text, cursor, anchor) = surrounding(
            &props.text,
            props.cursor_position,
            props.anchor_position.unwrap_or(props.cursor_position),
        );
        text_input.set_surrounding_text(text.to_string(), cursor as i32, anchor as i32);
        let (purpose, hint) = match props.input_type {
            InputType::Password => {
                (ContentPurpose::Password, ContentHint::SensitiveData | ContentHint::HiddenText)
            }
            InputType::Number => (ContentPurpose::Digits, ContentHint::None),
            InputType::Decimal => (ContentPurpose::Number, ContentHint::None),
            _ => (ContentPurpose::Normal, ContentHint::None),
        };
        text_input.set_content_type(hint, purpose);
        let (origin, size) = (props.cursor_rect_origin, props.cursor_rect_size);
        text_input.set_cursor_rectangle(
            origin.x.round() as i32,
            origin.y.round() as i32,
            size.width.round().max(1.0) as i32,
            size.height.round().max(1.0) as i32,
        );
        text_input.commit();
    }
}

/// The text around the cursor that fits the protocol's limit, with the cursor and anchor
/// (byte offsets) moved into it.
fn surrounding(text: &str, cursor: usize, anchor: usize) -> (&str, usize, usize) {
    if text.len() <= MAX_SURROUNDING {
        return (text, cursor.min(text.len()), anchor.min(text.len()));
    }
    let boundary_before = |mut i: usize| {
        while !text.is_char_boundary(i) {
            i -= 1;
        }
        i
    };
    let start = boundary_before(cursor.min(text.len()).saturating_sub(MAX_SURROUNDING / 2));
    let end = boundary_before((start + MAX_SURROUNDING).min(text.len()));
    let inside = |i: usize| i.clamp(start, end) - start;
    (&text[start..end], inside(cursor), inside(anchor))
}

/// Hands a composition step to Slint.
fn compose(window: &WaylandWindow, event: InternalKeyEvent) {
    window.slint_window().dispatch_event(WindowEvent::internal(InternalEvent::Key(event)));
}

/// Applies what arrived since the last `done`: removes text around the cursor, inserts the
/// committed text, then shows the new pre-edit text.
fn apply(window: &WaylandWindow, pending: Pending) {
    let replacement_range = pending.delete.map(|(before, after)| -(before as i32)..after as i32);
    let committed = pending.commit.is_some() || replacement_range.is_some();
    if committed {
        let mut event = InternalKeyEvent {
            event_type: KeyEventType::CommitComposition,
            replacement_range,
            ..Default::default()
        };
        event.key_event.text = pending.commit.unwrap_or_default().into();
        compose(window, event);
    }
    let (preedit, begin, end) = pending.preedit.unwrap_or_default();
    // A commit already cleared the pre-edit text.
    if !preedit.is_empty() || !committed {
        compose(
            window,
            InternalKeyEvent {
                event_type: KeyEventType::UpdateComposition,
                preedit_selection: (begin >= 0 && end >= begin).then_some(begin..end),
                preedit_text: preedit.into(),
                ..Default::default()
            },
        );
    }
}

/// User data of the text input: its state lives in the [`Context`], since user data must be
/// shareable between threads.
pub(crate) struct TextInputEvents;

impl Dispatch2<ZwpTextInputV3, State> for TextInputEvents {
    fn event(
        &self,
        state: &mut State,
        _: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
        // Not borrowed while Slint runs: it may ask for the input method again.
        let Some(text_input) = state.ctx.text_input.borrow().clone() else { return };
        let this = &*text_input;
        match event {
            zwp_text_input_v3::Event::Enter { surface } => {
                let window = state.ctx.find_window(&surface);
                *this.focus.borrow_mut() = window.as_ref().map(Rc::downgrade);
                this.enabled.set(false);
                if let Some(props) = window.and_then(|w| w.input_method_field()) {
                    this.send_state(Some(&props));
                }
            }
            zwp_text_input_v3::Event::Leave { .. } => {
                // The compositor disabled the input method; drop any unfinished composition.
                *this.pending.borrow_mut() = Pending::default();
                this.enabled.set(false);
                let window = this.focus.borrow_mut().take().and_then(|w| w.upgrade());
                if let Some(window) = window
                    && window.input_method_field().is_some()
                {
                    apply(&window, Pending::default());
                }
                set_composing(this, false);
            }
            zwp_text_input_v3::Event::PreeditString { text, cursor_begin, cursor_end } => {
                this.pending.borrow_mut().preedit =
                    Some((text.unwrap_or_default(), cursor_begin, cursor_end));
            }
            zwp_text_input_v3::Event::CommitString { text } => {
                this.pending.borrow_mut().commit = text;
            }
            zwp_text_input_v3::Event::DeleteSurroundingText { before_length, after_length } => {
                this.pending.borrow_mut().delete = Some((before_length, after_length));
            }
            zwp_text_input_v3::Event::Done { .. } => {
                let pending = std::mem::take(&mut *this.pending.borrow_mut());
                let composing = pending.preedit.as_ref().is_some_and(|(text, ..)| !text.is_empty());
                if let Some(window) = this.focused() {
                    apply(&window, pending);
                }
                set_composing(this, composing);
            }
            _ => {}
        }
    }
}

/// The manager sends no events.
pub(crate) struct NoManagerEvents;

impl Dispatch2<ZwpTextInputManagerV3, State> for NoManagerEvents {
    fn event(
        &self,
        _: &mut State,
        _: &ZwpTextInputManagerV3,
        _: zwp_text_input_manager_v3::Event,
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surrounding_text_fits_the_limit_around_the_cursor() {
        assert_eq!(surrounding("abc", 1, 3), ("abc", 1, 3));
        let long = "字".repeat(3000);
        let (text, cursor, anchor) = surrounding(&long, 4500, 4500);
        assert!(text.len() <= MAX_SURROUNDING);
        assert!(text.is_char_boundary(cursor));
        assert_eq!(cursor, anchor);
        assert!(long[..4500].ends_with(&text[..cursor]));
    }
}
