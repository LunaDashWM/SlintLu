//! The object Wayland events are dispatched to. The individual protocol handlers live next to
//! the feature they implement (`input`, `output`, `shell`, `core::compositor`).

use std::rc::{Rc, Weak};

use smithay_client_toolkit::output::OutputState;
use smithay_client_toolkit::reexports::calloop::LoopHandle;
use smithay_client_toolkit::reexports::client::QueueHandle;
use smithay_client_toolkit::reexports::client::globals::GlobalList;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::SeatState;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_dispatch2, delegate_registry, registry_handlers};
use smithay_client_toolkit::activation::ActivationHandler;

use super::context::Context;
use crate::input::SeatDevices;
use crate::window::WaylandWindow;
use crate::dbus::file_chooser::{self, ChooseRequest};

pub(crate) struct State {
    pub ctx: Rc<Context>,
    pub registry_state: RegistryState,
    pub seat_state: SeatState,
    pub output_state: OutputState,
    pub loop_handle: LoopHandle<'static, State>,
    /// A second `wl_shm` binding, only used to receive format events.
    shm: Shm,
    pub devices: SeatDevices,
    pub keyboard_focus: Option<Weak<WaylandWindow>>,
    /// The window the keyboard left, until it is known where it went.
    pub keyboard_left: Option<Weak<WaylandWindow>>,
    pub modifier_keys: crate::input::ModifierKeys,
    pub quit: bool,
}

impl State {
    pub fn new(
        ctx: Rc<Context>,
        globals: &GlobalList,
        qh: &QueueHandle<Self>,
        loop_handle: LoopHandle<'static, State>,
    ) -> Self {
        Self {
            registry_state: RegistryState::new(globals),
            seat_state: SeatState::new(globals, qh),
            output_state: OutputState::new(globals, qh),
            shm: Shm::bind(globals, qh).expect("wl_shm was bound before"),
            devices: SeatDevices::new(globals, qh),
            ctx,
            loop_handle,
            keyboard_focus: None,
            keyboard_left: None,
            modifier_keys: Default::default(),
            quit: false,
        }
    }
}

impl ShmHandler for State {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ActivationHandler for State {
    type RequestUdata = ChooseRequest;

    fn new_token(
        &mut self,
        token: String,
        data: &smithay_client_toolkit::activation::RequestData<Self::RequestUdata>,
    ) {
        let mut options = data.udata.options.clone();
        options.activation_token = Some(token);
        let on_selected = data.udata.on_selected.clone();
        std::thread::spawn(move || file_chooser::answer(&options, &*on_selected));
    }
}

impl ProvidesRegistryState for State {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

delegate_registry!(State);
delegate_dispatch2!(State);
