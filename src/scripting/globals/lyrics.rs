//! The `Lyrics` global.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use slint_interpreter::Value;
use slintlu::lyrics::{self, Lyrics, Track};

use crate::scripting::bridge::{list_value, number_arg, string, string_arg, struct_value};
use crate::scripting::{ShellHost, host};

thread_local! {
    // The song asked for last; answers for any other are stale.
    static ASKED: RefCell<Option<Track>> = const { RefCell::new(None) };
    // When the lines shown are sung, for `line-at`; empty unless they are timed.
    static TIMES: RefCell<Vec<f64>> = const { RefCell::new(Vec::new()) };
    static REVISION: Cell<i32> = const { Cell::new(0) };
}

/// Shows `lyrics` (none when `None`) in `state`.
fn publish(host: &ShellHost, lyrics: Option<&Lyrics>, state: &str) {
    let lines = lyrics.map_or(&[][..], |l| &l.lines[..]);
    let synced = lyrics.is_some_and(|l| l.synced);
    TIMES.set(if synced { lines.iter().map(|l| l.time).collect() } else { Vec::new() });
    let rows = lines.iter().map(|line| {
        struct_value([("time", Value::Number(line.time)), ("text", string(&line.text))])
    });
    host.set_global("Lyrics", "lines", list_value(rows));
    host.set_global("Lyrics", "synced", Value::Bool(synced));
    host.set_global("Lyrics", "state", string(state));
    REVISION.set(REVISION.get() + 1);
    host.set_global("Lyrics", "revision", Value::Number(REVISION.get().into()));
}

/// The last line sung by `position` of those starting at `times`, or -1 before the first.
fn line_at(times: &[f64], position: f64) -> i32 {
    times.partition_point(|&time| time <= position) as i32 - 1
}

pub fn install(host: &Rc<ShellHost>) {
    let weak = Rc::downgrade(host);
    host.on_callback(
        "Lyrics",
        "find",
        Rc::new(move |args| {
            let track = Track {
                title: string_arg(args, 0).unwrap_or_default().trim().to_string(),
                artist: string_arg(args, 1).unwrap_or_default().trim().to_string(),
                album: string_arg(args, 2).unwrap_or_default().trim().to_string(),
                length: number_arg(args, 3).unwrap_or_default().max(0.0),
            };
            let Some(host) = weak.upgrade() else { return Value::Void };
            if ASKED.with_borrow(|asked| asked.as_ref() == Some(&track)) {
                return Value::Void;
            }
            let wanted = !track.title.is_empty();
            ASKED.set(Some(track.clone()));
            publish(&host, None, if wanted { "loading" } else { "" });
            if wanted {
                std::thread::spawn(move || {
                    let found = lyrics::find(&track);
                    host::post(move |host| {
                        if ASKED.with_borrow(|asked| asked.as_ref() != Some(&track)) {
                            return;
                        }
                        let found = found.unwrap_or_else(|e| {
                            log::warn!("lyrics: {e}");
                            None
                        });
                        publish(
                            host,
                            found.as_ref(),
                            if found.is_some() { "found" } else { "none" },
                        );
                    });
                });
            }
            Value::Void
        }),
    );
    host.on_callback(
        "Lyrics",
        "line-at",
        Rc::new(|args| {
            let position = number_arg(args, 0).unwrap_or_default();
            Value::Number(TIMES.with_borrow(|times| line_at(times, position)).into())
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_line_sung() {
        let times = [1.0, 5.5, 5.5, 12.0];
        let at = |position| line_at(&times, position);
        assert_eq!([at(0.0), at(1.0), at(3.0), at(5.5), at(11.9), at(60.0)], [-1, 0, 0, 2, 2, 3]);
        assert_eq!(line_at(&[], 3.0), -1);
    }
}
