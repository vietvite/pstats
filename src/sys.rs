//! Per-process counters from macOS. `usage`, `responsible` and `gpu_times` are adapted from macmon's process list:
//! MIT License, Copyright (c) 2024 vladkens, https://github.com/vladkens/macmon
use std::ffi::{c_char, c_int, c_void};
use std::sync::LazyLock;

use objc2::rc::{Retained, autoreleasepool};
use objc2_foundation::*;

pub struct Usage {
    /// What Activity Monitor calls Memory.
    pub memory: u64,
    pub disk_read: u64,
    pub disk_write: u64,
    pub energy_nj: u64,
}

/// Counters of one process. macOS refuses for other users' processes, which include the system's.
pub fn usage(pid: i32) -> Option<Usage> {
    // struct rusage_info_v6 is a 16 byte UUID followed by u64 fields, 464 bytes in all.
    let mut r = [0u64; 64];
    let ok = unsafe { libc::proc_pid_rusage(pid, 6, r.as_mut_ptr().cast()) } == 0;
    ok.then(|| Usage { memory: r[9], disk_read: r[18], disk_write: r[19], energy_nj: r[42] })
}

/// The path of the program a process runs.
pub fn program(pid: i32) -> Option<String> {
    let mut buf = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let len = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    (len > 0).then(|| String::from_utf8_lossy(&buf[..len as usize]).into_owned())
}

/// The process macOS holds responsible for another, such as Safari for its web pages. It answers
/// for the current user's processes only.
pub fn responsible(pid: i32) -> Option<i32> {
    // Apple doesn't document this call, so look it up: without it, apps still count by their path.
    static CALL: LazyLock<Option<extern "C" fn(c_int) -> c_int>> = LazyLock::new(|| unsafe {
        let call = libc::dlsym(libc::RTLD_DEFAULT, c"responsibility_get_pid_responsible_for_pid".as_ptr());
        (!call.is_null()).then(|| std::mem::transmute(call))
    });
    CALL.map(|call| call(pid)).filter(|&p| p > 0)
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingServices(port: u32, matching: *mut c_void, found: *mut u32) -> c_int;
    fn IORegistryEntryGetChildIterator(entry: u32, plane: *const c_char, found: *mut u32) -> c_int;
    fn IORegistryEntryGetRegistryEntryID(entry: u32, id: *mut u64) -> c_int;
    fn IORegistryEntryCreateCFProperty(entry: u32, key: &NSString, allocator: *const c_void, options: u32) -> *mut NSObject;
    fn IOIteratorNext(iterator: u32) -> u32;
    fn IOObjectRelease(object: u32) -> c_int;
}

/// An IOKit object, released when dropped. As an iterator it yields the objects it lists.
struct Io(u32);

impl Drop for Io {
    fn drop(&mut self) {
        unsafe { IOObjectRelease(self.0) };
    }
}

impl Iterator for Io {
    type Item = Io;
    fn next(&mut self) -> Option<Io> {
        let next = unsafe { IOIteratorNext(self.0) };
        (next != 0).then_some(Io(next))
    }
}

impl Io {
    fn property(&self, key: &NSString) -> Option<Retained<NSObject>> {
        // Core Foundation strings, arrays, dictionaries and numbers are the Foundation ones.
        unsafe { Retained::from_raw(IORegistryEntryCreateCFProperty(self.0, key, std::ptr::null(), 0)) }
    }
}

/// Every program's connection to the GPU: its id, owner ("pid 631, WindowServer") and GPU time so
/// far in nanoseconds.
pub fn gpu_times() -> Vec<(u64, String, u64)> {
    let mut out = vec![];
    autoreleasepool(|_| {
        let mut found = 0;
        // This call takes over the matching dictionary.
        if unsafe { IOServiceGetMatchingServices(0, IOServiceMatching(c"IOAccelerator".as_ptr()), &mut found) } != 0 {
            return;
        }
        for gpu in Io(found) {
            let mut found = 0;
            if unsafe { IORegistryEntryGetChildIterator(gpu.0, c"IOService".as_ptr(), &mut found) } != 0 {
                continue;
            }
            for client in Io(found) {
                let mut id = 0;
                let owner = client.property(ns_string!("IOUserClientCreator")).and_then(|o| o.downcast::<NSString>().ok());
                let (Some(owner), 0) = (owner, unsafe { IORegistryEntryGetRegistryEntryID(client.0, &mut id) }) else { continue };
                let queues = client.property(ns_string!("AppUsage")).and_then(|u| u.downcast::<NSArray>().ok());
                let spent = |queue: Retained<objc2::runtime::AnyObject>| {
                    let time = queue.downcast_ref::<NSDictionary>()?.objectForKey(ns_string!("accumulatedGPUTime"))?;
                    Some(time.downcast_ref::<NSNumber>()?.as_u64())
                };
                out.push((id, owner.to_string(), queues.iter().flat_map(|q| q.iter()).filter_map(spent).sum()));
            }
        }
    });
    out
}
