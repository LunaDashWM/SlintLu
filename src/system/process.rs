//! Processes from `/proc`, the way a task manager lists them, and the load average.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::time::{Duration, Instant};

/// One process (kernel threads are left out).
#[derive(Clone, Debug, PartialEq)]
pub struct Process {
    pub pid: u32,
    pub user: String,
    /// The executable's name, e.g. `firefox`.
    pub name: String,
    /// The whole command line, or the name when it has none.
    pub command: String,
    /// `R` running, `S` sleeping, `D` waiting on a disk, `Z` zombie, …
    pub state: char,
    /// Processor time since the previous sample, in cores: 1.5 is one and a half cores busy.
    pub cpu: f32,
    /// Resident memory in bytes.
    pub memory: u64,
    pub threads: u32,
    /// Processor time used since it started.
    pub cpu_time: Duration,
}

/// What [`ProcessSampler::sample`] lists processes by, the biggest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessOrder {
    Cpu,
    Memory,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Processes {
    /// The first `limit` processes in the order asked for.
    pub list: Vec<Process>,
    /// All processes, their threads, and those running right now.
    pub tasks: usize,
    pub threads: usize,
    pub running: usize,
}

/// One line of `/proc/<pid>/stat`, before processor time is turned into a share.
#[derive(Clone, Debug, PartialEq)]
struct Stat {
    name: String,
    state: char,
    parent: u32,
    ticks: u64,
    threads: u32,
    resident_pages: u64,
}

fn parse_stat(line: &str) -> Option<Stat> {
    // The name is in parentheses and may hold spaces and parentheses itself.
    let open = line.find('(')?;
    let close = line.rfind(')')?;
    let name = line.get(open + 1..close)?.to_string();
    let fields: Vec<&str> = line.get(close + 1..)?.split_whitespace().collect();
    let field = |i: usize| fields.get(i).and_then(|v| v.parse::<u64>().ok());
    Some(Stat {
        name,
        state: fields.first()?.chars().next()?,
        parent: field(1)? as u32,
        ticks: field(11)? + field(12)?,
        threads: field(17)? as u32,
        resident_pages: field(21)?,
    })
}

/// Kernel threads are children of kthreadd (pid 2), or kthreadd itself.
fn is_kernel_thread(pid: u32, stat: &Stat) -> bool {
    pid == 2 || stat.parent == 2
}

fn user_names() -> HashMap<u32, String> {
    fs::read_to_string("/etc/passwd")
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(':');
            let name = fields.next()?;
            let uid = fields.nth(1)?.parse().ok()?;
            Some((uid, name.to_string()))
        })
        .collect()
}

fn command_line(pid: u32) -> String {
    let raw = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let words: Vec<String> = raw
        .split(|b| *b == 0)
        .filter(|w| !w.is_empty())
        .map(|w| String::from_utf8_lossy(w).into_owned())
        .collect();
    words.join(" ")
}

/// Lists processes with the processor time each used since the previous call.
pub struct ProcessSampler {
    previous: HashMap<u32, u64>,
    sampled_at: Option<Instant>,
    users: HashMap<u32, String>,
    ticks_per_second: f64,
    page_size: u64,
}

impl Default for ProcessSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessSampler {
    pub fn new() -> Self {
        // SAFETY: sysconf only reads configuration values.
        let (ticks, page) =
            unsafe { (libc::sysconf(libc::_SC_CLK_TCK), libc::sysconf(libc::_SC_PAGESIZE)) };
        Self {
            previous: HashMap::new(),
            sampled_at: None,
            users: user_names(),
            ticks_per_second: if ticks > 0 { ticks as f64 } else { 100.0 },
            page_size: if page > 0 { page as u64 } else { 4096 },
        }
    }

    /// Reads every process; processor shares are zero on the first call.
    pub fn sample(&mut self, order: ProcessOrder, limit: usize) -> Processes {
        let now = Instant::now();
        let elapsed = self.sampled_at.replace(now).map(|t| now.duration_since(t).as_secs_f64());
        let mut ticks = HashMap::new();
        let mut processes = Processes::default();
        let Ok(entries) = fs::read_dir("/proc") else { return processes };
        for entry in entries.flatten() {
            let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
                continue;
            };
            let Some(stat) =
                fs::read_to_string(entry.path().join("stat")).ok().as_deref().and_then(parse_stat)
            else {
                continue;
            };
            if is_kernel_thread(pid, &stat) {
                continue;
            }
            ticks.insert(pid, stat.ticks);
            let cpu = match (elapsed, self.previous.get(&pid)) {
                (Some(seconds), Some(before)) if seconds > 0.0 => {
                    (stat.ticks.saturating_sub(*before) as f64 / self.ticks_per_second / seconds)
                        as f32
                }
                _ => 0.0,
            };
            let uid = entry.metadata().map(|m| m.uid()).unwrap_or(0);
            processes.tasks += 1;
            processes.threads += stat.threads as usize;
            processes.running += usize::from(stat.state == 'R');
            processes.list.push(Process {
                pid,
                user: self.users.get(&uid).cloned().unwrap_or_else(|| uid.to_string()),
                command: String::new(),
                name: stat.name,
                state: stat.state,
                cpu,
                memory: stat.resident_pages * self.page_size,
                threads: stat.threads,
                cpu_time: Duration::from_secs_f64(stat.ticks as f64 / self.ticks_per_second),
            });
        }
        self.previous = ticks;
        match order {
            ProcessOrder::Cpu => {
                processes.list.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.memory.cmp(&a.memory)))
            }
            ProcessOrder::Memory => processes.list.sort_by_key(|p| std::cmp::Reverse(p.memory)),
        }
        processes.list.truncate(limit);
        // Only the listed ones need their command line.
        for process in &mut processes.list {
            process.command = command_line(process.pid);
            if process.command.is_empty() {
                process.command = process.name.clone();
            }
        }
        processes
    }
}

/// The load average over 1, 5 and 15 minutes.
pub fn load_average() -> [f32; 3] {
    let text = fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let mut values = text.split_whitespace().map(|v| v.parse().unwrap_or(0.0));
    [(); 3].map(|()| values.next().unwrap_or(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stat_with_awkward_names() {
        let line = "1234 (Web (Content) x) S 1000 1234 1234 0 -1 4194560 100 0 0 0 250 50 0 0 \
                    20 0 7 0 5000 1000000 2048 18446744073709551615";
        let stat = parse_stat(line).unwrap();
        assert_eq!(stat.name, "Web (Content) x");
        assert_eq!(stat.state, 'S');
        assert_eq!(stat.parent, 1000);
        assert_eq!(stat.ticks, 300);
        assert_eq!(stat.threads, 7);
        assert_eq!(stat.resident_pages, 2048);
    }

    #[test]
    fn lists_this_process() {
        let mut sampler = ProcessSampler::new();
        let processes = sampler.sample(ProcessOrder::Memory, usize::MAX);
        let me = processes.list.iter().find(|p| p.pid == std::process::id()).unwrap();
        assert!(me.memory > 0);
        assert!(!me.command.is_empty());
        assert!(processes.tasks >= processes.list.len().min(1));
        assert!(load_average().iter().all(|v| *v >= 0.0));
    }
}
