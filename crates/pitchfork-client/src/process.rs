//! When a process started, which together with its ID names it for good.

use crate::{Error, Result};

/// When process `pid` started, in the unit the service uses on this platform.
/// `None` if that cannot be told, and an error if the process does not run.
pub fn start_of(pid: u32) -> Result<Option<u64>> {
    match lookup(pid) {
        Ok(Some((start, false))) => Ok(Some(start)),
        Ok(_) => Err(Error::InvalidHolder(format!("process {pid} does not run"))),
        // The service looks for itself.
        Err(_) => Ok(None),
    }
}

/// When it started, and whether it has ended and only waits for its parent to
/// notice.
type Found = std::io::Result<Option<(u64, bool)>>;

#[cfg(target_os = "linux")]
fn lookup(pid: u32) -> Found {
    let stat = match std::fs::read(format!("/proc/{pid}/stat")) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                || e.raw_os_error() == Some(libc::ESRCH) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let (state, start) =
        parse_stat(&stat).ok_or_else(|| std::io::Error::other("unexpected /proc entry"))?;
    Ok(Some((start, matches!(state, 'Z' | 'X' | 'x'))))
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

/// Through `sysctl`, because `proc_pidinfo` says nothing about processes of
/// other accounts.
#[cfg(target_os = "macos")]
fn lookup(pid: u32) -> Found {
    // `struct kinfo_proc` of 64-bit macOS, which the libc crate lacks, and
    // the offsets of the fields used here.
    const SIZE: usize = 648;
    const START_SECONDS: usize = 0;
    const START_MICROS: usize = 8;
    const STATE: usize = 36;
    const PID: usize = 40;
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
    let start = long(START_SECONDS)
        .wrapping_mul(1_000_000)
        .wrapping_add(u64::from(word(START_MICROS)));
    Ok(Some((start, info[STATE] == EXITED)))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn lookup(_: u32) -> Found {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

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
