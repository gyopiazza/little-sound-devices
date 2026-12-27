//! Real-time threads and audio workgroups.
//!
//! Threads in the workgroup of the output device are scheduled together with its own audio thread:
//! macOS knows that they all work towards the same deadline.

use std::ffi::{CStr, c_int, c_void};
use std::ptr::{NonNull, null_mut};
use std::sync::atomic::Ordering::{Acquire, Relaxed};

use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectID, AudioObjectPropertyAddress,
    AudioObjectPropertySelector, kAudioDevicePropertyIOThreadOSWorkgroup,
    kAudioHardwarePropertyTranslateUIDToDevice, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject,
};
use objc2_core_foundation::CFString;

use super::ThreadSettings;

/// `os_workgroup_join_token_s`.
#[repr(C)]
struct JoinToken {
    sig: u32,
    #[cfg(target_pointer_width = "64")]
    opaque: [u8; 36],
    #[cfg(target_pointer_width = "32")]
    opaque: [u8; 28],
}

unsafe extern "C" {
    fn os_workgroup_join(workgroup: *mut c_void, token: *mut JoinToken) -> c_int;
    fn os_workgroup_leave(workgroup: *mut c_void, token: *mut JoinToken);
    fn os_workgroup_max_parallel_threads(workgroup: *mut c_void, attr: *mut c_void) -> c_int;
    fn os_release(object: *mut c_void);
}

/// Let everything that the user waits for go before this thread.
pub(crate) fn lower_thread_priority() {
    // SAFETY: only affects the calling thread. Failing leaves it as it was.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
}

/// The workgroup of an audio device.
pub(crate) struct Workgroup(NonNull<c_void>);

// SAFETY: workgroups may be used from any thread.
unsafe impl Send for Workgroup {}
unsafe impl Sync for Workgroup {}

impl Workgroup {
    /// The one of the device with this UID.
    pub(crate) fn of_device(uid: &str) -> Option<Self> {
        let uid = CFString::from_str(uid);
        let uid: *const CFString = &*uid;
        let mut device: AudioObjectID = 0;
        // SAFETY: the property takes a string and is a device id.
        unsafe {
            get_property(
                kAudioObjectSystemObject as AudioObjectID,
                kAudioHardwarePropertyTranslateUIDToDevice,
                Some(&uid),
                &mut device,
            )?;
        }
        if device == 0 {
            return None;
        }
        let mut workgroup: *mut c_void = null_mut();
        // SAFETY: the property is a pointer to a workgroup, which is ours to release.
        unsafe {
            get_property(
                device,
                kAudioDevicePropertyIOThreadOSWorkgroup,
                None::<&()>,
                &mut workgroup,
            )?;
        }
        NonNull::new(workgroup).map(Self)
    }

    pub(super) fn address(&self) -> u64 {
        self.0.as_ptr() as u64
    }
}

impl Drop for Workgroup {
    fn drop(&mut self) {
        // SAFETY: `of_device` got it retained.
        unsafe { os_release(self.0.as_ptr()) };
    }
}

/// # Safety
/// `Q` and `T` are what the property takes and is.
unsafe fn get_property<Q, T>(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    qualifier: Option<&Q>,
    value: &mut T,
) -> Option<()> {
    let address = AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut size = size_of::<T>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            qualifier.map_or(0, |_| size_of::<Q>() as u32),
            qualifier.map_or(std::ptr::null(), |q| (&raw const *q).cast()),
            NonNull::from(&mut size),
            NonNull::from(value).cast(),
        )
    };
    (status == 0 && size as usize == size_of::<T>()).then_some(())
}

/// The present thread, which renders audio.
pub(crate) struct RealtimeThread {
    block_ns: u64,
    joined: Option<(*mut c_void, JoinToken)>,
    /// The one last tried, so that a workgroup that cannot be joined is not tried every block.
    workgroup: u64,
}

impl RealtimeThread {
    pub(crate) fn new(settings: &ThreadSettings) -> Result<Self, String> {
        let block_ns = settings.block_ns.load(Relaxed);
        set_realtime(block_ns)?;
        let mut thread = Self {
            block_ns,
            joined: None,
            workgroup: 0,
        };
        thread.update(settings);
        Ok(thread)
    }

    /// Follow changes of the block size and the output device. Allowed in real time.
    pub(crate) fn update(&mut self, settings: &ThreadSettings) {
        let block_ns = settings.block_ns.load(Relaxed);
        if block_ns != self.block_ns {
            self.block_ns = block_ns;
            let _ = set_realtime(block_ns);
        }
        let workgroup = settings.workgroup.load(Acquire);
        if workgroup != self.workgroup {
            self.leave();
            self.workgroup = workgroup;
            let workgroup = workgroup as *mut c_void;
            let mut token = JoinToken { sig: 0, opaque: [0; _] };
            // SAFETY: `ThreadSettings` keeps every workgroup alive. Only real-time threads may
            // join, which this one is.
            if unsafe { os_workgroup_join(workgroup, &mut token) } == 0 {
                self.joined = Some((workgroup, token));
            }
        }
    }

    fn leave(&mut self) {
        if let Some((workgroup, mut token)) = self.joined.take() {
            // SAFETY: this thread joined it, with this token.
            unsafe { os_workgroup_leave(workgroup, &mut token) };
        }
    }
}

impl Drop for RealtimeThread {
    fn drop(&mut self) {
        // Threads must not end while they are in one.
        self.leave();
    }
}

/// Let the present thread run as soon as it has work, like that of the audio device.
fn set_realtime(block_ns: u64) -> Result<(), String> {
    // More than 50 ms are refused.
    let block_ns = block_ns.clamp(500_000, 50_000_000);
    let block = ns_to_ticks(block_ns);
    let mut policy = libc::thread_time_constraint_policy {
        period: block,
        computation: block / 2,
        constraint: block,
        preemptible: 1,
    };
    // SAFETY: the policy matches its kind and size.
    let status = unsafe {
        libc::thread_policy_set(
            libc::pthread_mach_thread_np(libc::pthread_self()),
            libc::THREAD_TIME_CONSTRAINT_POLICY as _,
            (&raw mut policy).cast(),
            libc::THREAD_TIME_CONSTRAINT_POLICY_COUNT,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(format!("macOS refused a real-time audio thread ({status})"))
    }
}

#[allow(deprecated)] // In favour of a crate for just this.
fn ns_to_ticks(ns: u64) -> u32 {
    let mut base = libc::mach_timebase_info { numer: 0, denom: 0 };
    // SAFETY: fills in `base`.
    unsafe { libc::mach_timebase_info(&mut base) };
    (ns * base.denom.max(1) as u64 / base.numer.max(1) as u64) as u32
}

/// As many threads as macOS recommends for the workgroup, but none for the efficiency cores: one
/// of those would take several times as long for a track, and all others would wait for it.
pub(crate) fn recommended_threads(workgroup: Option<&Workgroup>) -> usize {
    let cores = sysctl(c"hw.perflevel0.physicalcpu")
        .or_else(|| sysctl(c"hw.physicalcpu"))
        .unwrap_or(1);
    let recommended = workgroup.map_or(cores, |workgroup| {
        // SAFETY: a valid workgroup. The attribute is unused and has to be null.
        unsafe { os_workgroup_max_parallel_threads(workgroup.0.as_ptr(), null_mut()) }
    });
    cores.min(recommended).max(1) as usize
}

fn sysctl(name: &CStr) -> Option<c_int> {
    let mut value: c_int = 0;
    let mut size = size_of::<c_int>();
    // SAFETY: writes at most `size` bytes to `value`.
    let status = unsafe {
        libc::sysctlbyname(name.as_ptr(), (&raw mut value).cast(), &mut size, null_mut(), 0)
    };
    (status == 0 && value > 0).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait};

    #[test]
    fn threads_follow_the_workgroup_of_the_output_device() {
        let device = cpal::default_host().default_output_device();
        let Some(uid) = device.and_then(|device| device.id().ok()) else {
            return; // Nothing to play on.
        };
        let workgroup = || Workgroup::of_device(uid.id()).expect("every device has a workgroup");
        assert!((1..=64).contains(&recommended_threads(Some(&workgroup()))));

        let settings = ThreadSettings::default();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut thread = RealtimeThread::new(&settings).unwrap();
                assert!(thread.joined.is_none());
                for _ in 0..2 {
                    settings.set_workgroup(workgroup());
                    settings.set_block_time(2_666_667);
                    thread.update(&settings);
                    assert!(thread.joined.is_some());
                }
            });
        });
    }

    #[test]
    fn unknown_devices_have_no_workgroup() {
        assert!(Workgroup::of_device("no such device").is_none());
    }
}
