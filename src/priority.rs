//! Scheduling priority. A compositor should win the CPU over the apps it draws, but started by
//! greetd, lebedia inherits greetd's nice level and I/O class (ananicy-cpp runs greetd at nice 16
//! with idle I/O), and so would every app it starts. The event loop asks for a better level
//! (`[general] nice`, `realtime`) within what the limits allow; worker threads and launched apps
//! go back to normal.
//!
//! Linux keeps these per thread, and new threads inherit them: `raise` runs on the main thread
//! before any other starts.

use rustix::process::{Resource, getpriority_process, getrlimit, setpriority_process};
use tracing::{info, warn};

/// `ioprio_set`: the calling thread, best-effort class at its middle level.
const IOPRIO_WHO_PROCESS: libc::c_int = 1;
const IOPRIO_BEST_EFFORT: libc::c_int = (2 << 13) | 4;
/// The event loop's realtime priority: above every normal task, below audio (PipeWire's ~88).
const RT_PRIORITY: libc::c_int = 2;

/// The nice level within reach: `wanted`, or as close as a soft `RLIMIT_NICE` of `n` lets an
/// unprivileged thread go (down to `20 - n`; `None` is unlimited), and never worse than `current`.
fn reachable(wanted: i32, current: i32, rlimit: Option<u64>) -> i32 {
    let floor = rlimit.map_or(-20, |n| 20 - n.min(40) as i32);
    wanted.max(floor).min(current)
}

/// Gives the calling (main) thread normal I/O and the configured nice level, then realtime
/// scheduling if asked for. Says in the log what it got.
pub fn raise(nice: i32, realtime: bool) {
    set_io_best_effort();
    match getpriority_process(None) {
        Ok(current) if current > nice => {
            // With CAP_SYS_NICE the limit doesn't apply: the configured level first.
            let applied = if setpriority_process(None, nice).is_ok() {
                Some(nice)
            } else {
                let target = reachable(nice, current, getrlimit(Resource::Nice).current);
                (target < current && setpriority_process(None, target).is_ok()).then_some(target)
            };
            match applied {
                Some(level) => info!("priority: nice {current} -> {level}"),
                None => warn!("priority: kept nice {current}: RLIMIT_NICE doesn't allow {nice} (see the README's Priority)"),
            }
        }
        Ok(current) => info!("priority: nice {current}"),
        Err(err) => warn!("priority: can't read the nice level: {err}"),
    }
    if realtime {
        // Threads and children get normal scheduling again (and nice 0 if it was negative).
        let param = libc::sched_param { sched_priority: RT_PRIORITY };
        if unsafe { libc::sched_setscheduler(0, libc::SCHED_RR | libc::SCHED_RESET_ON_FORK, &param) } == 0 {
            info!("priority: realtime (SCHED_RR {RT_PRIORITY}) for the event loop");
        } else {
            let limit = getrlimit(Resource::Rtprio).current;
            warn!("priority: no realtime ({}); RLIMIT_RTPRIO is {limit:?}", std::io::Error::last_os_error());
        }
    }
}

/// Back to normal for a worker thread: nice 0 when the event loop's is better.
pub fn background() {
    if getpriority_process(None).is_ok_and(|level| level < 0) {
        let _ = setpriority_process(None, 0);
    }
}

/// For a child between fork and exec (async-signal-safe): nice 0 and best-effort I/O, whatever
/// it inherited (as far as the limits allow from a worse level).
pub fn for_child() {
    let _ = setpriority_process(None, 0);
    set_io_best_effort();
}

fn set_io_best_effort() {
    // SAFETY: a plain syscall on the calling thread.
    unsafe {
        libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, 0, IOPRIO_BEST_EFFORT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nice_within_the_limit() {
        // greetd's 16, a soft limit of 31 (the audio/realtime groups): down to -11.
        assert_eq!(reachable(-11, 16, Some(31)), -11);
        assert_eq!(reachable(-15, 16, Some(31)), -11);
        // The default limit of 0 allows no lowering at all.
        assert_eq!(reachable(-11, 16, Some(0)), 16);
        // A limit of 20 allows down to 0: at least undo the inherited level.
        assert_eq!(reachable(-11, 16, Some(20)), 0);
        // Already better (ananicy's LowLatency_RT): kept.
        assert_eq!(reachable(-11, -12, Some(31)), -12);
        assert_eq!(reachable(-11, 16, None), -11);
    }
}
