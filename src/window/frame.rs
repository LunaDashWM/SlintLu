//! Frame pacing: draw only when something changed and the compositor is ready for a frame.

use std::time::{Duration, Instant};

use smithay_client_toolkit::compositor::FrameCallbackData;

use super::WaylandWindow;
use crate::shell::config::SurfaceRole;

/// Frames slower than this are reported (at debug level), to find what drops frames.
const SLOW_FRAME: Duration = Duration::from_millis(12);

impl WaylandWindow {
    pub(crate) fn render_if_needed(&self) {
        let frame = &self.frame;
        if !frame.shown.get() || !frame.configured.get() || frame.frame_pending.get() {
            return;
        }
        if !frame.dirty.replace(false) {
            return;
        }
        let (w, h) = frame.logical_size.get();
        let scale = frame.scale.get();
        let (pw, ph) = (super::scale::physical(w, scale), super::scale::physical(h, scale));
        if pw == 0 || ph == 0 {
            return;
        }

        // Double-buffered state, applied by the renderer's commit: with a viewport the buffer
        // is mapped onto the logical size; otherwise integer buffer scaling.
        match &self.scaling {
            Some(scaling) => {
                self.wl_surface.set_buffer_scale(1);
                scaling.viewport.set_destination(w as i32, h as i32);
            }
            None => self.wl_surface.set_buffer_scale(scale.round().max(1.0) as i32),
        }
        self.wl_surface.frame(&self.ctx.qh, FrameCallbackData(self.wl_surface.clone()));
        frame.frame_pending.set(true);

        let started = Instant::now();
        if let Err(e) = self.renderer.render(&self.ctx, &self.wl_surface, pw, ph) {
            log::error!("rendering failed: {e}");
            frame.frame_pending.set(false);
        }
        let took = started.elapsed();
        if took > SLOW_FRAME && log::log_enabled!(log::Level::Debug) {
            let name = match &*self.role.borrow() {
                SurfaceRole::Layer(config) => config.namespace.clone(),
                SurfaceRole::Toplevel { app_id } => app_id.clone(),
                SurfaceRole::Lock { .. } => "lock".into(),
            };
            log::debug!(
                "slow frame: {:.1} ms for {name} ({pw}×{ph}, {})",
                took.as_secs_f64() * 1000.0,
                self.renderer.kind()
            );
        }
    }

    /// Lays out a hidden layer window at the size it will have on its output and lets the
    /// renderer draw it once off screen (see [`crate::render::WindowRenderer::warm_up`]), so
    /// showing it later does not start with a long frame. Does nothing for shown windows.
    pub fn warm_up(&self) {
        if self.frame.shown.get() {
            return;
        }
        let SurfaceRole::Layer(config) = self.role.borrow().clone() else { return };
        let outputs = self.ctx.outputs.borrow();
        let Some((output, _)) =
            outputs.iter().find(|(info, _)| config.output.is_none_or(|id| info.id == id))
        else {
            return;
        };
        let output_scale = output.scale_factor.max(1) as f32;
        let (pref_w, pref_h) = self.frame.preferred_size.get();
        let m = config.margins;
        let width = if config.anchors.stretches_horizontally() {
            (output.width - m.left - m.right).max(1) as u32
        } else {
            pref_w
        };
        let height = if config.anchors.stretches_vertically() {
            (output.height - m.top - m.bottom).max(1) as u32
        } else {
            pref_h
        };
        drop(outputs);
        if width == 0 || height == 0 {
            return;
        }
        // Before its first map the window has not heard its scale yet: take the output's.
        if !self.frame.configured.get() {
            self.apply_scale(output_scale);
        }
        if self.frame.logical_size.replace((width, height)) != (width, height) {
            self.dispatch(slint::platform::WindowEvent::Resized {
                size: slint::LogicalSize::new(width as f32, height as f32),
            });
        }
        let scale = self.frame.scale.get();
        let (pw, ph) =
            (super::scale::physical(width, scale), super::scale::physical(height, scale));
        let started = Instant::now();
        match self.renderer.warm_up(pw, ph) {
            Ok(true) => log::debug!(
                "warmed up {} in {:.1} ms",
                config.namespace,
                started.elapsed().as_secs_f64() * 1000.0
            ),
            Ok(false) => {}
            Err(e) => log::debug!("cannot warm up {}: {e}", config.namespace),
        }
    }

    pub(crate) fn frame_done(&self) {
        self.frame.frame_pending.set(false);
        if self.window.has_active_animations() {
            self.frame.dirty.set(true);
        }
    }
}
