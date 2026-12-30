//! Audio priority for the threads that render tracks ahead, the way each system gives it to audio
//! threads that are not the device's own.
//!
//! - Windows: the scheduler's "Audio" class, as the audio thread has.
//! - macOS: a time constraint, as Core Audio gives its own threads.
//! - Linux and FreeBSD: a low realtime priority, where the system's limits allow it (`rtprio`, which
//!   audio setups raise for their users), as the audio thread asks for (`raise_audio_priority`).

/// The priority a thread was given, until this is dropped. Drop it on the same thread.
pub struct Raised(#[cfg(any(windows, target_os = "macos"))] Option<audio_thread_priority::RtPriorityHandle>);

/// Gives the calling thread the priority it is to render with, or says why the system refuses.
pub type Raise = fn() -> Result<Raised, String>;

/// Audio priority for a helper: its work is due in several blocks, so in 10 ms and not in one.
pub fn helper_priority() -> Result<Raised, String> {
    raise_priority(480, 48_000)
}

/// Leaves the thread as it is: for tests and measurements, which a system may refuse the priority.
pub fn leave_priority() -> Result<Raised, String> {
    #[cfg(any(windows, target_os = "macos"))]
    return Ok(Raised(None));
    #[cfg(not(any(windows, target_os = "macos")))]
    Ok(Raised())
}

/// Audio priority for the calling thread, which renders `frames` at `rate` at a time.
#[cfg(any(windows, target_os = "macos"))]
pub fn raise_priority(frames: u32, rate: u32) -> Result<Raised, String> {
    audio_thread_priority::promote_current_thread_to_real_time(frames, rate).map(|h| Raised(Some(h))).map_err(|e| e.to_string())
}

#[cfg(any(windows, target_os = "macos"))]
impl Drop for Raised {
    fn drop(&mut self) {
        if let Some(Err(e)) = self.0.take().map(audio_thread_priority::demote_current_thread_from_real_time) {
            log::debug!("a thread kept its audio priority: {e}");
        }
    }
}

/// Audio priority for the calling thread. The system does not ask how much it renders at a time.
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub fn raise_priority(_frames: u32, _rate: u32) -> Result<Raised, String> {
    crate::raise_audio_priority().map(|()| Raised()).map_err(|e| e.to_string())
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux", target_os = "freebsd")))]
pub fn raise_priority(_frames: u32, _rate: u32) -> Result<Raised, String> {
    Err("this system has no audio priority SoundCraft knows of".into())
}
