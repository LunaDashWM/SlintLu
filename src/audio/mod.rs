//! Audio devices and volume through `pactl`, which talks to both PipeWire (pipewire-pulse) and
//! PulseAudio, and the spectrum of what is playing through `parec`.

mod model;
mod pactl;
mod spectrum;

pub use model::{AudioState, Device, DeviceKind};
pub use pactl::Pactl;
pub use spectrum::{Analyzer, SpectrumCapture, lines_path, wave_path};
