//! The `Weather` global.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use chrono::Datelike;
use slint_interpreter::Value;
use slintlu::weather::{self, Forecast, Place};

use crate::scripting::bridge::{list_value, string, string_arg, struct_value};
use crate::scripting::{ShellHost, host};

const REFRESH: Duration = Duration::from_secs(30 * 60);
/// After a failure (no network yet, say) it asks again sooner.
const RETRY: Duration = Duration::from_secs(60);

/// What is asked for: a place and the language of its name.
type Query = (String, String);

thread_local! {
    // The query being watched; dropping its sender ends its thread.
    static WATCHED: RefCell<Option<(Query, Sender<()>)>> = const { RefCell::new(None) };
}

fn publish(host: &ShellHost, place: &Place, forecast: &Forecast) {
    host.set_global("Weather", "place", string(&place.name));
    host.set_global("Weather", "kind", string(forecast.kind.name()));
    host.set_global("Weather", "temperature", Value::Number(forecast.temperature));
    host.set_global("Weather", "humidity", Value::Number(forecast.humidity));
    host.set_global("Weather", "daylight", Value::Bool(forecast.daylight));
    let days = forecast.days.iter().map(|day| {
        struct_value([
            ("year", Value::Number(day.date.year().into())),
            ("month", Value::Number(day.date.month().into())),
            ("day", Value::Number(day.date.day().into())),
            ("kind", string(day.kind.name())),
            ("low", Value::Number(day.low)),
            ("high", Value::Number(day.high)),
        ])
    });
    host.set_global("Weather", "days", list_value(days));
    host.set_global("Weather", "available", Value::Bool(true));
}

/// Shows `result` if `query` is still what is watched.
fn report(query: &Query, result: Result<(Place, Forecast), String>) {
    let query = query.clone();
    host::post(move |host| {
        if WATCHED.with_borrow(|w| w.as_ref().is_none_or(|(watched, _)| *watched != query)) {
            return;
        }
        match &result {
            Ok((place, forecast)) => publish(host, place, forecast),
            Err(e) => log::warn!("weather: {e}"),
        }
        host.set_global("Weather", "error", string(result.err().unwrap_or_default()));
    });
}

/// Asks until the sender `stop` listens to is gone.
fn watch(query: &Query, stop: &Receiver<()>) {
    let mut found = None;
    loop {
        let result = match found.take() {
            Some(place) => Ok(place),
            None => weather::find(&query.0, &query.1)
                .and_then(|place| place.ok_or_else(|| format!("no place is called {}", query.0))),
        }
        .and_then(|place| {
            let place = found.insert(place);
            weather::forecast(place).map(|forecast| (place.clone(), forecast))
        });
        let delay = if result.is_ok() { REFRESH } else { RETRY };
        report(query, result);
        if stop.recv_timeout(delay) == Err(RecvTimeoutError::Disconnected) {
            return;
        }
    }
}

pub fn install(host: &Rc<ShellHost>) {
    let weak = Rc::downgrade(host);
    host.on_callback(
        "Weather",
        "watch",
        Rc::new(move |args| {
            let place = string_arg(args, 0).unwrap_or_default().trim().to_string();
            // "zh_TW" asks for "zh".
            let language = string_arg(args, 1).unwrap_or_default();
            let language = language.split(['_', '-']).next().unwrap_or_default().to_string();
            let query = (place, language);
            let Some(host) = weak.upgrade() else { return Value::Void };
            if WATCHED.with_borrow(|w| w.as_ref().is_some_and(|(watched, _)| *watched == query)) {
                return Value::Void;
            }
            host.set_global("Weather", "available", Value::Bool(false));
            host.set_global("Weather", "error", string(""));
            let watched = (!query.0.is_empty()).then(|| {
                let (sender, stop) = channel();
                let asked = query.clone();
                std::thread::spawn(move || watch(&asked, &stop));
                (query, sender)
            });
            WATCHED.set(watched);
            Value::Void
        }),
    );
}
