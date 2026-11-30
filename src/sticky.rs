//! Sticky within its measured section, with matching hitboxes and no second scroll pane.
use std::{cell::Cell, rc::Rc};
use gpui_kit::{AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId, Pixels, ScrollHandle, Window, point, px};

pub fn shift(viewport_top: f32, preview_top: f32, preview_height: f32, section_bottom: f32) -> f32 {
    (viewport_top + 20.0 - preview_top).max(0.0).min((section_bottom - preview_top - preview_height).max(0.0))
}
pub struct Sticky {
    pub child: AnyElement,
    pub scroll: ScrollHandle,
    pub section: Rc<Cell<Option<Bounds<Pixels>>>>,
}
impl Element for Sticky {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> { None }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> { None }
    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }
    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) {
        let offset = self.section.get().map(|section| shift(self.scroll.bounds().top().into(), bounds.top().into(), bounds.size.height.into(), section.bottom().into())).unwrap_or(0.0);
        window.with_element_offset(point(px(0.0), px(offset)), |window| { self.child.prepaint(window, cx); });
    }
    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut (), _: &mut (), window: &mut Window, cx: &mut App) {
        self.child.paint(window, cx);
    }
}
#[cfg(test)]
mod tests {
    use super::shift;
    #[test]
    fn stays_in_flow_pins_then_leaves_with_its_section() {
        assert_eq!(shift(100.0, 200.0, 300.0, 1200.0), 0.0);
        assert_eq!(shift(100.0, -100.0, 300.0, 800.0), 220.0);
        assert_eq!(shift(100.0, -800.0, 300.0, 200.0), 700.0);
        assert_eq!(shift(100.0, -100.0, 900.0, 500.0), 0.0);
    }
}
