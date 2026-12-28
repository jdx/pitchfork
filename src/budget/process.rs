//! Identifying processes of any account, without privileges.

/// What identifies a process and tells whether it still runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Process {
    /// When it started, in units of the platform. With the process ID this
    /// names one process: a reused ID comes with another start.
    pub start: u64,
    /// The account that started it, and the one it acts as.
    pub real_uid: u32,
    pub effective_uid: u32,
    /// It has ended and only waits for its parent to notice.
    pub exited: bool,
}

/// Look up process `pid`. `Ok(None)` if there is none, and an error if that
/// cannot be told right now.
#[cfg(target_os = "linux")]
pub fn lookup(pid: u32) -> std::io::Result<Option<Process>> {
    let read = |file: &str| match std::fs::read(format!("/proc/{pid}/{file}")) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                || e.raw_os_error() == Some(libc::ESRCH) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    };
    // `status` between two reads of the start time, so that both describe one
    // process even if the ID is reused in between.
    let (Some(stat), Some(status), Some(again)) = (read("stat")?, read("status")?, read("stat")?)
    else {
        return Ok(None);
    };
    let invalid = || std::io::Error::other(format!("cannot understand /proc/{pid}"));
    let (state, start) = parse_stat(&stat).ok_or_else(invalid)?;
    if parse_stat(&again).map(|(_, start)| start) != Some(start) {
        return Ok(None);
    }
    let (real_uid, effective_uid) = parse_uids(&status).ok_or_else(invalid)?;
    Ok(Some(Process {
        start,
        real_uid,
        effective_uid,
        exited: matches!(state, 'Z' | 'X' | 'x'),
    }))
}

/// The state and start time in `/proc/<pid>/stat`. The command name in it is
/// in parentheses and can contain anything, so read from the last one.
#[cfg(target_os = "linux")]
fn parse_stat(stat: &str) -> Option<(char, u64)> {
    let mut fields = stat.get(stat.rfind(')')? + 1..)?.split_whitespace();
    let state = fields.next()?.chars().next()?;
    // The state is field 3 and the start time field 22.
    Some((state, fields.nth(18)?.parse().ok()?))
}

#[cfg(target_os = "linux")]
fn parse_uids(status: &str) -> Option<(u32, u32)> {
    let mut uids = status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))?
        .split_whitespace();
    Some((uids.next()?.parse().ok()?, uids.next()?.parse().ok()?))
}

/// Look up process `pid`. `Ok(None)` if there is none, and an error if that
/// cannot be told right now.
///
/// Through `sysctl`, because `proc_pidinfo` says nothing about processes of
/// other accounts.
#[cfg(target_os = "macos")]
pub fn lookup(pid: u32) -> std::io::Result<Option<Process>> {
    // `struct kinfo_proc` of 64-bit macOS, which the libc crate lacks, and
    // the offsets of the fields used here.
    const SIZE: usize = 648;
    const START_SECONDS: usize = 0;
    const START_MICROS: usize = 8;
    const STATE: usize = 36;
    const PID: usize = 40;
    const REAL_UID: usize = 392;
    const EFFECTIVE_UID: usize = 420;
    const EXITED: u8 = 5;

    let mut name = [
        libc::CTL_KERN,
        libc::KERN_PROC,
        libc::KERN_PROC_PID,
        pid as libc::c_int,
    ];
    let mut info = [0u8; SIZE];
    let mut size = SIZE;
    // SAFETY: `name` and `info` are valid for the lengths passed.
    let result = unsafe {
        libc::sysctl(
            name.as_mut_ptr(),
            name.len() as libc::c_uint,
            info.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if size == 0 {
        return Ok(None);
    }
    let word = |at: usize| u32::from_ne_bytes(info[at..at + 4].try_into().expect("four bytes"));
    let long = |at: usize| u64::from_ne_bytes(info[at..at + 8].try_into().expect("eight bytes"));
    if size != SIZE || word(PID) != pid {
        return Err(std::io::Error::other("unexpected process information"));
    }
    Ok(Some(Process {
        start: long(START_SECONDS)
            .wrapping_mul(1_000_000)
            .wrapping_add(u64::from(word(START_MICROS))),
        real_uid: word(REAL_UID),
        effective_uid: word(EFFECTIVE_UID),
        exited: info[STATE] == EXITED,
    }))
}

/// Whether the process that had `pid` and started at `start` still runs. One
/// that cannot be looked up right now counts as running.
pub fn is_running(pid: u32, start: u64) -> bool {
    match lookup(pid) {
        Ok(Some(p)) => p.start == start && !p.exited,
        Ok(None) => false,
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_itself_and_not_an_ended_child() {
        let me = lookup(std::process::id()).unwrap().unwrap();
        // SAFETY: getuid and geteuid only read this process's identity.
        let ids = unsafe { (libc::getuid(), libc::geteuid()) };
        assert_eq!((me.real_uid, me.effective_uid), ids);
        assert!(is_running(std::process::id(), me.start));
        assert!(!is_running(std::process::id(), me.start + 1));

        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let start = lookup(child.id()).unwrap().unwrap().start;
        assert!(is_running(child.id(), start));
        child.kill().unwrap();
        // Not reaped yet: it still has its ID and start time.
        for _ in 0..200 {
            if !is_running(child.id(), start) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!is_running(child.id(), start));
        child.wait().unwrap();
        assert!(!is_running(child.id(), start));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_command_name_cannot_forge_the_start_time() {
        let rest = "S 1 1 1 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 777 0 0";
        assert_eq!(
            parse_stat(&format!("42 (evil) Z 1 2 3) {rest}")),
            Some(('S', 777))
        );
        assert_eq!(parse_stat("42 (short) S 1"), None);
    }
}
