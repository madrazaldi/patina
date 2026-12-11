//! The queue panel: what plays next, reordered by dragging.

#[allow(unused_imports)]
use super::*;

// The queue panel ----------------------------------------------------------------

/// A queue entry being dragged to a new place.
#[derive(Clone)]
pub(super) struct DragEntry {
    pub(super) uid: u64,
    pub(super) title: SharedString,
}

impl Render for DragEntry {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_1p5()
            .rounded(px(6.))
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .shadow_md()
            .text_sm()
            .child(self.title.clone())
    }
}

/// Whether moving `uid` before `before` (`None` = the end) changes the order.
pub(super) fn moves(uids: &[u64], uid: u64, before: Option<u64>) -> bool {
    let Some(from) = uids.iter().position(|u| *u == uid) else { return false };
    let to = match before {
        None => uids.len(),
        Some(b) => match uids.iter().position(|u| *u == b) {
            Some(i) => i,
            None => return false,
        },
    };
    to != from && to != from + 1
}

/// The running play queue. Rows reorder by dragging. Only the rows in view are
/// built, so a queue of thousands costs the same as a short one.
pub(super) struct QueuePanel {
    pub(super) scroll: UniformListScrollHandle,
    /// Whether the playing entry has been scrolled into view since the panel opened.
    pub(super) placed: bool,
}

impl QueuePanel {
    pub(super) fn new() -> Self {
        Self { scroll: UniformListScrollHandle::new(), placed: false }
    }

    pub(super) fn drop_on(uids: Rc<[u64]>, before: Option<u64>) -> impl Fn(&DragEntry, &mut Window, &mut App) + 'static {
        move |d, _, cx| {
            if moves(&uids, d.uid, before) {
                edit(QueueCommand::Move { uid: d.uid, before }, cx);
            }
        }
    }

    /// One queue row. `uids` is the queue's order, shared by every row's drop target.
    pub(super) fn row(i: usize, entry: &patina_core::state::QueueItem, current: Option<usize>, uids: &Rc<[u64]>, tint: Hsla, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let (t, sub) = format::playing_lines(&entry.item);
        let playing = Some(i) == current;
        let past = current.is_some_and(|c| i < c);
        let uid = entry.uid;
        let square = format::shape_for(&entry.item) == format::Shape::Square;
        let drag = DragEntry { uid, title: t.clone().into() };
        h_flex()
            .id(("q-row", uid as usize))
            .group("q-row")
            .h(px(QUEUE_ROW))
            .flex_none()
            .gap_3()
            .pl_2()
            .pr(px(6.))
            .rounded(px(6.))
            .when(past, |d| d.opacity(0.45))
            .when(playing, |d| d.bg(theme.muted))
            .when(!playing, |d| d.cursor_pointer().hover(|s| s.bg(theme.muted.opacity(0.6))))
            .on_click(move |_, _, cx| {
                if !playing {
                    edit(QueueCommand::Jump { uid }, cx);
                }
            })
            .on_drag(drag, |d, _, _, cx| cx.new(|_| d.clone()))
            .drag_over::<DragEntry>(move |s, _, _, _| s.border_t_1().border_color(tint))
            .on_drop(Self::drop_on(uids.clone(), Some(uid)))
            .child(
                div()
                    .h_9()
                    .w(px(if square { 36. } else { 24. }))
                    .flex_none()
                    .rounded(px(4.))
                    .overflow_hidden()
                    .bg(theme.muted)
                    .children(art_of(entry.item.poster().or(entry.item.thumb.as_deref()), 48., 48., entry.item.server_id()).map(|i| i.size_full().object_fit(ObjectFit::Cover))),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(12.5)).truncate().when(playing, |d| d.font_medium()).child(t))
                    .child(div().text_xs().text_color(muted).truncate().child(sub)),
            )
            .child(
                h_flex()
                    .flex_none()
                    .items_center()
                    .gap_0p5()
                    .text_xs()
                    .text_color(muted)
                    .when(playing, |d| d.child(div().pr_1p5().child(Icon::new(IconName::AudioLines).size_4().text_color(tint))))
                    .when(!playing, |d| {
                        d.when_some(entry.item.duration, |d, ms| d.child(if entry.item.kind() == "track" { format::clock(ms) } else { format::duration(ms) }))
                            .child(
                                div().opacity(0.).group_hover("q-row", |s| s.opacity(1.)).child(
                                    Button::new(("q-remove", uid as usize))
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::X)
                                        .tooltip("Remove from queue")
                                        .text_color(muted)
                                        // The row underneath jumps to the entry on click; removing must not.
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            edit(QueueCommand::Remove { uid }, cx);
                                        }),
                                ),
                            )
                    }),
            )
            .into_any_element()
    }
}

/// Height of a queue row.
pub(super) const QUEUE_ROW: f32 = 48.;

impl Render for QueuePanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let s = store(cx).read(cx);
        let tint = s.tint();
        let Some(queue): Option<&QueueView> = s.queue.as_ref() else { return div().into_any_element() };
        let count = queue.items.len();
        let current = queue.items.iter().position(|q| Some(q.uid) == queue.current);
        let upcoming = current.map_or(count, |c| count - c - 1);
        if !self.placed && count > 0 {
            // Open with the playing entry near the top, one earlier entry above it.
            self.scroll.scroll_to_item(current.unwrap_or(0).saturating_sub(1), ScrollStrategy::Top);
            self.placed = true;
        }
        let uids: Rc<[u64]> = queue.items.iter().map(|q| q.uid).collect();
        let muted = theme.muted_foreground;
        let (shuffled, stop_after) = (queue.shuffled, queue.stop_after);

        let header = h_flex()
            .flex_none()
            .items_center()
            .gap_0p5()
            .py_1p5()
            .pr_1p5()
            .pl_4()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .text_xs()
                    .child(div().font_semibold().child("UP NEXT"))
                    .child(div().text_color(muted).child(format!("· {}", if upcoming > 0 { format::plural(upcoming as i64, "item") } else { "Nothing".into() }))),
            )
            .child(
                Button::new("q-shuffle")
                    .ghost()
                    .small()
                    .icon(IconName::Shuffle)
                    .tooltip(if shuffled { "Unshuffle" } else { "Shuffle" })
                    .text_color(if shuffled { tint } else { muted })
                    .on_click(move |_, _, cx| edit(QueueCommand::Shuffle { on: !shuffled }, cx)),
            )
            .child(
                Button::new("q-stop-after")
                    .ghost()
                    .small()
                    .icon(IconName::CircleStop)
                    .tooltip(if stop_after { "Keep playing after this" } else { "Stop after this" })
                    .text_color(if stop_after { tint } else { muted })
                    .on_click(move |_, _, cx| edit(QueueCommand::StopAfter { on: !stop_after }, cx)),
            );

        let row_uids = uids.clone();
        let list = uniform_list("queue-list", count, move |range, _, cx| {
            let s = store(cx).read(cx);
            let Some(queue) = s.queue.as_ref() else { return Vec::new() };
            let current = queue.items.iter().position(|q| Some(q.uid) == queue.current);
            range.filter_map(|i| Some(Self::row(i, queue.items.get(i)?, current, &row_uids, tint, cx))).collect()
        })
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0()
        .px_1()
        .pt_1();

        v_flex()
            .size_full()
            .min_h_0()
            .child(header)
            .when(count == 0, |d| d.child(div().p_6().text_sm().text_center().text_color(muted).child("The queue is empty.")))
            .when(count > 0, |d| d.child(list))
            .child(
                div()
                    .id("q-end")
                    .flex_none()
                    .h_4()
                    .mx_1()
                    .mb_1()
                    .drag_over::<DragEntry>(move |s, _, _, _| s.border_t_1().border_color(tint))
                    .on_drop(Self::drop_on(uids, None)),
            )
            .into_any_element()
    }
}
