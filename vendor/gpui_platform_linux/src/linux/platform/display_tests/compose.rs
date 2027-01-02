//! Observe the edits delivered to a focused text client, not the keyboard
//! events used to produce them. Ranges in this interface count UTF-16 units.
use super::{open_window, press_keys};
use futures::{StreamExt, channel::mpsc};
use gpui::{
    App, AsyncApp, Bounds, FocusHandle, InputHandler, Pixels, Point, UTF16Selection, Window,
    canvas, div, point, prelude::*, px,
};

use std::{cell::RefCell, ops::Range, rc::Rc};

#[derive(Debug, PartialEq)]
enum Edit {
    Mark {
        replacement: Option<Range<usize>>,
        text: String,
        selection: Option<Range<usize>>,
    },
    Commit(Option<Range<usize>>, String),
    Unmark,
}

#[derive(Clone)]
struct Client {
    edits: mpsc::UnboundedSender<Edit>,
    marked: Rc<RefCell<Option<Range<usize>>>>,
}

impl InputHandler for Client {
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut App,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(&mut self, _: &mut Window, _: &mut App) -> Option<Range<usize>> {
        self.marked.borrow().clone()
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        replacement: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        _: &mut Window,
        _: &mut App,
    ) {
        let start = replacement.as_ref().map_or(0, |range| range.start);
        self.marked
            .replace(Some(start..start + text.encode_utf16().count()));
        let _ = self.edits.unbounded_send(Edit::Mark {
            replacement,
            text: text.into(),
            selection,
        });
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        _: &mut App,
    ) {
        self.marked.take();
        let _ = self.edits.unbounded_send(Edit::Commit(range, text.into()));
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut App) {
        self.marked.take();
        let _ = self.edits.unbounded_send(Edit::Unmark);
    }

    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<String> {
        None
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<Bounds<Pixels>> {
        None
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<usize> {
        None
    }
}

struct TextField {
    focus: FocusHandle,
    client: Client,
}

impl Render for TextField {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let focus = self.focus.clone();
        let client = self.client.clone();
        div().size_full().track_focus(&self.focus).child(
            canvas(
                |_, _, _| (),
                move |_, _, window, cx| {
                    window.handle_input(&focus, client, cx);
                },
            )
            .size_full(),
        )
    }
}

async fn field(
    cx: &mut AsyncApp,
) -> (gpui::WindowHandle<TextField>, mpsc::UnboundedReceiver<Edit>) {
    let (edits, received) = mpsc::unbounded();
    let handle = open_window(cx, point(px(40.), px(40.)), move |focus| TextField {
        focus,
        client: Client {
            edits,
            marked: Rc::default(),
        },
    })
    .await;
    (handle, received)
}

pub(super) async fn check(cx: &mut AsyncApp) {
    let (handle, mut edits) = field(cx).await;
    press_keys(handle, &["dead_acute", "e"], cx).await;
    {
        let edit = edits.next().await.unwrap();
        let Edit::Mark {
            text,
            replacement: None,
            ..
        } = edit
        else {
            panic!("expected an acute accent preedit, got {edit:?}");
        };
        assert_eq!(text, "´");
    }
    assert_eq!(edits.next().await, Some(Edit::Commit(None, "é".into())));
    assert!(
        handle
            .update(cx, |field, _, _| field.client.marked.borrow().is_none())
            .unwrap()
    );

    if cx.update(|cx| cx.compositor_name() == "X11") {
        let id = super::x11_window(handle, cx);
        let status = async_process::Command::new("xdotool")
            .args(["mousemove", "--window", &id, "60", "60"])
            .args(["key", "dead_acute"])
            .status()
            .await
            .unwrap();
        assert!(status.success());
        assert!(matches!(edits.next().await, Some(Edit::Mark { .. })));
        assert!(!cx.update(|cx| cx.is_cursor_visible()));
        let status = async_process::Command::new("xdotool")
            .args(["mousemove", "--window", &id, "80", "80", "click", "1"])
            .status()
            .await
            .unwrap();
        assert!(status.success());
        assert_eq!(edits.next().await, Some(Edit::Commit(None, "´".into())));
        assert!(cx.update(|cx| cx.is_cursor_visible()));
    }
}
