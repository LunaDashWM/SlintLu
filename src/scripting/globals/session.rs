//! The `Session` global: locking with a shell-defined lock screen and unlocking with PAM.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use slint::{Image, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode};
use slint_interpreter::Value;
use slintlu::dbus::accounts;
use slintlu::dbus::power::{Power, SessionEvent};
use slintlu::security::{self, LockEvent};

use super::worker::spawn_watcher;
use crate::scripting::bridge::{bool_arg, number_arg, string, string_arg};
use crate::scripting::{ShellHost, host};

thread_local! {
    static AUTHENTICATING: Cell<bool> = const { Cell::new(false) };
    static LOCK_BEFORE_SLEEP: Cell<bool> = const { Cell::new(true) };
    // How long the shell animates before the session locks, and before it unlocks.
    static TRANSITIONS: Cell<(Duration, Duration)> =
        const { Cell::new((Duration::ZERO, Duration::ZERO)) };
    static UNLOCKING: Cell<bool> = const { Cell::new(false) };
    // Locks or unlocks once the shell has animated; another request takes its place.
    static PENDING: Timer = Timer::default();
}

/// The longest the shell may animate before locking or unlocking.
const LONGEST_TRANSITION: Duration = Duration::from_secs(1);

/// Runs `step` after `delay`, instead of what was waiting.
fn after(delay: Duration, step: fn(&ShellHost)) {
    PENDING.with(|pending| {
        pending.start(TimerMode::SingleShot, delay, move || host::post(move |host| step(host)));
    });
}

fn set_unlocking(host: &ShellHost, unlocking: bool) {
    UNLOCKING.set(unlocking);
    host.set_global("Session", "unlocking", Value::Bool(unlocking));
}

fn set_locked_hint(locked: bool) {
    std::thread::spawn(move || {
        if let Ok(power) = Power::connect()
            && let Err(e) = power.set_locked_hint(locked)
        {
            log::debug!("cannot set the logind locked hint: {e}");
        }
    });
}

/// Locks the session with the shell's lock screen, once the shell has animated.
pub fn lock(host: &ShellHost) {
    let delay = TRANSITIONS.get().0;
    if security::session_locked() || !host.has_lock_screen() || delay.is_zero() {
        return lock_now(host);
    }
    host.set_global("Session", "locking", Value::Bool(true));
    after(delay, lock_now);
}

fn lock_now(host: &ShellHost) {
    // Whatever was waiting is void: an unlock must not follow.
    PENDING.with(Timer::stop);
    if security::session_locked() {
        return set_unlocking(host, false);
    }
    host.set_global("Session", "message", string(""));
    if let Err(e) = host.lock(security::lock_session) {
        host.set_global("Session", "locking", Value::Bool(false));
        log::error!("cannot lock: {e}");
    }
}

/// Unlocks the session, once the shell has animated.
fn unlock(host: &ShellHost) {
    let delay = TRANSITIONS.get().1;
    if delay.is_zero() {
        return unlock_now(host);
    }
    if !UNLOCKING.get() {
        set_unlocking(host, true);
        after(delay, unlock_now);
    }
}

fn unlock_now(host: &ShellHost) {
    PENDING.with(Timer::stop);
    host.hide_lock_screens();
    security::unlock_session();
    set_unlocking(host, false);
    host.set_global("Session", "locking", Value::Bool(false));
    host.set_global("Session", "locked", Value::Bool(false));
    host.set_global("Session", "authenticating", Value::Bool(false));
    host.set_global("Session", "message", string(""));
    set_locked_hint(false);
}

fn authenticate(host: &ShellHost, password: String) {
    if !security::session_locked() || UNLOCKING.get() || AUTHENTICATING.replace(true) {
        return;
    }
    host.set_global("Session", "authenticating", Value::Bool(true));
    host.set_global("Session", "message", string(""));
    std::thread::spawn(move || {
        let result = security::authenticate(
            &security::default_service(),
            &security::current_user(),
            &password,
        );
        drop(password);
        host::post(move |host| {
            AUTHENTICATING.set(false);
            host.set_global("Session", "authenticating", Value::Bool(false));
            match result {
                Ok(()) => unlock(host),
                Err(e) => {
                    log::info!("unlock failed: {e}");
                    host.set_global("Session", "message", string(e.to_string()));
                }
            }
        });
    });
}

fn home() -> std::path::PathBuf {
    std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_else(|| "/".into())
}

type Pixels = SharedPixelBuffer<Rgba8Pixel>;

fn pixels(picture: &image::RgbaImage) -> Pixels {
    SharedPixelBuffer::clone_from_slice(picture.as_raw(), picture.width(), picture.height())
}

/// Decodes a picture off the UI thread, as it is and cut to a circle (Slint's `clip` keeps
/// square corners). Pixels, not a path: Slint caches images by path and would keep showing
/// the old ~/.face.
fn decode(path: &std::path::Path) -> Option<(Pixels, Pixels)> {
    let picture =
        accounts::open_picture(path).map_err(|e| log::warn!("account picture: {e}")).ok()?;
    let side = picture.width().min(picture.height()).max(1);
    let mut round =
        picture.resize_to_fill(side, side, image::imageops::FilterType::Triangle).into_rgba8();
    slintlu::files::round_corners(&mut round, [side as f32 / 2.0; 4]);
    Some((pixels(&picture.into_rgba8()), pixels(&round)))
}

/// Reads the account's name and picture on a thread, then shows them.
fn load_account() {
    std::thread::spawn(|| {
        let account = accounts::load(&security::current_user(), &home());
        let pictures = account.icon.as_deref().and_then(decode);
        host::post(move |host| {
            host.set_global("Session", "real-name", string(&account.real_name));
            let (avatar, round) = pictures
                .map(|(avatar, round)| (Image::from_rgba8(avatar), Image::from_rgba8(round)))
                .unwrap_or_default();
            host.set_global("Session", "avatar", Value::Image(avatar));
            host.set_global("Session", "avatar-round", Value::Image(round));
        });
    });
}

pub fn install(host: &Rc<ShellHost>) {
    host.set_global("Session", "user", string(security::current_user()));
    load_account();
    host.on_callback(
        "Session",
        "set-avatar",
        Rc::new(|args| {
            let Some(path) = string_arg(args, 0).filter(|p| !p.is_empty()) else {
                return Value::Void;
            };
            std::thread::spawn(move || {
                let result = accounts::set_icon(&security::current_user(), &home(), path.as_ref());
                host::post(move |host| {
                    let error = result.err().unwrap_or_default();
                    host.set_global("Session", "avatar-error", string(&error));
                });
                load_account();
            });
            Value::Void
        }),
    );

    let weak = Rc::downgrade(host);
    security::on_lock_event(move |event| {
        let Some(host) = weak.upgrade() else { return };
        match event {
            LockEvent::Locked => {
                host.set_global("Session", "locked", Value::Bool(true));
                host.set_global("Session", "locking", Value::Bool(false));
                set_locked_hint(true);
            }
            LockEvent::Finished => {
                log::warn!("the compositor ended the session lock");
                PENDING.with(Timer::stop);
                host.hide_lock_screens();
                set_unlocking(&host, false);
                host.set_global("Session", "locking", Value::Bool(false));
                host.set_global("Session", "locked", Value::Bool(false));
            }
        }
    });

    host.on_callback(
        "Session",
        "lock",
        Rc::new(|_| {
            // Not from inside a window's own callback: windows are created while locking.
            host::post(|host| lock(host));
            Value::Void
        }),
    );
    host.on_callback(
        "Session",
        "set-transitions",
        Rc::new(|args| {
            // Durations arrive in milliseconds.
            let duration = |i| {
                let ms = number_arg(args, i).unwrap_or(0.0).max(0.0);
                Duration::from_millis(ms as u64).min(LONGEST_TRANSITION)
            };
            TRANSITIONS.set((duration(0), duration(1)));
            Value::Void
        }),
    );
    let weak = Rc::downgrade(host);
    host.on_callback(
        "Session",
        "set-lock-before-sleep",
        Rc::new(move |args| {
            if let (Some(enabled), Some(host)) = (bool_arg(args, 0), weak.upgrade()) {
                LOCK_BEFORE_SLEEP.with(|l| l.set(enabled));
                host.set_global("Session", "lock-before-sleep", Value::Bool(enabled));
            }
            Value::Void
        }),
    );
    host.on_callback(
        "Session",
        "authenticate",
        Rc::new(|args| {
            let password = string_arg(args, 0).unwrap_or_default();
            host::post(move |host| authenticate(host, password));
            Value::Void
        }),
    );

    // logind: `loginctl lock-session`, idle daemons and suspend.
    if let Ok(power) = Power::connect() {
        spawn_watcher("session", move || {
            power
                .watch(|event| match event {
                    SessionEvent::Lock => host::post(|host| lock(host)),
                    SessionEvent::Unlock => host::post(|host| {
                        if security::session_locked() {
                            unlock(host);
                        }
                    }),
                    SessionEvent::Sleep(true) => host::post(|host| {
                        if LOCK_BEFORE_SLEEP.with(|l| l.get()) {
                            lock_now(host);
                        }
                    }),
                    SessionEvent::Sleep(false) => {}
                })
                .map_err(std::io::Error::other)
        });
    }
}
