//! Windows real-time audio optimizations: MMCSS, MXCSR (FTZ/DAZ), and timer resolution.
//!
//! MMCSS (Multimedia Class Scheduler Service) registers audio threads with "Audio"
//! characteristics to ensure glitch-free audio without monopolizing CPU from games.

#[cfg(windows)]
use windows_sys::Win32::Media::timeBeginPeriod;
#[cfg(windows)]
use windows_sys::Win32::Media::timeEndPeriod;
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, SetThreadInformation, SetThreadPriority, ThreadPowerThrottling,
    THREAD_POWER_THROTTLING_CURRENT_VERSION, THREAD_POWER_THROTTLING_EXECUTION_SPEED,
    THREAD_POWER_THROTTLING_STATE, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_BELOW_NORMAL,
};

/// Sets FTZ (Flush-To-Zero) and DAZ (Denormals-Are-Zero) on the current thread's MXCSR.
///
/// This prevents CPU stalls caused by subnormal/denormal floating-point numbers in IIR filters.
/// Note: MXCSR register state is per-thread and must be called inside the worker thread itself.
pub fn set_ftz_daz() {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        let mut mxcsr: u32 = 0;
        // Read current MXCSR register
        std::arch::asm!("stmxcsr [{}]", in(reg) &mut mxcsr, options(nostack));
        // Bit 15: FTZ (Flush-To-Zero)
        // Bit 6:  DAZ (Denormals-Are-Zero)
        mxcsr |= (1 << 15) | (1 << 6);
        // Write back updated MXCSR register
        std::arch::asm!("ldmxcsr [{}]", in(reg) &mxcsr, options(nostack));
    }
}

/// Guard structure that manages Windows 1 ms timer period (`timeBeginPeriod(1)`).
/// Automatically restores default timer resolution on Drop.
pub struct TimerResolutionGuard {
    active: bool,
}

impl TimerResolutionGuard {
    pub fn new() -> Self {
        #[cfg(windows)]
        unsafe {
            let res = timeBeginPeriod(1);
            Self { active: res == 0 }
        }
        #[cfg(not(windows))]
        Self { active: false }
    }
}

impl Default for TimerResolutionGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TimerResolutionGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        if self.active {
            unsafe {
                timeEndPeriod(1);
            }
        }
    }
}

#[cfg(windows)]
static AVRT_LIB: std::sync::OnceLock<windows_sys::Win32::Foundation::HMODULE> =
    std::sync::OnceLock::new();

#[cfg(windows)]
fn get_avrt_lib() -> windows_sys::Win32::Foundation::HMODULE {
    *AVRT_LIB.get_or_init(|| unsafe {
        windows_sys::Win32::System::LibraryLoader::LoadLibraryA(c"avrt.dll".as_ptr() as *const u8)
    })
}

/// Guard structure managing MMCSS registration on Windows.
/// Automatically calls `AvRevertMmThreadCharacteristics` on Drop when the thread terminates.
pub struct MmcssGuard {
    #[allow(dead_code)]
    handle: *mut core::ffi::c_void,
    #[cfg(windows)]
    revert: Option<
        unsafe extern "system" fn(*mut core::ffi::c_void) -> windows_sys::Win32::Foundation::BOOL,
    >,
}

unsafe impl Send for MmcssGuard {}

impl Drop for MmcssGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        if !self.handle.is_null() {
            if let Some(revert) = self.revert {
                unsafe {
                    let _ = revert(self.handle);
                }
            }
        }
    }
}

/// Sets the current thread to audio priority and registers with MMCSS "Audio" (AVRT_PRIORITY_NORMAL).
/// Worker audio thread is explicitly exempted from EcoQoS power throttling.
/// If MMCSS registration fails, falls back to THREAD_PRIORITY_ABOVE_NORMAL.
pub fn set_audio_thread_priority() -> Option<MmcssGuard> {
    #[cfg(windows)]
    unsafe {
        let thread = GetCurrentThread();

        // Worker audio thread explicitly NOT EcoQoS: StateMask = 0
        let mut s = THREAD_POWER_THROTTLING_STATE {
            Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: 0,
        };
        let _ = SetThreadInformation(
            thread,
            ThreadPowerThrottling,
            &mut s as *mut _ as *const _,
            std::mem::size_of_val(&s) as u32,
        );

        use windows_sys::Win32::System::LibraryLoader::GetProcAddress;

        let avrt = get_avrt_lib();
        if avrt != 0 {
            type AvSetMmFn =
                unsafe extern "system" fn(*const u8, *mut u32) -> *mut core::ffi::c_void;
            type AvSetPriorityFn =
                unsafe extern "system" fn(
                    *mut core::ffi::c_void,
                    i32,
                ) -> windows_sys::Win32::Foundation::BOOL;
            type AvRevertFn = unsafe extern "system" fn(
                *mut core::ffi::c_void,
            )
                -> windows_sys::Win32::Foundation::BOOL;

            let proc_char =
                GetProcAddress(avrt, c"AvSetMmThreadCharacteristicsA".as_ptr() as *const u8);
            if let Some(av_set_mm) = proc_char {
                let av_set_mm: AvSetMmFn = std::mem::transmute(av_set_mm);
                let mut task_index = 0u32;
                let handle = av_set_mm(c"Audio".as_ptr() as *const u8, &mut task_index);
                if !handle.is_null() {
                    let proc_prio =
                        GetProcAddress(avrt, c"AvSetMmThreadPriority".as_ptr() as *const u8);
                    if let Some(av_set_prio) = proc_prio {
                        let av_set_prio: AvSetPriorityFn = std::mem::transmute(av_set_prio);
                        const AVRT_PRIORITY_NORMAL: i32 = 0;
                        let _ = av_set_prio(handle, AVRT_PRIORITY_NORMAL);
                    }
                    let proc_revert = GetProcAddress(
                        avrt,
                        c"AvRevertMmThreadCharacteristics".as_ptr() as *const u8,
                    );
                    let revert: Option<AvRevertFn> = proc_revert.map(|p| std::mem::transmute(p));

                    return Some(MmcssGuard { handle, revert });
                }
            }
        }

        let _ = SetThreadPriority(thread, THREAD_PRIORITY_ABOVE_NORMAL);
        None
    }
    #[cfg(not(windows))]
    None
}

/// Sets thread priority to BELOW_NORMAL and enables EcoQoS (ThreadPowerThrottling) for non-audio threads:
/// control, telemetry, voice test, sound report, shortcut writer.
pub fn set_background_thread() {
    #[cfg(windows)]
    unsafe {
        let thread = GetCurrentThread();
        SetThreadPriority(thread, THREAD_PRIORITY_BELOW_NORMAL);
        // EcoQoS per-thread (Windows 11; ignored silently on Windows 10)
        let mut s = THREAD_POWER_THROTTLING_STATE {
            Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
        };
        let _ = SetThreadInformation(
            thread,
            ThreadPowerThrottling,
            &mut s as *mut _ as *const _,
            std::mem::size_of_val(&s) as u32,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ftz_daz_does_not_panic() {
        set_ftz_daz();
    }

    #[test]
    fn test_timer_guard_lifecycle() {
        let guard = TimerResolutionGuard::new();
        drop(guard);
    }

    #[test]
    fn test_audio_priority_call() {
        let _ = set_audio_thread_priority();
    }

    #[test]
    fn test_background_thread_call() {
        set_background_thread();
    }
}
