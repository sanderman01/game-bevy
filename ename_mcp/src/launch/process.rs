//! Facts about processes, the same way on Linux, macOS and Windows, through `sysinfo`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};

/// One process, by pid and start time. A recorded process counts as alive only while a process
/// with that pid has that start time, so a recycled pid never matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessRef {
    pub pid: u32,
    /// Seconds since the Unix epoch.
    pub start_time: u64,
}

/// What the launcher needs to know about a live process.
#[derive(Clone, Debug)]
pub struct ProcessInfo {
    pub start_time: u64,
    pub exe: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub parent: Option<u32>,
}

/// Seconds two readings of one process's start time may differ by.
const START_TIME_SLACK: u64 = 2;

impl ProcessRef {
    /// The live process `pid`, or `None` when there is none.
    pub fn of(pid: u32) -> Option<Self> {
        Some(Self {
            pid,
            start_time: info(pid)?.start_time,
        })
    }

    /// This process.
    pub fn current() -> Option<Self> {
        Self::of(std::process::id())
    }

    pub fn is_alive(&self) -> bool {
        info(self.pid).is_some_and(|info| self.started_at(info.start_time))
    }

    /// Whether `start_time` is this process's. A little slack, because Linux derives it from the
    /// boot time and clock ticks, so a wall-clock step moves it.
    fn started_at(&self, start_time: u64) -> bool {
        start_time.abs_diff(self.start_time) <= START_TIME_SLACK
    }

    /// Kills this process, after checking again that it is still the same one and that its
    /// executable passes `exe_ok`. Returns whether a kill was sent. SIGKILL on Unix,
    /// `TerminateProcess` on Windows; its children are not reached.
    pub fn kill_checked(&self, exe_ok: impl Fn(&Path) -> bool) -> anyhow::Result<bool> {
        let mut system = System::new();
        refresh(&mut system, self.pid);
        let Some(process) = system.process(Pid::from_u32(self.pid)) else {
            return Ok(false);
        };
        if !self.started_at(process.start_time()) || is_zombie(process.status()) {
            return Ok(false);
        }
        let exe = process.exe().map(strip_deleted);
        if !exe.as_deref().is_some_and(&exe_ok) {
            anyhow::bail!(
                "process {} is not the game binary ({}); not killing it",
                self.pid,
                exe.as_deref()
                    .map_or("unknown executable".into(), |e| e.display().to_string())
            );
        }
        Ok(process.kill())
    }
}

/// The live process `pid`, or `None` when there is none or it is a zombie.
pub fn info(pid: u32) -> Option<ProcessInfo> {
    let mut system = System::new();
    refresh(&mut system, pid);
    let process = system.process(Pid::from_u32(pid))?;
    if is_zombie(process.status()) {
        return None;
    }
    Some(ProcessInfo {
        start_time: process.start_time(),
        exe: process.exe().map(strip_deleted),
        cwd: process.cwd().map(Path::to_path_buf),
        parent: process.parent().map(Pid::as_u32),
    })
}

/// Whether `pid` is `ancestor` or runs under it at any depth. `ancestor` must be a process the
/// caller keeps alive, such as its unreaped child, so its pid cannot be recycled meanwhile.
pub fn descends_from(pid: u32, ancestor: u32) -> bool {
    descends_through(pid, ancestor, |pid| info(pid)?.parent)
}

/// How many parents [`descends_from`] follows, so a parent table with a cycle ends.
const MAX_DESCENT: usize = 64;

fn descends_through(pid: u32, ancestor: u32, parent: impl Fn(u32) -> Option<u32>) -> bool {
    let mut current = pid;
    for _ in 0..=MAX_DESCENT {
        if current == ancestor {
            return true;
        }
        match parent(current) {
            Some(next) if next != current => current = next,
            _ => return false,
        }
    }
    false
}

/// This process's parent.
pub fn parent_of_current() -> Option<ProcessRef> {
    ProcessRef::of(info(std::process::id())?.parent?)
}

pub fn boot_time() -> u64 {
    System::boot_time()
}

fn refresh(system: &mut System, pid: u32) {
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[Pid::from_u32(pid)]),
        true,
        ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::OnlyIfNotSet)
            .with_cwd(UpdateKind::OnlyIfNotSet),
    );
}

fn is_zombie(status: ProcessStatus) -> bool {
    matches!(status, ProcessStatus::Zombie | ProcessStatus::Dead)
}

/// Linux reports a replaced executable as `<path> (deleted)`.
fn strip_deleted(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_suffix(" (deleted)") {
        Some(stripped) => PathBuf::from(stripped),
        None => path.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// `cargo` (10) runs a target runner (11), which runs the game (12). 20 is a foreign game
    /// under the same shell (2); 1 is init.
    fn parent(pid: u32) -> Option<u32> {
        HashMap::from([(10, 2), (11, 10), (12, 11), (20, 2), (2, 1)])
            .get(&pid)
            .copied()
    }

    #[test]
    fn the_spawned_process_itself_descends() {
        assert!(descends_through(10, 10, parent));
    }

    #[test]
    fn a_game_under_a_runner_descends() {
        assert!(descends_through(12, 10, parent));
    }

    #[test]
    fn a_sibling_or_an_ancestor_does_not_descend() {
        assert!(!descends_through(20, 10, parent));
        assert!(!descends_through(2, 10, parent));
    }

    #[test]
    fn a_parent_cycle_ends() {
        let cycle = |pid| HashMap::from([(5, 6), (6, 5), (7, 7)]).get(&pid).copied();
        assert!(!descends_through(5, 10, cycle));
        assert!(!descends_through(7, 10, cycle));
    }

    #[test]
    fn this_process_descends_from_its_parent() {
        let parent = parent_of_current()
            .expect("a test process has a parent")
            .pid;
        assert!(descends_from(std::process::id(), parent));
        assert!(!descends_from(parent, std::process::id()));
    }
}
