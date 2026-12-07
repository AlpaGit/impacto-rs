//! The local date and time, which the game stamps on its save slots (`GetLocalTime`,
//! `Game.exe` 0x4792C0).

use impacto_vm::save::SaveTime;

/// The local date and time now.
#[cfg(windows)]
pub fn local_time() -> SaveTime {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;

    // SAFETY: SYSTEMTIME is plain integers, valid when zeroed.
    let mut t: SYSTEMTIME = unsafe { std::mem::zeroed() };
    // SAFETY: `t` is a valid, writable SYSTEMTIME for the duration of the call, which only
    // writes it.
    unsafe { GetLocalTime(&mut t) };
    // Windows keeps these in range (month 1 to 12, hour below 24...).
    let byte = |v: u16| u8::try_from(v).unwrap_or(u8::MAX);
    SaveTime {
        year: t.wYear,
        month: byte(t.wMonth),
        day: byte(t.wDay),
        hour: byte(t.wHour),
        minute: byte(t.wMinute),
        second: byte(t.wSecond),
    }
}

/// The local date and time now; the epoch if the C library cannot tell.
#[cfg(unix)]
pub fn local_time() -> SaveTime {
    // SAFETY: `time` accepts a null pointer and only returns the time.
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    // SAFETY: `tm` is plain integers (and a pointer the call sets), valid when zeroed.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call; localtime_r is the thread-safe form and
    // only writes `tm`.
    if unsafe { libc::localtime_r(&now, &mut tm) }.is_null() {
        tracing::warn!("no local time: saves are stamped with the epoch");
        return SaveTime::default();
    }
    let byte = |v: libc::c_int| u8::try_from(v).unwrap_or(u8::MAX);
    SaveTime {
        year: u16::try_from(tm.tm_year + 1900).unwrap_or(u16::MAX),
        // tm_mon counts from 0, SYSTEMTIME's month from 1.
        month: byte(tm.tm_mon + 1),
        day: byte(tm.tm_mday),
        hour: byte(tm.tm_hour),
        minute: byte(tm.tm_min),
        // tm_sec may be 60 on a leap second.
        second: byte(tm.tm_sec.min(59)),
    }
}
