//! Tie media tools to the lifetime of the VOID process that started them.
use std::process::Child;

/// Windows ends the child together with this process, even after a crash.
/// Best effort: a child outside the job still has its own timeout.
#[cfg(windows)]
pub fn end_with_parent(child: &Child) {
    use std::{
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        sync::LazyLock,
    };
    use windows::Win32::{
        Foundation::HANDLE,
        System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
    };

    fn create() -> windows::core::Result<OwnedHandle> {
        // SAFETY: an unnamed job with default security. The handle is not
        // inheritable, so no child can keep the job open after this process.
        let handle = unsafe { CreateJobObjectW(None, None) }?;
        // SAFETY: this successful call returned a new handle with no other owner.
        let job = unsafe { OwnedHandle::from_raw_handle(handle.0) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the job is live, and the pointer and size describe this local structure.
        unsafe {
            SetInformationJobObject(
                HANDLE(job.as_raw_handle()),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                u32::try_from(size_of_val(&limits)).unwrap_or(0),
            )?;
        }
        Ok(job)
    }

    // Never closed explicitly. The system closes it when the process ends.
    static JOB: LazyLock<Option<OwnedHandle>> = LazyLock::new(|| create().ok());
    if let Some(job) = JOB.as_ref() {
        // SAFETY: both handles are owned and stay open for this call.
        let _ = unsafe {
            AssignProcessToJobObject(HANDLE(job.as_raw_handle()), HANDLE(child.as_raw_handle()))
        };
    }
}

#[cfg(not(windows))]
pub const fn end_with_parent(_: &Child) {}
