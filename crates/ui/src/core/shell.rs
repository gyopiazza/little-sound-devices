//! Iced editor shell configured for low-CPU plugin operation.
//!
//! wgpu only: `always_redraw` stays off so idle ticks skip the GPU present,
//! and the poll timer runs at `1/64` s (matching `iced_baseview`'s default)
//! so clicks and the first playback frame are never delayed.

use std::sync::Arc;
use std::time::Duration;

use nice_plug::editor::dpi::LogicalSize;
use nice_plug::prelude::ResizeHint;
use nice_plug_iced::iced::{self, Element, PollSubNotifier, Renderer, Subscription, Task, Theme};
use nice_plug_iced::{
    IcedEditor, IcedEditorState, IcedNiceContext, IcedNiceSettings, PersistentState, application,
    create_iced_editor,
};

/// Frame clock. Published `iced_baseview` paints when this timer fires, and a
/// slower interval delays clicks and the first playback frame. `1/64` s is that
/// crate's own default. A tick with nothing queued skips the GPU present.
pub const POLL: Duration = Duration::from_nanos(1_000_000_000 / 64);

pub type EditorState = IcedEditorState;
pub type Repaint = PollSubNotifier;
pub type PluginEditor = IcedEditor;

pub fn new_state(size: LogicalSize<f32>) -> Arc<EditorState> {
    EditorState::from_size(size, 1.0)
}

pub fn new_repaint() -> Repaint {
    Repaint::new()
}

#[inline]
pub fn is_open(state: &EditorState) -> bool {
    state.is_open()
}

#[inline]
pub fn request_repaint(repaint: &Repaint) {
    repaint.notify();
}

/// Open an iced plugin editor with low-CPU defaults:
/// - `always_redraw = false`
/// - `poll_interval = POLL` (`1/64` s)
/// - `antialiasing = true`
/// - `theme = Theme::Dark`
#[allow(clippy::too_many_arguments)]
pub fn open_editor<P, State, Message, Boot, Update, View, Sub, StyleFn>(
    state: Arc<EditorState>,
    persistent: P,
    repaint: Repaint,
    title: &str,
    resize: ResizeHint,
    boot: Boot,
    update: Update,
    view: View,
    subscription: Sub,
    style: StyleFn,
) -> Option<PluginEditor>
where
    P: Send + 'static,
    State: Send + 'static,
    Message: Send + 'static,
    Boot: Fn(PersistentState<P>, IcedNiceContext, Repaint) -> (State, Task<Message>)
        + Clone
        + Send
        + Sync
        + 'static,
    Update: Fn(&mut State, Message) -> Task<Message> + Clone + Send + Sync + 'static,
    View: for<'a> Fn(&'a State) -> Element<'a, Message, Theme, Renderer>
        + Clone
        + Send
        + Sync
        + 'static,
    Sub: Fn(&State) -> Subscription<Message> + Clone + Send + Sync + 'static,
    StyleFn: Fn(&State, &Theme) -> iced::theme::Style + Clone + Send + Sync + 'static,
{
    let repaint_for_boot = repaint.clone();
    create_iced_editor(
        state,
        persistent,
        repaint,
        IcedNiceSettings::new()
            .with_tile(title)
            .with_resize_hint(resize)
            .with_always_redraw(false)
            .with_poll_interval(POLL),
        move |persistent, ctx| {
            let repaint = repaint_for_boot.clone();
            let boot = boot.clone();
            let update = update.clone();
            let view = view.clone();
            let subscription = subscription.clone();
            let style = style.clone();
            let program = application(
                persistent,
                ctx,
                move |persistent, ctx| boot(persistent, ctx, repaint.clone()),
                update,
                view,
            )
            .antialiasing(true)
            .theme(Theme::Dark)
            .style(style)
            .subscription(subscription)
            .run();
            Ok(program)
        },
    )
}
