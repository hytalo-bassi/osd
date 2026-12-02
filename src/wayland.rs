//! Low-level Wayland/Cairo plumbing that does not need application state:
//! shared-memory buffers, `memfd_create`, `timerfd`, and `ppoll`.
//!
//! The only `unsafe` code here is the mmap/munmap lifetime management for
//! wl_shm buffers and the libc timerfd/poll calls. Every invariant is
//! documented at the call site.

use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::ptr::NonNull;
use std::time::{Duration, Instant};

use wayland_client::protocol::{wl_buffer, wl_shm, wl_shm_pool};
use wayland_client::{Dispatch, QueueHandle};

/// A writable mapping that backs one wl_shm buffer.
pub struct BufferMapping {
    ptr: NonNull<u8>,
    len: usize,
}

impl BufferMapping {
    pub fn data_mut(&mut self) -> &mut [u8] {
        // SAFETY: `ptr`/`len` describe a live anonymous mapping owned by this
        // value. `&mut self` guarantees exclusive access for the returned
        // slice's lifetime.
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }
}

impl Drop for BufferMapping {
    fn drop(&mut self) {
        // SAFETY: the pointer/len pair came from a successful mmap of exactly
        // this length and is unmapped only here.
        unsafe {
            libc::munmap(self.ptr.as_ptr().cast(), self.len);
        }
    }
}

/// Create a memfd-backed ARGB8888 buffer and register it with wl_shm.
///
/// The returned mapping must be kept alive until the compositor sends
/// `wl_buffer.release` (or the process exits).
pub fn create_shm_buffer<State>(
    shm: &wl_shm::WlShm,
    qh: &QueueHandle<State>,
    width: i32,
    height: i32,
    id: u64,
) -> io::Result<(wl_buffer::WlBuffer, BufferMapping)>
where
    State: Dispatch<wl_shm_pool::WlShmPool, ()> + Dispatch<wl_buffer::WlBuffer, u64> + 'static,
{
    if width <= 0 || height <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid shm buffer size",
        ));
    }
    let stride = width
        .checked_mul(4)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "stride overflow"))?;
    let size = stride
        .checked_mul(height)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n <= i32::MAX as usize)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "buffer too large"))?;

    let name = c"osd-shm";
    // SAFETY: memfd_create with a static NUL-terminated name and valid flags.
    let raw_fd: RawFd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    if raw_fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: raw_fd is a newly owned file descriptor.
    let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

    // SAFETY: valid fd and a length within i32::MAX.
    if unsafe { libc::ftruncate(fd.as_raw_fd(), size as libc::off_t) } != 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: anonymous shared mapping of exactly `size` bytes; the pointer is
    // checked against MAP_FAILED before use.
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd.as_raw_fd(),
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        return Err(io::Error::last_os_error());
    }
    let mapping = BufferMapping {
        // SAFETY: mmap returned MAP_FAILED above; a non-null valid mapping now.
        ptr: unsafe { NonNull::new_unchecked(ptr.cast::<u8>()) },
        len: size,
    };

    let pool = shm.create_pool(fd.as_fd(), size as i32, qh, ());
    let buffer = pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, qh, id);
    pool.destroy();
    drop(fd);
    Ok((buffer, mapping))
}

pub fn create_timerfd() -> io::Result<OwnedFd> {
    // SAFETY: plain libc call with valid arguments.
    let fd = unsafe {
        libc::timerfd_create(
            libc::CLOCK_MONOTONIC,
            libc::TFD_NONBLOCK | libc::TFD_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd is newly owned.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Arm the timer for an absolute `Instant`, or disarm it with `None`.
pub fn arm_timer(fd: &OwnedFd, deadline: Option<Instant>) -> io::Result<()> {
    let spec = match deadline {
        Some(deadline) => {
            let mut remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                remaining = Duration::from_nanos(1);
            }
            libc::itimerspec {
                it_interval: libc::timespec {
                    tv_sec: 0,
                    tv_nsec: 0,
                },
                it_value: libc::timespec {
                    tv_sec: remaining.as_secs().min(i64::MAX as u64) as i64,
                    tv_nsec: i64::from(remaining.subsec_nanos()),
                },
            }
        }
        None => libc::itimerspec {
            it_interval: libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            },
            it_value: libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            },
        },
    };
    // SAFETY: fd is a valid timerfd, and `spec` is a valid absolute time spec
    // for a relative (0 flags) timer.
    let rc = unsafe { libc::timerfd_settime(fd.as_raw_fd(), 0, &spec, std::ptr::null_mut()) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn drain_timer(fd: &OwnedFd) {
    let mut value = 0u64;
    // SAFETY: reading the 8-byte expiration count from a valid timerfd.
    let _ = unsafe {
        libc::read(
            fd.as_raw_fd(),
            &mut value as *mut u64 as *mut libc::c_void,
            std::mem::size_of::<u64>(),
        )
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_arms_and_drains() {
        let fd = create_timerfd().unwrap();
        arm_timer(&fd, Some(Instant::now() + Duration::from_millis(2))).unwrap();
        std::thread::sleep(Duration::from_millis(10));
        drain_timer(&fd);
        arm_timer(&fd, None).unwrap();
    }
}
