//! `--standby`: the slow part of starting, done before there is a compositor to connect to.
//!
//! A compositor that starts its own shell can run it as soon as it starts itself. The shell
//! is compiled and the GPU opened meanwhile; then the compositor writes to standard input
//! what its environment lacked until now, each ended by a NUL: `NAME=value` to set a
//! variable, `NAME` to remove one, and an empty entry to go on.

use std::io::Read;
use std::path::Path;

use slintlu::RendererKind;

use crate::scripting::{self, Compilation};

/// Prepares the shell and waits. `None` when the compositor went away instead.
pub fn prepare(config: &Path, renderer: RendererKind) -> Option<Compilation> {
    slintlu::prepare_renderer(renderer);
    let compiled = scripting::compile(config);
    log::info!("compiled {}, waiting for the compositor", config.display());
    // Compiling leaves much free memory behind; nothing is on screen to hold up now.
    #[cfg(target_env = "gnu")]
    // SAFETY: malloc_trim has no preconditions and may run beside other threads.
    unsafe {
        libc::malloc_trim(0);
    }
    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input).ok()?;
    let changes = parse(&input)?;
    // Opening the GPU reads the environment too: let it finish first.
    slintlu::finish_preparing();
    for (name, value) in changes {
        // SAFETY: none of this process's own threads runs now.
        unsafe {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }
    Some(compiled)
}

/// The changes to the environment, or `None` if the input ended early.
fn parse(input: &[u8]) -> Option<Vec<(&str, Option<&str>)>> {
    let entries = std::str::from_utf8(input).ok()?.strip_suffix('\0')?;
    if entries.is_empty() {
        return Some(Vec::new());
    }
    entries
        .strip_suffix('\0')?
        .split('\0')
        .map(|entry| {
            let (name, value) = match entry.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (entry, None),
            };
            (!name.is_empty()).then_some((name, value))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_changes() {
        assert_eq!(parse(b"\0"), Some(vec![]));
        assert_eq!(
            parse(b"WAYLAND_DISPLAY=lunadash-0\0DISPLAY\0A=b=c\0E=\0\0"),
            Some(vec![
                ("WAYLAND_DISPLAY", Some("lunadash-0")),
                ("DISPLAY", None),
                ("A", Some("b=c")),
                ("E", Some("")),
            ])
        );
    }

    #[test]
    fn an_early_end_is_not_the_signal_to_go_on() {
        for input in [&b""[..], b"A=b", b"A=b\0", b"A=b\0B", b"=x\0\0", b"\xff\0\0"] {
            assert_eq!(parse(input), None, "{input:?}");
        }
    }
}
