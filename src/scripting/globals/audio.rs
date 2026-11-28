//! The `Audio` global, backed by `pactl`.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::{Timer, TimerMode};
use slint_interpreter::Value;
use slintlu::audio::{AudioState, Device, DeviceKind, Pactl, SpectrumCapture, wave_path};

use super::worker::{run_action, spawn_watcher};
use crate::scripting::bridge::{
    bool_arg, list_value, number_arg, string, string_arg, struct_value,
};
use crate::scripting::{ShellHost, host};

fn device(d: Option<&Device>) -> Value {
    let d = d.cloned().unwrap_or_default();
    struct_value([
        ("name", string(&d.name)),
        ("description", string(&d.description)),
        ("volume", Value::Number(d.volume.into())),
        ("muted", Value::Bool(d.muted)),
    ])
}

fn publish(host: &ShellHost, state: &AudioState) {
    host.set_global("Audio", "output", device(state.output()));
    host.set_global("Audio", "input", device(state.input()));
    host.set_global("Audio", "outputs", list_value(state.outputs.iter().map(|d| device(Some(d)))));
    host.set_global("Audio", "inputs", list_value(state.inputs.iter().map(|d| device(Some(d)))));
}

/// Levels in Audio.spectrum.
const SPECTRUM_BANDS: usize = 48;

thread_local! {
    /// The recording whose levels are published (counting up), 0 while none is: a level the
    /// recording thread sent just before it was stopped must not overwrite the silence.
    static RECORDING: Cell<u64> = const { Cell::new(0) };
    static RECORDINGS: Cell<u64> = const { Cell::new(0) };
}

/// How long a call to Audio.watch-spectrum keeps listening.
const SPECTRUM_LEASE: Duration = Duration::from_secs(5);

/// Audio.watch-spectrum: who watches until when, and the recording while anyone does.
#[derive(Default)]
struct SpectrumWatch {
    owners: BTreeMap<String, Instant>,
    capture: Option<SpectrumCapture>,
    /// Ends lapsed watches while recording.
    expiry: Option<Timer>,
}

impl SpectrumWatch {
    /// Starts or stops recording to match who still watches.
    fn update(this: &Rc<RefCell<Self>>) {
        let mut watch = this.borrow_mut();
        let now = Instant::now();
        watch.owners.retain(|_, until| *until > now);
        if watch.owners.is_empty() {
            if watch.capture.take().is_some() {
                RECORDING.set(0);
                // This may run in the timer's own callback: stop it rather than drop it.
                if let Some(expiry) = &watch.expiry {
                    expiry.stop();
                }
                // Not borrowed while the windows hear of it: they may watch again.
                drop(watch);
                host::with(|host| publish_spectrum(host, &[0.0; SPECTRUM_BANDS]));
            }
            return;
        }
        if watch.capture.is_some() {
            return;
        }
        let recording = RECORDINGS.get() + 1;
        RECORDINGS.set(recording);
        RECORDING.set(recording);
        let started = SpectrumCapture::start(SPECTRUM_BANDS, move |levels| {
            host::post(move |host| {
                if RECORDING.get() == recording {
                    publish_spectrum(host, &levels);
                }
            });
        });
        match started {
            Ok(capture) => {
                watch.capture = Some(capture);
                let timer = Timer::default();
                let weak = Rc::downgrade(this);
                timer.start(TimerMode::Repeated, Duration::from_secs(1), move || {
                    if let Some(this) = weak.upgrade() {
                        Self::update(&this);
                    }
                });
                watch.expiry = Some(timer);
            }
            Err(e) => log::info!("audio: cannot record the output for its spectrum: {e}"),
        }
    }
}

fn publish_spectrum(host: &ShellHost, levels: &[f32]) {
    host.set_global(
        "Audio",
        "spectrum",
        list_value(levels.iter().map(|l| Value::Number(f64::from(*l)))),
    );
    host.set_global("Audio", "spectrum-wave", string(wave_path(levels, false)));
    host.set_global("Audio", "spectrum-reflection", string(wave_path(levels, true)));
}

fn watch_spectrum(host: &Rc<ShellHost>) {
    let watch = Rc::new(RefCell::new(SpectrumWatch::default()));
    host.on_callback(
        "Audio",
        "watch-spectrum",
        Rc::new(move |args| {
            let (Some(owner), Some(watching)) = (string_arg(args, 0), bool_arg(args, 1)) else {
                return Value::Void;
            };
            {
                let owners = &mut watch.borrow_mut().owners;
                if watching {
                    owners.insert(owner, Instant::now() + SPECTRUM_LEASE);
                } else {
                    owners.remove(&owner);
                }
            }
            SpectrumWatch::update(&watch);
            Value::Void
        }),
    );
}

/// Registers a callback that runs a pactl command off the UI thread.
fn action(
    host: &ShellHost,
    callback: &str,
    run: impl Fn(&[Value]) -> Option<Box<dyn FnOnce() -> std::io::Result<()> + Send>> + 'static,
) {
    host.on_callback(
        "Audio",
        callback,
        Rc::new(move |args| {
            if let Some(job) = run(args) {
                run_action("audio", job);
            }
            Value::Void
        }),
    );
}

pub fn install(host: &Rc<ShellHost>) {
    let Some(pactl) = Pactl::detect() else {
        log::info!("audio: no sound server reachable through pactl");
        host.set_global("Audio", "available", Value::Bool(false));
        return;
    };
    host.set_global("Audio", "available", Value::Bool(true));
    watch_spectrum(host);

    spawn_watcher("audio", move || {
        pactl.watch(&mut |state| {
            let state = state.clone();
            host::post(move |host| publish(host, &state));
        })
    });

    use DeviceKind::{Input, Output};
    action(host, "set-volume", move |a| {
        let v = number_arg(a, 0)? as f32;
        Some(Box::new(move || pactl.set_volume(Output, v)))
    });
    action(host, "set-input-volume", move |a| {
        let v = number_arg(a, 0)? as f32;
        Some(Box::new(move || pactl.set_volume(Input, v)))
    });
    action(host, "set-muted", move |a| {
        let muted = bool_arg(a, 0)?;
        Some(Box::new(move || pactl.set_muted(Output, muted)))
    });
    action(host, "toggle-muted", move |_| Some(Box::new(move || pactl.toggle_muted(Output))));
    action(host, "toggle-input-muted", move |_| Some(Box::new(move || pactl.toggle_muted(Input))));
    action(host, "set-default-output", move |a| {
        let name = string_arg(a, 0)?;
        Some(Box::new(move || pactl.set_default(Output, &name)))
    });
    action(host, "set-default-input", move |a| {
        let name = string_arg(a, 0)?;
        Some(Box::new(move || pactl.set_default(Input, &name)))
    });
}
