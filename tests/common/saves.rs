//! Forced saves that a test counts and does not make.
//!
//! A test cannot see whether bytes reached the disk: that takes a power cut. A test of the
//! C interface cannot give it a device either, as it opens the image itself. So this
//! program has its own `fsync` and `fdatasync`. They call the next one in line (the
//! system's, or the one that `tests/nosync/` loaded), except on a thread that holds a
//! [`Saves`], where the request is counted and the descriptor checked. A request that is
//! missing fails that test. Linux on x86_64 and aarch64; elsewhere the saves are made and
//! nothing is counted.
//!
//! Not for a test about saves, their order, a crash or recovery. A program that a test
//! starts is not reached: those tests run through `tests/nosync/`.

use std::marker::PhantomData;

/// While this lives, this thread's saves are counted and not made. Dropping it fails the
/// test when the number asked for is not the number it was told to expect.
pub struct Saves {
    expected: u64,
    /// Not to be sent: the count is this thread's.
    _thread: PhantomData<*const ()>,
}

impl Saves {
    pub fn counted(expected: u64) -> Self {
        imp::start();
        Saves {
            expected,
            _thread: PhantomData,
        }
    }
}

impl Drop for Saves {
    fn drop(&mut self) {
        let asked = imp::stop();
        if let Some(asked) = asked.filter(|_| !std::thread::panicking()) {
            assert!(
                asked == self.expected,
                "{asked} saves were asked for, not {}",
                self.expected
            );
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod imp {
    use std::cell::Cell;
    use std::ffi::{c_char, c_int, c_long, c_void, CStr};

    #[cfg(target_arch = "x86_64")]
    const FSYNC: c_long = 74;
    #[cfg(target_arch = "x86_64")]
    const FDATASYNC: c_long = 75;
    #[cfg(target_arch = "aarch64")]
    const FSYNC: c_long = 82;
    #[cfg(target_arch = "aarch64")]
    const FDATASYNC: c_long = 83;
    const F_GETFD: c_int = 1;

    extern "C" {
        fn syscall(number: c_long, ...) -> c_long;
        fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
        fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
    }

    thread_local! {
        static ASKED: Cell<Option<u64>> = const { Cell::new(None) };
    }

    pub fn start() {
        assert!(
            ASKED.replace(Some(0)).is_none(),
            "this thread's saves are counted already"
        );
    }

    pub fn stop() -> Option<u64> {
        ASKED.replace(None)
    }

    /// The same call in the program's next library: the C library's, or the one that
    /// was loaded before it. A program without libraries asks the kernel.
    fn next(name: &CStr, number: c_long, fd: c_int) -> c_int {
        const RTLD_NEXT: *mut c_void = -1isize as *mut c_void;
        // SAFETY: the name ends in a zero byte. A symbol that is found is `fsync` or
        // `fdatasync`: each takes a descriptor and returns an int. The system call
        // takes the descriptor alone.
        unsafe {
            let found = dlsym(RTLD_NEXT, name.as_ptr());
            if found.is_null() {
                return syscall(number, fd) as c_int;
            }
            let call: extern "C" fn(c_int) -> c_int = std::mem::transmute(found);
            call(fd)
        }
    }

    fn save(name: &CStr, number: c_long, fd: c_int) -> c_int {
        // A thread that is ending has no count any more: the real call.
        let counted = ASKED
            .try_with(|asked| match asked.get() {
                Some(n) => {
                    asked.set(Some(n + 1));
                    true
                }
                None => false,
            })
            .unwrap_or(false);
        if counted {
            // SAFETY: F_GETFD only reads the descriptor's flags, and refuses one that is
            // not open, with errno set.
            unsafe { fcntl(fd, F_GETFD) }.min(0)
        } else {
            next(name, number, fd)
        }
    }

    #[no_mangle]
    pub extern "C" fn fsync(fd: c_int) -> c_int {
        save(c"fsync", FSYNC, fd)
    }

    #[no_mangle]
    pub extern "C" fn fdatasync(fd: c_int) -> c_int {
        save(c"fdatasync", FDATASYNC, fd)
    }

    /// The kernel refuses to sync a pipe, so success shows the call was not made, and
    /// failure that it was.
    #[test]
    fn saves_are_made_except_where_they_are_counted() {
        use super::Saves;
        let (reader, _writer) = std::io::pipe().unwrap();
        let file = std::fs::File::from(std::os::fd::OwnedFd::from(reader));
        assert!(file.sync_all().is_err(), "a real save");
        {
            let _saves = Saves::counted(3);
            file.sync_all().unwrap();
            file.sync_data().unwrap();
            assert_eq!(fsync(-1), -1, "a descriptor that is not open");
            let real = std::thread::scope(|s| s.spawn(|| file.sync_all().is_err()).join());
            assert!(real.unwrap(), "another thread makes its saves");
        }
        assert!(file.sync_data().is_err(), "a real save again");
    }

    #[test]
    #[should_panic(expected = "1 saves were asked for, not 2")]
    fn a_missing_save_fails_the_test() {
        let _saves = super::Saves::counted(2);
        let (reader, _writer) = std::io::pipe().unwrap();
        std::fs::File::from(std::os::fd::OwnedFd::from(reader))
            .sync_all()
            .unwrap();
    }
}

#[cfg(not(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
mod imp {
    pub fn start() {}

    pub fn stop() -> Option<u64> {
        None
    }
}
