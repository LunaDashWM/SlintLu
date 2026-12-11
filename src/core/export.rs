//! `xdg-foreign-unstable-v2`: a portal dialog opened from a panel becomes that panel's dialog.
//!
//! The panel is exported and its handle passed to the portal as the parent window, so the
//! compositor shows the dialog above the panel and lets it have the keyboard. Only LunaDash
//! (KrakenWX) accepts layer surfaces here; other compositors end the connection for it, so
//! the exporter is bound there alone.

use std::sync::{Arc, Mutex};

use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::reexports::client::globals::GlobalList;
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::reexports::client::{Connection, QueueHandle};
use smithay_client_toolkit::reexports::protocols::xdg::foreign::zv2::client::{
    zxdg_exported_v2::{self, ZxdgExportedV2},
    zxdg_exporter_v2::{self, ZxdgExporterV2},
};

use super::state::State;
use crate::compositors::Compositor;
use crate::dbus::file_chooser::{self, ChooseRequest};
use crate::window::scale::NoEvents;

/// The bound `zxdg_exporter_v2` global.
pub(crate) struct Exporter {
    exporter: ZxdgExporterV2,
}

/// A file chooser waiting for its panel's handle.
struct Exporting(Mutex<Option<ChooseRequest>>);

impl Exporter {
    pub fn bind(globals: &GlobalList, qh: &QueueHandle<State>) -> Option<Self> {
        if Compositor::detect() != Compositor::LunaDash {
            return None;
        }
        globals
            .bind::<ZxdgExporterV2, State, NoEvents>(qh, 1..=1, NoEvents)
            .ok()
            .map(|exporter| Self { exporter })
    }

    /// Exports `panel`, then asks for the file with the panel as the dialog's parent. The
    /// export lasts until the dialog answers.
    pub fn choose_over(&self, panel: &WlSurface, qh: &QueueHandle<State>, request: ChooseRequest) {
        self.exporter.export_toplevel(panel, qh, Exporting(Mutex::new(Some(request))));
    }
}

impl Dispatch2<ZxdgExportedV2, State> for Exporting {
    fn event(
        &self,
        state: &mut State,
        exported: &ZxdgExportedV2,
        event: zxdg_exported_v2::Event,
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
        let zxdg_exported_v2::Event::Handle { handle } = event else { return };
        let Some(mut request) = self.0.lock().ok().and_then(|mut r| r.take()) else { return };
        request.options.parent_window = format!("wayland:{handle}");
        let export = Mutex::new(Some(exported.clone()));
        let answered = request.on_selected.clone();
        request.on_selected = Arc::new(move |path| {
            if let Some(export) = export.lock().ok().and_then(|mut e| e.take()) {
                export.destroy();
            }
            answered(path);
        });
        file_chooser::activate(&state.ctx, request);
    }
}

impl Dispatch2<ZxdgExporterV2, State> for NoEvents {
    fn event(
        &self,
        _: &mut State,
        _: &ZxdgExporterV2,
        _: zxdg_exporter_v2::Event,
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
    }
}
