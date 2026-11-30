//! Bridge between the Slint interpreter and the Wayland platform: compiles the user's shell,
//! turns its windows into layer surfaces or toplevels and feeds it data.

mod bridge;
mod compiler;
pub mod globals;
pub mod host;
pub mod ipc;
mod json;
pub mod library;
mod panel;
mod plugins;

pub use compiler::{Compilation, compile};
pub use host::ShellHost;
