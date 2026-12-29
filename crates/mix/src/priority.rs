#[cfg(target_os = "linux")]
use rustix::process::{Resource, getrlimit};
use thread_priority::{Error, NormalThreadSchedulePolicy, RealtimeThreadSchedulePolicy, ThreadPriority, ThreadSchedulePolicy};

/// Why Linux gave a thread no realtime priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PriorityRefused {
    /// The user may not have it (`RLIMIT_RTPRIO`, "rtprio" in limits.conf).
    NotAllowed,
    /// Linux ends the program when a realtime thread works this many microseconds without a pause
    /// (`RLIMIT_RTTIME`). Not asked for then.
    Capped(u64),
    /// The system's error number, or 0 for a value it would not take.
    Failed(i32),
}

impl std::fmt::Display for PriorityRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PriorityRefused::NotAllowed if cfg!(target_os = "linux") => {
                write!(f, "this user may not use it (set \"rtprio\" in /etc/security/limits.d to allow it)")
            }
            PriorityRefused::NotAllowed => write!(f, "this user may not use it"),
            PriorityRefused::Capped(us) => {
                write!(f, "Linux would end SoundCraft if a block took over {} ms (RLIMIT_RTTIME, set by what started SoundCraft)", us / 1000)
            }
            PriorityRefused::Failed(code) => write!(f, "error {code}"),
        }
    }
}

/// Above every ordinary program, below what audio servers use for their own threads.
const PRIORITY: u8 = 10;
const REALTIME: ThreadSchedulePolicy = ThreadSchedulePolicy::Realtime(RealtimeThreadSchedulePolicy::RoundRobin);
/// The crate's number for an ordinary thread's usual place (nice 0).
const ORDINARY: u8 = 48;

/// Gives the calling thread realtime priority, where the user's limits allow it, so that a busy
/// computer doesn't hold it up. A thread that already has it (an audio server's own) keeps what it
/// has. A few system calls and no allocation.
///
/// Not through RealtimeKit, which grants it to users without the limit: it wants a cap on the
/// realtime the whole process may use without a pause (`RLIMIT_RTTIME`), and Linux ends a process
/// that goes over it. A plug-in that hangs would then take the session with it. A desktop can have
/// set that cap for the programs it starts, and then the thread stays as it is too.
pub fn raise_audio_priority() -> Result<(), PriorityRefused> {
    let thread = thread_priority::thread_native_id();
    // A policy the crate doesn't know has flags that only another library sets.
    if !matches!(thread_priority::thread_schedule_policy(), Ok(ThreadSchedulePolicy::Normal(_))) {
        return Ok(());
    }
    if let Some(us) = longest_without_a_pause() {
        // PipeWire's library sets the cap itself, inside the program, for a user without the right:
        // it is the right that is missing then.
        return Err(if may_be_realtime() { PriorityRefused::Capped(us) } else { PriorityRefused::NotAllowed });
    }
    let priority = PRIORITY.try_into().map(ThreadPriority::Crossplatform).map_err(|_| PriorityRefused::Failed(0))?;
    thread_priority::set_thread_priority_and_policy(thread, priority, REALTIME).map_err(|e| match e {
        // EPERM
        Error::OS(1) => PriorityRefused::NotAllowed,
        Error::OS(code) => PriorityRefused::Failed(code),
        _ => PriorityRefused::Failed(0),
    })
}

/// If the user's limit allows our priority. Root may have it whatever the limit says.
#[cfg(target_os = "linux")]
fn may_be_realtime() -> bool {
    getrlimit(Resource::Rtprio).current.is_none_or(|most| most >= u64::from(PRIORITY))
}

/// How many microseconds a realtime thread may work without a pause before Linux ends the program.
#[cfg(target_os = "linux")]
fn longest_without_a_pause() -> Option<u64> {
    let cap = getrlimit(Resource::Rttime);
    cap.current.or(cap.maximum)
}

#[cfg(not(target_os = "linux"))]
fn may_be_realtime() -> bool {
    true
}

/// FreeBSD has no such limit.
#[cfg(not(target_os = "linux"))]
fn longest_without_a_pause() -> Option<u64> {
    None
}

/// Takes back what [`raise_audio_priority`] gave the calling thread; true if it had it. Another
/// thread, and realtime priority from somewhere else, stay as they are. A few system calls and no
/// allocation.
pub fn lower_audio_priority() -> bool {
    let thread = thread_priority::thread_native_id();
    let ours =
        |(policy, param): (ThreadSchedulePolicy, thread_priority::ScheduleParams)| policy == REALTIME && param.sched_priority == i32::from(PRIORITY);
    if !thread_priority::thread_schedule_policy_param(thread).is_ok_and(ours) {
        return false;
    }
    let ordinary = ThreadSchedulePolicy::Normal(NormalThreadSchedulePolicy::Other);
    if let Ok(usual) = ORDINARY.try_into().map(ThreadPriority::Crossplatform) {
        // An error here is about its place among ordinary threads, which it already is by then.
        let _ = thread_priority::set_thread_priority_and_policy(thread, usual, ordinary);
    }
    !thread_priority::thread_schedule_policy_param(thread).is_ok_and(ours)
}

#[cfg(test)]
mod tests {
    use super::*;
    use thread_priority::{set_thread_priority_and_policy, thread_native_id, thread_schedule_policy_param};

    fn on_a_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        std::thread::spawn(f).join().unwrap()
    }

    #[test]
    fn a_thread_gets_realtime_priority_or_stays_as_it_was() {
        let (before, asked, after) = on_a_thread(|| {
            let now = || thread_schedule_policy_param(thread_native_id()).unwrap();
            (now(), raise_audio_priority(), now())
        });
        match asked {
            Ok(()) => assert!(matches!(after.0, ThreadSchedulePolicy::Realtime(_)), "{after:?}"),
            Err(_) => assert_eq!(after, before),
        }
    }

    #[test]
    fn a_thread_that_is_realtime_already_keeps_its_priority() {
        let changed = on_a_thread(|| {
            let fifo = ThreadSchedulePolicy::Realtime(RealtimeThreadSchedulePolicy::Fifo);
            let higher = ThreadPriority::Crossplatform((PRIORITY + 5).try_into().unwrap());
            // Where the user may not have it there is nothing to keep.
            if set_thread_priority_and_policy(thread_native_id(), higher, fifo).is_err() {
                return None;
            }
            let now = || thread_schedule_policy_param(thread_native_id()).unwrap();
            let before = now();
            raise_audio_priority().unwrap();
            assert!(!lower_audio_priority(), "it isn't ours to take back");
            Some((before, now()))
        });
        if let Some((before, after)) = changed {
            assert_eq!(after, before);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_thread_that_linux_would_end_the_program_for_stays_as_it_was() {
        use rustix::process::{Rlimit, setrlimit};
        let (before, asked, without_the_right, after) = on_a_thread(|| {
            let now = || thread_schedule_policy_param(thread_native_id()).unwrap();
            let (before, time, right) = (now(), getrlimit(Resource::Rttime), getrlimit(Resource::Rtprio));
            let minute = 60_000_000;
            let cap = time.maximum.map_or(minute, |most| most.min(minute));
            // For the whole process: the other tests here allow for a refusal.
            setrlimit(Resource::Rttime, Rlimit { current: Some(cap), maximum: time.maximum }).unwrap();
            let asked = may_be_realtime().then(|| (raise_audio_priority(), Err(PriorityRefused::Capped(cap))));
            setrlimit(Resource::Rtprio, Rlimit { current: Some(0), maximum: right.maximum }).unwrap();
            let without_the_right = raise_audio_priority();
            let after = now();
            setrlimit(Resource::Rtprio, right).unwrap();
            setrlimit(Resource::Rttime, time).unwrap();
            (before, asked, without_the_right, after)
        });
        if let Some((asked, capped)) = asked {
            assert_eq!(asked, capped);
        }
        assert_eq!((without_the_right, after), (Err(PriorityRefused::NotAllowed), before), "the missing right is named first");
    }

    #[test]
    fn a_thread_gives_the_priority_back() {
        let (before, raised, lowered, after) = on_a_thread(|| {
            #[cfg(target_os = "linux")]
            let nice = || rustix::process::getpriority_process(None).unwrap();
            #[cfg(not(target_os = "linux"))]
            let nice = || 0;
            let now = || (thread_schedule_policy_param(thread_native_id()).unwrap(), nice());
            (now(), raise_audio_priority().is_ok(), lower_audio_priority(), now())
        });
        assert_eq!((lowered, after.0), (raised, before.0));
        // A thread that wasn't at the usual place goes there if the user may move it.
        assert!(before.1 != 0 || after.1 == 0, "nice value {}", after.1);
    }
}
