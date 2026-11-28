//! The [`WindowAdapter`] trait implementation.

use i_slint_core::window::{InputMethodRequest, WindowAdapterInternal};
use slint::PhysicalSize;
use slint::platform::{PlatformError, Renderer, WindowAdapter, WindowProperties};

use super::WaylandWindow;

impl WaylandWindow {
    /// The focused text field's state while it wants the input method.
    pub(crate) fn input_method_field(&self) -> Option<i_slint_core::window::InputMethodProperties> {
        self.ime.borrow().clone()
    }
}

impl WindowAdapterInternal for WaylandWindow {
    fn input_method_request(&self, request: InputMethodRequest) {
        let props = match request {
            InputMethodRequest::Enable(props) | InputMethodRequest::Update(props) => Some(props),
            InputMethodRequest::Disable => None,
            _ => return,
        };
        crate::input::text_input::field_changed(&self.ctx, self, props.as_ref());
        *self.ime.borrow_mut() = props;
    }
}

impl WindowAdapter for WaylandWindow {
    fn window(&self) -> &slint::Window {
        &self.window
    }

    fn set_visible(&self, visible: bool) -> Result<(), PlatformError> {
        if visible {
            self.map()
        } else {
            self.unmap()
        }
        Ok(())
    }

    fn size(&self) -> PhysicalSize {
        let (w, h) = self.frame.logical_size.get();
        let scale = self.frame.scale.get();
        PhysicalSize::new(super::scale::physical(w, scale), super::scale::physical(h, scale))
    }

    fn renderer(&self) -> &dyn Renderer {
        self.renderer.as_slint()
    }

    fn internal(&self, _: i_slint_core::InternalToken) -> Option<&dyn WindowAdapterInternal> {
        Some(self)
    }

    fn request_redraw(&self) {
        self.frame.dirty.set(true);
    }

    fn update_window_properties(&self, properties: WindowProperties<'_>) {
        let title = properties.title().to_string();
        let constraints = properties.layout_constraints();
        let to_px = |s: slint::LogicalSize| (s.width.ceil() as u32, s.height.ceil() as u32);
        let preferred = to_px(constraints.preferred);
        let min = constraints.min.map(to_px);
        self.properties_changed(title, preferred, min);
    }
}
