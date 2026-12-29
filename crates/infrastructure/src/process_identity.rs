//! Private durable identity for a manager-owned process. Recovery only
//! observes; it never sends a signal to a numeric PID recovered from disk.
use serde::{Deserialize, Serialize};
use std::io;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeIdentity {
    pub pid: i32,
    pub process_group: i32,
    pub uid: u32,
    pub start: StartIdentity,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "platform", rename_all = "snake_case", deny_unknown_fields)]
pub enum StartIdentity {
    Linux { boot_id: String, start_ticks: u64 },
    Macos { seconds: u64, micros: u64 },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Owned runtime identity could not be verified")]
pub struct IdentityError;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopObservation {
    Stopped,
    Uncertain,
}
struct Observed {
    identity: RuntimeIdentity,
    parent: i32,
}
fn absent(pid: i32) -> bool {
    // SAFETY: signal zero observes process/group existence only.
    (unsafe { libc::kill(pid, 0) }) == -1
        && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}
impl RuntimeIdentity {
    /// Must be called on an actual live child spawned by the manager in its
    /// own process group. Never infer ownership from an arbitrary PID.
    pub fn capture_owned(pid: i32) -> Result<Self, IdentityError> {
        if pid <= 0 {
            return Err(IdentityError);
        }
        let found = observe(pid)?.ok_or(IdentityError)?;
        let identity = found.identity;
        if identity.pid != pid
            || identity.process_group != pid
            || identity.uid != crate::effective_uid()
            || found.parent != i32::try_from(std::process::id()).map_err(|_| IdentityError)?
        {
            return Err(IdentityError);
        }
        Ok(identity)
    }
    /// Conservative observation across restart, never an authorization to kill.
    /// A different leader alone is not stop proof; the old group must also be
    /// absent. Any unreadable identity or surviving group retains uncertainty.
    /// Trusted Pi has no arbitrary detached process tool; Docker/tool work must
    /// be separately reconciled before any execution locks may be released.
    pub fn observe_stop(&self) -> StopObservation {
        if self.pid <= 0 || self.pid != self.process_group || self.uid != crate::effective_uid() {
            return StopObservation::Uncertain;
        }
        match observe(self.pid) {
            Ok(None) => {}
            Ok(Some(current)) if current.identity != *self => {}
            _ => return StopObservation::Uncertain,
        }
        if absent(-self.process_group) {
            StopObservation::Stopped
        } else {
            StopObservation::Uncertain
        }
    }
}

#[cfg(target_os = "linux")]
fn proc_text(path: &std::path::Path, limit: u64) -> io::Result<String> {
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open(path)?
        .take(limit + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversize process metadata",
        ));
    }
    Ok(text)
}
#[cfg(target_os = "linux")]
fn linux_stat(text: &str, pid: i32) -> Result<(i32, i32, u64), IdentityError> {
    let (prefix, fields) = text.rsplit_once(')').ok_or(IdentityError)?;
    let recorded = prefix
        .split_once(' ')
        .and_then(|(v, _)| v.parse::<i32>().ok())
        .ok_or(IdentityError)?;
    if recorded != pid {
        return Err(IdentityError);
    }
    // Rest begins at field 3 (state); field 22 is start ticks.
    let fields = fields.split_ascii_whitespace().collect::<Vec<_>>();
    let parent = fields
        .get(1)
        .and_then(|v| v.parse().ok())
        .ok_or(IdentityError)?;
    let group = fields
        .get(2)
        .and_then(|v| v.parse().ok())
        .ok_or(IdentityError)?;
    let start = fields
        .get(19)
        .and_then(|v| v.parse().ok())
        .ok_or(IdentityError)?;
    Ok((parent, group, start))
}
#[cfg(target_os = "linux")]
fn observe(pid: i32) -> Result<Option<Observed>, IdentityError> {
    let base = std::path::PathBuf::from(format!("/proc/{pid}"));
    let stat_path = base.join("stat");
    let first = match proc_text(&stat_path, 8192) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound && absent(pid) => return Ok(None),
        Err(_) => return Err(IdentityError),
    };
    let (parent, group, start_ticks) = linux_stat(&first, pid)?;
    let status = proc_text(&base.join("status"), 65536).map_err(|_| IdentityError)?;
    let uid = status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|line| line.split_ascii_whitespace().nth(1))
        .and_then(|n| n.parse().ok())
        .ok_or(IdentityError)?;
    let boot_id = proc_text(std::path::Path::new("/proc/sys/kernel/random/boot_id"), 128)
        .map_err(|_| IdentityError)?
        .trim()
        .to_owned();
    if boot_id
        .parse::<atm_domain::Id>()
        .ok()
        .is_none_or(|v| v.to_string() != boot_id)
    {
        return Err(IdentityError);
    }
    let second = proc_text(&stat_path, 8192).map_err(|_| IdentityError)?;
    if linux_stat(&second, pid)? != (parent, group, start_ticks) {
        return Err(IdentityError);
    }
    Ok(Some(Observed {
        identity: RuntimeIdentity {
            pid,
            process_group: group,
            uid,
            start: StartIdentity::Linux {
                boot_id,
                start_ticks,
            },
        },
        parent,
    }))
}

#[cfg(target_os = "macos")]
fn observe(pid: i32) -> Result<Option<Observed>, IdentityError> {
    let mut raw = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: buffer has the exact documented proc_bsdinfo size and is only
    // initialized after proc_pidinfo reports the complete record.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            raw.as_mut_ptr().cast(),
            size,
        )
    };
    if n != size {
        return if absent(pid) {
            Ok(None)
        } else {
            Err(IdentityError)
        };
    }
    let info = unsafe { raw.assume_init() };
    if i32::try_from(info.pbi_pid).ok() != Some(pid) || info.pbi_start_tvusec >= 1_000_000 {
        return Err(IdentityError);
    }
    Ok(Some(Observed {
        identity: RuntimeIdentity {
            pid,
            process_group: i32::try_from(info.pbi_pgid).map_err(|_| IdentityError)?,
            uid: info.pbi_uid,
            start: StartIdentity::Macos {
                seconds: info.pbi_start_tvsec,
                micros: info.pbi_start_tvusec,
            },
        },
        parent: i32::try_from(info.pbi_ppid).map_err(|_| IdentityError)?,
    }))
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn observe(_pid: i32) -> Result<Option<Observed>, IdentityError> {
    Err(IdentityError)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;
    #[test]
    fn owned_live_child_not_stopped_and_reaped_child_is_stopped() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        let identity = RuntimeIdentity::capture_owned(pid).unwrap();
        assert_eq!(identity.pid, pid);
        assert_eq!(identity.process_group, pid);
        assert_eq!(identity.observe_stop(), StopObservation::Uncertain);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(identity.observe_stop(), StopObservation::Stopped);
    }
    #[test]
    fn refuses_manager_or_invalid_pid() {
        assert!(RuntimeIdentity::capture_owned(0).is_err());
        assert!(RuntimeIdentity::capture_owned(std::process::id() as i32).is_err());
    }
}
