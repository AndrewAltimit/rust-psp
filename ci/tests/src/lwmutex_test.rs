//! Regression tests for the lightweight mutex imports, which `std::sync::Mutex` is built on.
//!
//! Lock, try-lock and unlock were once imported from a library that does not export them, so the
//! calls did nothing. The lock count in the work area shows whether they reached the firmware.

use core::ptr::null_mut;
use psp::sys::{self, SceKernelLwMutexWork, SceUid};
use psp::test_runner::TestRunner;

pub fn test_main(test_runner: &mut TestRunner) {
    let mut work = SceKernelLwMutexWork {
        lock_count: 0,
        lock_thread: SceUid(0),
        attr: 0,
        num_wait_threads: 0,
        uid: SceUid(0),
        pad: [0; 3],
    };
    let work: *mut SceKernelLwMutexWork = &mut work;
    // The firmware changes the work area behind the compiler's back.
    let count = || unsafe { (&raw const (*work).lock_count).read_volatile() };

    // Attribute 0: not recursive, as std creates it.
    let created =
        unsafe { sys::sceKernelCreateLwMutex(work, b"ci_lwmutex\0".as_ptr(), 0, 0, null_mut()) };
    test_runner.check("lwmutex_create", created, 0);

    let locked = unsafe { sys::sceKernelLockLwMutex(work, 1, null_mut()) };
    test_runner.check("lwmutex_lock", (locked, count()), (0, 1));

    let again = unsafe { sys::sceKernelTryLockLwMutex(work, 1) };
    test_runner.check(
        "lwmutex_try_lock_fails_while_held",
        (again < 0, count()),
        (true, 1),
    );

    let unlocked = unsafe { sys::sceKernelUnlockLwMutex(work, 1) };
    test_runner.check("lwmutex_unlock", (unlocked, count()), (0, 0));

    let retried = unsafe { sys::sceKernelTryLockLwMutex(work, 1) };
    test_runner.check("lwmutex_try_lock_when_free", (retried, count()), (0, 1));
    unsafe { sys::sceKernelUnlockLwMutex(work, 1) };

    let locked_cb = unsafe { sys::sceKernelLockLwMutexCB(work, 1, null_mut()) };
    test_runner.check("lwmutex_lock_cb", (locked_cb, count()), (0, 1));
    unsafe { sys::sceKernelUnlockLwMutex(work, 1) };

    let deleted = unsafe { sys::sceKernelDeleteLwMutex(work) };
    test_runner.check("lwmutex_delete", deleted, 0);
}
