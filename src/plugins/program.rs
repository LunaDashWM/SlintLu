//! A plugin's programs. They run in the plugin's directory with `SLINTLU_PLUGIN` set to its id.
//!
//! - A launcher is called as `program items QUERY` and prints a JSON array of items with the
//!   fields DMS gives them (`name`, `icon`, `comment`, `action`); the one chosen comes back as
//!   `program run ACTION`.
//! - A daemon runs, without arguments, while its plugin is enabled.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::Plugin;
use crate::launcher::detach;

/// How long a launcher may take to answer, how much it may say and how many items count.
const PATIENCE: Duration = Duration::from_secs(3);
const MOST_BYTES: u64 = 1 << 20;
const MOST_ITEMS: usize = 50;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Item {
    pub name: String,
    pub icon: String,
    pub comment: String,
    pub action: String,
}

fn command(plugin: &Plugin, program: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(&plugin.dir)
        .env("SLINTLU_PLUGIN", &plugin.id)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    detach(&mut command);
    command
}

/// Ends a process started by [`command`], which leads a group of its own, and the group.
fn end(child: &mut Child) {
    // SAFETY: kill takes no pointers; the child has not been waited for, so its id is still
    // its own.
    unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGTERM) };
    let deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Asks a launcher for what matches `query`. Blocking.
pub fn items(plugin: &Plugin, program: &Path, query: &str) -> Result<Vec<Item>, String> {
    let mut child = command(plugin, program)
        .args(["items", query])
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let stdout = child.stdout.take().ok_or("no output")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = Vec::new();
        let read = stdout.take(MOST_BYTES).read_to_end(&mut text);
        let _ = tx.send(read.map(|_| text));
    });
    let answer = rx.recv_timeout(PATIENCE);
    end(&mut child);
    let text = answer.map_err(|_| "it took too long")?.map_err(|e| e.to_string())?;
    let mut items: Vec<Item> = serde_json::from_slice(&text).map_err(|e| e.to_string())?;
    items.retain(|item| !item.name.is_empty());
    items.truncate(MOST_ITEMS);
    Ok(items)
}

/// Has a launcher carry out the action of an item it gave.
pub fn run(plugin: &Plugin, program: &Path, action: &str) -> std::io::Result<()> {
    let mut child = command(plugin, program).args(["run", action]).spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// A running daemon; it ends with this.
pub struct Daemon(Child);

impl Daemon {
    /// Call from the thread that lives as long as the shell: the daemon ends with that
    /// thread too, should the shell not get to end it.
    pub fn start(plugin: &Plugin, program: &Path) -> std::io::Result<Self> {
        let mut command = command(plugin, program);
        // SAFETY: prctl is an async-signal-safe system call and takes no pointers here.
        unsafe {
            command.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        command.spawn().map(Self)
    }

    /// Whether it ended by itself.
    pub fn ended(&mut self) -> bool {
        !matches!(self.0.try_wait(), Ok(None))
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if !self.ended() {
            end(&mut self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(dir: &Path, text: &str) -> (Plugin, std::path::PathBuf) {
        let path = dir.join("program");
        std::fs::write(&path, format!("#!/bin/sh\n{text}\n")).unwrap();
        std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
        (Plugin { id: "test".into(), dir: dir.to_path_buf(), ..Plugin::default() }, path)
    }

    #[test]
    fn a_launcher_answers_with_items() {
        let dir = tempfile::tempdir().unwrap();
        let (plugin, program) = script(
            dir.path(),
            r#"echo "[{\"name\": \"$1 $2 $SLINTLU_PLUGIN\", \"action\": \"a:b\", \"categories\": []}, {}]""#,
        );
        let found = items(&plugin, &program, "two words").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "items two words test");
        assert_eq!(found[0].action, "a:b");
        let (plugin, program) = script(dir.path(), "echo nonsense");
        assert!(items(&plugin, &program, "").is_err());
    }

    #[test]
    fn a_daemon_ends_with_its_handle() {
        let dir = tempfile::tempdir().unwrap();
        let (plugin, program) = script(dir.path(), "sleep 60");
        let mut daemon = Daemon::start(&plugin, &program).unwrap();
        assert!(!daemon.ended());
        let pid = daemon.0.id() as libc::pid_t;
        drop(daemon);
        // SAFETY: signal 0 only asks whether the process exists.
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
    }
}
