//! Small wrappers over the Win32 calls DriveLens needs. Each `unsafe` block is a single
//! call with buffers this module owns, sized as the API documents.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    GetVolumeNameForVolumeMountPointW,
};
use windows_sys::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
};
use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTimeAsFileTime};
use windows_sys::Win32::UI::Shell::{
    IsUserAnAdmin, SHEmptyRecycleBinW, SHFileOperationW, SHGetKnownFolderPath, SHQueryRecycleBinW,
    ShellExecuteW, SHFILEOPSTRUCTW, SHQUERYRBINFO,
};

pub const GIB: f64 = 1_073_741_824.0;

/// A NUL-terminated UTF-16 copy of `s`.
pub fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub struct Drive {
    pub letter: String,
    pub label: String,
    pub file_system: String,
    pub kind: &'static str,
    pub fixed: bool,
    pub total: u64,
    pub free: u64,
}

/// Every drive that is ready, in letter order.
pub fn drives() -> Vec<Drive> {
    // SAFETY: no arguments; returns a bit mask.
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .filter_map(|i| {
            let letter = format!("{}:", (b'A' + i) as char);
            let root = wide(&format!("{letter}\\"));
            // SAFETY: root is NUL-terminated.
            let kind = match unsafe { GetDriveTypeW(root.as_ptr()) } {
                2 => "Removable drive",
                3 => "Local disk",
                4 => "Network drive",
                6 => "RAM disk",
                _ => return None,
            };
            let (total, free) = space(&letter)?;
            let (label, file_system) = volume_info(&letter);
            Some(Drive {
                fixed: kind == "Local disk",
                letter,
                label,
                file_system,
                kind,
                total,
                free,
            })
        })
        .collect()
}

/// Total and free bytes, or None when the drive isn't ready.
pub fn space(drive: &str) -> Option<(u64, u64)> {
    let root = wide(&format!("{drive}\\"));
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    // SAFETY: root is NUL-terminated and the outputs are valid u64s.
    let ok = unsafe { GetDiskFreeSpaceExW(root.as_ptr(), &mut avail, &mut total, &mut free) };
    (ok != 0 && total > 0).then_some((total, free))
}

pub fn free_bytes(drive: &str) -> u64 {
    space(drive).map_or(0, |(_, f)| f)
}

/// Volume label and file system name, such as ("Windows", "NTFS").
pub fn volume_info(drive: &str) -> (String, String) {
    let root = wide(&format!("{drive}\\"));
    let mut name = [0u16; 261];
    let mut fs = [0u16; 261];
    // SAFETY: both buffers are as long as the lengths passed; the optional outputs are null.
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            name.as_mut_ptr(),
            261,
            null_mut(),
            null_mut(),
            null_mut(),
            fs.as_mut_ptr(),
            261,
        )
    };
    if ok == 0 {
        return (String::new(), String::new());
    }
    (from_wide(&name), from_wide(&fs))
}

pub fn is_admin() -> bool {
    // SAFETY: no arguments.
    unsafe { IsUserAnAdmin() != 0 }
}

/// Starts this program again with administrator rights. False if the person declined.
pub fn relaunch_as_admin() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let exe = wide(&exe.to_string_lossy());
    let verb = wide("runas");
    // SAFETY: all strings are NUL-terminated; a null window and directory are allowed.
    let h = unsafe { ShellExecuteW(null_mut(), verb.as_ptr(), exe.as_ptr(), null(), null(), 1) };
    h as isize > 32
}

/// Opens a web address in the default browser.
pub fn open_url(url: &str) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    let verb = wide("open");
    let target = wide(url);
    // SAFETY: as above.
    unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            null(),
            null(),
            1,
        )
    };
}

/// The shell's Recycle Bin calls expect a single-threaded apartment on the calling thread.
pub fn init_com() {
    // SAFETY: called once at the start of a thread this program owns.
    unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
}

/// Size and item count of this drive's Recycle Bin, as Windows reports it.
pub fn bin_size(drive: &str) -> Option<u64> {
    let root = wide(&format!("{drive}\\"));
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        i64Size: 0,
        i64NumItems: 0,
    };
    // SAFETY: cbSize is set as the API requires.
    let hr = unsafe { SHQueryRecycleBinW(root.as_ptr(), &mut info) };
    (hr == 0).then_some(info.i64Size.max(0) as u64)
}

/// How much more the Recycle Bin can take before Windows erases older items for good.
/// -1: unknown. -2: the bin deletes immediately, or the drive has none.
/// Read from the same settings Windows uses (after github.com/bionimic/disk-cleanup-report-skill).
pub fn bin_room(drive: &str) -> i64 {
    if !drives()
        .iter()
        .any(|d| d.letter.eq_ignore_ascii_case(drive) && d.fixed)
    {
        return -2;
    }
    let root = wide(&format!("{drive}\\"));
    let mut name = [0u16; 64];
    // SAFETY: the buffer holds the 50 characters a volume name needs.
    if unsafe { GetVolumeNameForVolumeMountPointW(root.as_ptr(), name.as_mut_ptr(), 64) } == 0 {
        return -1;
    }
    let name = from_wide(&name);
    let (Some(a), Some(b)) = (name.find('{'), name.find('}')) else {
        return -1;
    };
    let key = format!(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\{}",
        &name[a..=b]
    );
    let Some(nuke_max) = read_dwords(&key, &["NukeOnDelete", "MaxCapacity"]) else {
        return -1;
    };
    if nuke_max[0] == Some(1) {
        return -2;
    }
    match nuke_max[1] {
        Some(mb) if mb > 0 => {
            let used = bin_size(drive).unwrap_or(0) as i64;
            (i64::from(mb) * 1_048_576 - used).max(0)
        }
        _ => -1,
    }
}

fn read_dwords(key: &str, names: &[&str]) -> Option<Vec<Option<u32>>> {
    let k = wide(key);
    let mut h: HKEY = null_mut();
    // SAFETY: k is NUL-terminated; h receives the opened key, closed below.
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, k.as_ptr(), 0, KEY_READ, &mut h) } != 0 {
        return None;
    }
    let out = names
        .iter()
        .map(|n| {
            let n = wide(n);
            let (mut kind, mut value, mut len) = (0u32, 0u32, 4u32);
            // SAFETY: value is a 4-byte buffer and len says so.
            let r = unsafe {
                RegQueryValueExW(
                    h,
                    n.as_ptr(),
                    null(),
                    &mut kind,
                    (&mut value as *mut u32).cast(),
                    &mut len,
                )
            };
            (r == 0 && kind == 4).then_some(value)
        })
        .collect();
    // SAFETY: h was opened above.
    unsafe { RegCloseKey(h) };
    Some(out)
}

/// Moves a file or folder to the Recycle Bin. Windows asks before erasing anything too big for it.
pub fn recycle(path: &str) -> Result<(), String> {
    if path.len() > 259 {
        return Err("The path is too long for the Recycle Bin, so Windows would delete it for good. Use Delete permanently instead.".into());
    }
    let mut from: Vec<u16> = OsStr::new(path).encode_wide().collect();
    from.extend([0, 0]);
    let mut op = SHFILEOPSTRUCTW {
        hwnd: null_mut(),
        wFunc: 3, // FO_DELETE
        pFrom: from.as_ptr(),
        pTo: null(),
        // FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING
        fFlags: (0x40 | 0x10 | 0x4 | 0x400 | 0x4000) as _,
        fAnyOperationsAborted: 0,
        hNameMappings: null_mut(),
        lpszProgressTitle: null(),
    };
    // SAFETY: pFrom is double NUL-terminated and outlives the call.
    let r = unsafe { SHFileOperationW(&mut op) };
    if op.fAnyOperationsAborted != 0 {
        return Err("Stopped before everything was moved.".into());
    }
    if r != 0 {
        return Err(format!(
            "Windows couldn't move it to the Recycle Bin (code {r})."
        ));
    }
    Ok(())
}

pub fn empty_bin(drive: &str) -> Result<(), String> {
    let root = wide(&format!("{drive}\\"));
    // SAFETY: root is NUL-terminated; no confirmation, progress or sound.
    let hr = unsafe { SHEmptyRecycleBinW(null_mut(), root.as_ptr(), 0x1 | 0x2 | 0x4) };
    // 0: emptied. 0x80070012 or 1: it was already empty.
    if hr == 0 || hr == 1 || hr as u32 == 0x8007_0012 {
        Ok(())
    } else {
        Err(format!(
            "Windows couldn't empty the Recycle Bin (code {hr:#x})."
        ))
    }
}

/// The real location of a known folder, such as Documents, even when it was moved to OneDrive.
pub fn known_folder(id: &GUID) -> Option<String> {
    let mut p: windows_sys::core::PWSTR = null_mut();
    // SAFETY: p receives a string we free with CoTaskMemFree.
    let hr = unsafe { SHGetKnownFolderPath(id, 0, null_mut(), &mut p) };
    if hr != 0 || p.is_null() {
        return None;
    }
    // SAFETY: p is a NUL-terminated string from the shell.
    let len = (0..).take_while(|&i| unsafe { *p.add(i) } != 0).count();
    // SAFETY: len characters were just counted.
    let s = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, len) });
    // SAFETY: allocated by the shell for us.
    unsafe { CoTaskMemFree(p.cast()) };
    Some(s)
}

/// Now, in the 100-nanosecond units of file times.
pub fn now_filetime() -> u64 {
    let mut ft = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    // SAFETY: ft is a valid output.
    unsafe { GetSystemTimeAsFileTime(&mut ft) };
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

/// Local time as (year, month, day, hour, minute, second).
fn local_time() -> (u16, u16, u16, u16, u16, u16) {
    // SAFETY: SYSTEMTIME is plain data; GetLocalTime fills it.
    let mut t = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut t) };
    (t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// "12 Dec 2026, 8:29 PM", as the PowerShell version writes it.
pub fn scanned_at() -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (y, mo, d, h, mi, _) = local_time();
    let h12 = if h % 12 == 0 { 12 } else { h % 12 };
    format!(
        "{d} {} {y}, {h12}:{mi:02} {}",
        MONTHS[usize::from(mo.clamp(1, 12)) - 1],
        if h < 12 { "AM" } else { "PM" }
    )
}

/// "2026-12-12 20:29:48" for the deletion log.
pub fn log_stamp() -> String {
    let (y, mo, d, h, mi, s) = local_time();
    format!("{y}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
}
