use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::*;

pub type HoverChange = Rc<dyn Fn(bool, &mut App)>;
pub type TimelineBounds = Rc<Cell<Option<Bounds<Pixels>>>>;

pub const TOOLBAR_HEIGHT: f32 = 36.;
const TOOLBAR_GAP: f32 = 4.;
const SLOT_HEIGHT: f32 = TOOLBAR_HEIGHT + 2. * TOOLBAR_GAP;

pub fn toolbar_slot(id: ElementId, hover: HoverChange, bar: impl IntoElement) -> Stateful<Div> {
    div()
        .id(id)
        .py(px(TOOLBAR_GAP))
        .block_mouse_except_scroll()
        .on_hover(move |hovered, _, cx| hover(*hovered, cx))
        .child(bar)
}

pub fn record_bounds(timeline: &TimelineBounds, top_inset: Pixels) -> impl IntoElement {
    let timeline = timeline.clone();
    canvas(
        move |bounds, _, _| timeline.set(Some(bounds)),
        |_, _, _, _| {},
    )
    .absolute()
    .top(top_inset)
    .left_0()
    .right_0()
    .bottom_0()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ToolbarSide {
    Above,
    Below,
    ViewportTop,
}

pub fn toolbar_side(anchor: Bounds<Pixels>, viewport: Bounds<Pixels>) -> ToolbarSide {
    let above_top = anchor.top() - px(SLOT_HEIGHT - TOOLBAR_GAP);
    let below_bottom = anchor.bottom() + px(SLOT_HEIGHT - TOOLBAR_GAP);
    if above_top >= viewport.top() {
        ToolbarSide::Above
    } else if below_bottom <= viewport.bottom() {
        ToolbarSide::Below
    } else {
        ToolbarSide::ViewportTop
    }
}

fn toolbar_offset(anchor: Bounds<Pixels>, viewport: Option<Bounds<Pixels>>) -> Pixels {
    let Some(viewport) = viewport else {
        return px(0.);
    };
    match toolbar_side(anchor, viewport) {
        ToolbarSide::Above => px(0.),
        ToolbarSide::Below => anchor.size.height + px(SLOT_HEIGHT),
        ToolbarSide::ViewportTop => viewport.top() - anchor.top() + px(SLOT_HEIGHT),
    }
}

/// The bar next to a bubble, so it covers no other message.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Beside {
    /// Width of the bar's hover slot.
    pub width: f32,
    /// Own bubbles sit on the right, so their free side is the left one.
    pub left_first: bool,
}

/// Where the bar moves from its place above the bubble, or `None` when neither side has room.
fn beside_offset(
    beside: Beside,
    anchor: Bounds<Pixels>,
    viewport: Bounds<Pixels>,
) -> Option<Point<Pixels>> {
    let width = px(beside.width);
    let left = (anchor.left() - width >= viewport.left()).then(|| -anchor.size.width);
    let right = (anchor.right() + width <= viewport.right()).then_some(width);
    let x = if beside.left_first {
        left.or(right)
    } else {
        right.or(left)
    }?;
    let slot = px(SLOT_HEIGHT);
    // Centred on a one-line bubble, at the top of a taller one.
    let wanted = if anchor.size.height <= slot * 2. {
        anchor.top() + (anchor.size.height - slot) / 2.
    } else {
        anchor.top() - px(TOOLBAR_GAP)
    };
    let top = wanted.min(viewport.bottom() - slot).max(viewport.top());
    Some(point(x, top - (anchor.top() - slot)))
}

pub fn placed_toolbar(
    toolbar: impl IntoElement,
    timeline: TimelineBounds,
    right_inset: f32,
    beside: Option<Beside>,
) -> impl IntoElement {
    PlacedToolbar {
        timeline,
        beside,
        overlay: div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(
                div()
                    .absolute()
                    .top(px(-SLOT_HEIGHT))
                    .right(px(right_inset))
                    .child(deferred(toolbar).with_priority(1)),
            )
            .into_any_element(),
    }
}

struct PlacedToolbar {
    timeline: TimelineBounds,
    beside: Option<Beside>,
    overlay: AnyElement,
}

impl Element for PlacedToolbar {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.overlay.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let timeline = self.timeline.get();
        let offset = self
            .beside
            .zip(timeline)
            .and_then(|(beside, viewport)| beside_offset(beside, bounds, viewport))
            .unwrap_or_else(|| point(px(0.), toolbar_offset(bounds, timeline)));
        window.with_element_offset(offset, |window| self.overlay.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.overlay.paint(window, cx);
    }
}

impl IntoElement for PlacedToolbar {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Beside, SLOT_HEIGHT, TOOLBAR_GAP, ToolbarSide, beside_offset, toolbar_offset, toolbar_side,
    };
    use gpui_kit::{Bounds, point, px, size};

    fn span(top: f32, bottom: f32) -> Bounds<gpui_kit::Pixels> {
        Bounds::new(point(px(0.), px(top)), size(px(400.), px(bottom - top)))
    }

    const VIEWPORT: (f32, f32) = (100., 600.);
    const BAR_ROOM: f32 = SLOT_HEIGHT - TOOLBAR_GAP;

    #[test]
    fn stays_above_with_room_below_the_viewport_top() {
        let viewport = span(VIEWPORT.0, VIEWPORT.1);
        let message = span(VIEWPORT.0 + BAR_ROOM, 300.);
        assert_eq!(toolbar_side(message, viewport), ToolbarSide::Above);
        assert_eq!(toolbar_offset(message, Some(viewport)), px(0.));
    }

    #[test]
    fn flips_below_when_the_bar_would_cross_the_viewport_top() {
        let viewport = span(VIEWPORT.0, VIEWPORT.1);
        let message = span(VIEWPORT.0 + BAR_ROOM - 1., 300.);
        assert_eq!(toolbar_side(message, viewport), ToolbarSide::Below);
        assert_eq!(
            toolbar_offset(message, Some(viewport)),
            message.size.height + px(SLOT_HEIGHT)
        );
    }

    #[test]
    fn sticks_to_the_viewport_top_when_neither_side_fits() {
        let viewport = span(VIEWPORT.0, VIEWPORT.1);
        let message = span(VIEWPORT.0 - 50., VIEWPORT.1 - BAR_ROOM + 1.);
        assert_eq!(toolbar_side(message, viewport), ToolbarSide::ViewportTop);
        let bar_top = message.top() - px(SLOT_HEIGHT) + toolbar_offset(message, Some(viewport));
        assert_eq!(bar_top, viewport.top());
    }

    /// Edges of the bar's slot for a bubble between `left` and `right`, in a 600 px timeline.
    fn slot_beside(left_first: bool, left: f32, right: f32, top: f32) -> Option<(f32, f32, f32)> {
        const WIDTH: f32 = 200.;
        let viewport = Bounds::new(point(px(0.), px(100.)), size(px(600.), px(500.)));
        let bubble = Bounds::new(point(px(left), px(top)), size(px(right - left), px(36.)));
        let beside = Beside {
            width: WIDTH,
            left_first,
        };
        let offset = beside_offset(beside, bubble, viewport)?;
        let slot_right = f32::from(bubble.right() + offset.x);
        let slot_top = f32::from(bubble.top() - px(SLOT_HEIGHT) + offset.y);
        Some((slot_right - WIDTH, slot_right, slot_top))
    }

    #[test]
    fn sits_on_the_free_side_of_the_bubble() {
        let top = 300. + (36. - SLOT_HEIGHT) / 2.;
        assert_eq!(slot_beside(true, 400., 600., 300.), Some((200., 400., top)));
        assert_eq!(slot_beside(false, 0., 250., 300.), Some((250., 450., top)));
        // No room on the preferred side: the other one.
        assert_eq!(slot_beside(true, 100., 300., 300.), Some((300., 500., top)));
        // A bubble too wide for either side keeps the bar above or below it.
        assert_eq!(slot_beside(true, 150., 600., 300.), None);
    }

    #[test]
    fn a_bar_beside_a_bubble_stays_inside_the_viewport() {
        assert_eq!(slot_beside(true, 400., 600., 80.).unwrap().2, 100.);
        let bottom = slot_beside(true, 400., 600., 590.).unwrap().2 + SLOT_HEIGHT;
        assert_eq!(bottom, 600.);
    }

    #[test]
    fn stays_above_without_measured_viewport() {
        assert_eq!(toolbar_offset(span(0., 100.), None), px(0.));
    }
}
