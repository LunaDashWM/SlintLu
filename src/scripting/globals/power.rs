//! The `Power` (systemd-logind) and `PowerProfiles` (power-profiles-daemon) globals.

use std::rc::Rc;

use slint_interpreter::Value;
use slintlu::dbus::power::{Power, PowerAction};
use slintlu::dbus::power_profiles::{PowerProfiles, PowerProfilesState};

use super::worker::{run_action, spawn_watcher};
use crate::scripting::bridge::{list_value, string, string_arg};
use crate::scripting::{ShellHost, host};

pub fn install(host: &Rc<ShellHost>) {
    let power = match Power::connect() {
        Ok(power) => power,
        Err(e) => {
            log::info!("power: logind unavailable ({e})");
            host.set_global("Power", "available", Value::Bool(false));
            return;
        }
    };
    let (can_suspend, can_hibernate) = power.capabilities();
    host.set_global("Power", "available", Value::Bool(true));
    host.set_global("Power", "can-suspend", Value::Bool(can_suspend));
    host.set_global("Power", "can-hibernate", Value::Bool(can_hibernate));

    for (callback, action) in [
        ("power-off", PowerAction::PowerOff),
        ("reboot", PowerAction::Reboot),
        ("suspend", PowerAction::Suspend),
        ("hibernate", PowerAction::Hibernate),
        ("log-out", PowerAction::LogOut),
        ("lock", PowerAction::Lock),
    ] {
        let power = power.clone();
        host.on_callback(
            "Power",
            callback,
            Rc::new(move |_| {
                let power = power.clone();
                run_action("power", move || power.perform(action).map_err(std::io::Error::other));
                Value::Void
            }),
        );
    }
}

fn publish_profiles(host: &ShellHost, state: &PowerProfilesState) {
    host.set_global("PowerProfiles", "available", Value::Bool(state.available));
    host.set_global("PowerProfiles", "active", string(&state.active));
    host.set_global("PowerProfiles", "profiles", list_value(state.profiles.iter().map(string)));
    host.set_global("PowerProfiles", "degraded", string(&state.degraded));
}

/// The `PowerProfiles` global (power-profiles-daemon).
pub fn install_profiles(host: &Rc<ShellHost>) {
    let profiles = match PowerProfiles::connect() {
        Ok(profiles) => profiles,
        Err(e) => return log::info!("power profiles: no system bus ({e})"),
    };
    let watcher = profiles.clone();
    spawn_watcher("power profiles", move || {
        watcher
            .watch(|state| {
                let state = state.clone();
                host::post(move |host| publish_profiles(host, &state));
            })
            .map_err(std::io::Error::other)
    });
    host.on_callback(
        "PowerProfiles",
        "set",
        Rc::new(move |args| {
            if let Some(profile) = string_arg(args, 0) {
                let profiles = profiles.clone();
                run_action("power profiles", move || {
                    profiles.set(&profile).map_err(std::io::Error::other)
                });
            }
            Value::Void
        }),
    );
}
