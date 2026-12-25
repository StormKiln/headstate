use super::model::Volume;
use std::{
    fs::Metadata,
    path::Path,
    sync::{atomic::AtomicBool, Arc},
};

#[derive(Clone, Debug)]
pub struct FileFacts {
    pub identity: String,
    pub volume: String,
    pub logical: u64,
    pub allocated: Option<u64>,
    pub links: u64,
}
#[cfg(unix)]
pub fn file_facts(_path: &Path, metadata: &Metadata) -> Result<FileFacts, String> {
    use std::os::unix::fs::MetadataExt;
    Ok(FileFacts {
        identity: format!("{}:{}", metadata.dev(), metadata.ino()),
        volume: metadata.dev().to_string(),
        logical: metadata.len(),
        allocated: metadata.blocks().checked_mul(512),
        links: metadata.nlink(),
    })
}
#[cfg(windows)]
pub fn file_facts(path: &Path, metadata: &Metadata) -> Result<FileFacts, String> {
    windows::facts(path, metadata).map_err(|e| e.to_string())
}
/// Like [`file_facts`], but keeps the `io::Error` so callers can tell
/// `NotFound` from `PermissionDenied`.
pub fn file_facts_io(path: &Path, metadata: &Metadata) -> std::io::Result<FileFacts> {
    #[cfg(windows)]
    {
        windows::facts(path, metadata)
    }
    #[cfg(not(windows))]
    {
        file_facts(path, metadata).map_err(std::io::Error::other)
    }
}
#[cfg(not(any(unix, windows)))]
pub fn file_facts(_path: &Path, _metadata: &Metadata) -> Result<FileFacts, String> {
    Err("File allocation and identity are unavailable on this platform".into())
}

/// The identity of what `path` resolves to, following links (a junction or
/// symlink root gives its target's identity). The same format as the walker's
/// directory identities ([`walk_identity`]), so the two can be compared.
pub fn followed_identity(path: &Path) -> std::io::Result<String> {
    #[cfg(windows)]
    {
        windows::followed_identity(path)
    }
    #[cfg(not(windows))]
    {
        let metadata = std::fs::metadata(path)?;
        file_facts_io(path, &metadata).map(|facts| walk_identity(facts.identity, &metadata))
    }
}

/// The identity a long walk compares. Linux filesystems hand a deleted
/// folder's inode number to a new one, so the creation time is part of it
/// there, as it already is on Windows. Left out on macOS, where APFS does not
/// reuse the number and a tool that sets old dates also moves the creation time.
pub fn walk_identity(identity: String, metadata: &Metadata) -> String {
    let created = if cfg!(target_os = "linux") {
        metadata
            .created()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
    } else {
        None
    };
    with_creation_time(identity, created)
}
fn with_creation_time(identity: String, created: Option<std::time::Duration>) -> String {
    match created {
        Some(at) => format!("{identity}:{}", at.as_nanos()),
        None => identity,
    }
}

/// The current user's SID as text, for the per-user Recycle Bin folder.
#[cfg(windows)]
pub fn current_user_sid() -> Option<String> {
    windows::current_user_sid()
}

pub fn volumes(stop: &Arc<AtomicBool>) -> Vec<Volume> {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let mut out: Vec<Volume> = disks.iter().map(|d| {
        let facts = std::fs::symlink_metadata(d.mount_point()).ok().and_then(|m| file_facts(d.mount_point(), &m).ok());
        let apfs = d.file_system().to_string_lossy().eq_ignore_ascii_case("apfs");
        Volume { id: format!("unverified:{}", d.mount_point().display()), device: facts.map(|f| f.volume).unwrap_or_default(), identity_stable: false, mount: d.mount_point().to_string_lossy().into_owned(), label: d.name().to_string_lossy().into_owned(), scope: if apfs { "APFS scope not yet verified" } else { "filesystem" }.into(), capacity: Some(d.total_space().to_string()), available: Some(d.available_space().to_string()), used: if apfs { None } else { d.total_space().checked_sub(d.available_space()).map(|n| n.to_string()) }, method: "filesystem-reported-total-minus-available".into(), limitation: Some("File allocation can include shared extents. Reclaimable space is not established.".into()) }
    }).collect();
    #[cfg(target_os = "macos")]
    if let Ok(value) = apfs_metadata(stop) {
        apply_apfs(&mut out, &value);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = stop;
    identify_volumes(&mut out);
    out.sort_by(|a, b| a.mount.cmp(&b.mount));
    out
}

/// The mount of the macOS Data volume, which holds every user folder. The
/// sealed system volume mounted at `/` reports the same device number.
const MACOS_DATA_MOUNT: &str = "/System/Volumes/Data";

/// The one rule for naming the volume that holds a path, shared by the
/// inventory and the home scan so both name the same volume. Volumes sharing a
/// device (the sealed system volume and the Data volume on a stock Mac) are
/// told apart by a stable fact, the Data mount, never by the order the list
/// came in or by whether `diskutil` answered.
pub fn volume_for_device<'a>(volumes: &'a [Volume], device: &str) -> Option<&'a Volume> {
    if device.is_empty() {
        return None;
    }
    let mut same = volumes.iter().filter(|v| v.device == device);
    let first = same.next()?;
    Some(
        std::iter::once(first)
            .chain(same)
            .find(|v| v.mount == MACOS_DATA_MOUNT)
            .unwrap_or(first),
    )
}

fn identify_volumes(volumes: &mut [Volume]) {
    #[cfg(target_os = "linux")]
    if let Ok(entries) = std::fs::read_dir("/dev/disk/by-uuid") {
        for entry in entries.take(512).flatten() {
            let Ok(target) = entry.path().canonicalize() else {
                continue;
            };
            for volume in volumes.iter_mut() {
                if std::path::Path::new(&volume.label)
                    .canonicalize()
                    .ok()
                    .as_ref()
                    == Some(&target)
                {
                    volume.id = format!("filesystem-uuid:{}", entry.file_name().to_string_lossy());
                    volume.identity_stable = true;
                }
            }
        }
    }
    #[cfg(windows)]
    for volume in volumes.iter_mut() {
        if let Some(guid) = windows::volume_guid(Path::new(&volume.mount)) {
            volume.id = guid;
            volume.identity_stable = true;
        }
    }
    let _ = volumes;
}
#[cfg(target_os = "macos")]
pub(super) fn apfs_metadata(stop: &Arc<AtomicBool>) -> Result<serde_json::Value, String> {
    use std::ffi::OsStr;
    let plist = super::process::read(
        "/usr/sbin/diskutil",
        &[OsStr::new("apfs"), OsStr::new("list"), OsStr::new("-plist")],
        None,
        stop,
    )?;
    let json = super::process::read(
        "/usr/bin/plutil",
        &[
            OsStr::new("-convert"),
            OsStr::new("json"),
            OsStr::new("-o"),
            OsStr::new("-"),
            OsStr::new("--"),
            OsStr::new("-"),
        ],
        Some(&plist),
        stop,
    )?;
    serde_json::from_slice(&json).map_err(|e| e.to_string())
}
#[cfg(any(target_os = "macos", test))]
pub fn apply_apfs(volumes: &mut [Volume], payload: &serde_json::Value) {
    apply_apfs_devices(volumes, payload, |path| mount_device(Path::new(path)));
}
#[cfg(any(target_os = "macos", test))]
pub fn apply_apfs_devices(
    volumes: &mut [Volume],
    payload: &serde_json::Value,
    resolve: impl Fn(&str) -> Option<String>,
) {
    let Some(containers) = payload.get("Containers").and_then(|v| v.as_array()) else {
        return;
    };
    for container in containers {
        let Some(members) = container.get("Volumes").and_then(|v| v.as_array()) else {
            continue;
        };
        for member in members {
            let mount = member.get("MountPoint").and_then(|v| v.as_str());
            let device = member.get("DeviceIdentifier").and_then(|v| v.as_str());
            for volume in volumes.iter_mut().filter(|v| {
                mount == Some(v.mount.as_str())
                    || device.is_some_and(|expected| resolve(&v.mount).as_deref() == Some(expected))
            }) {
                // Keep the device identity used by the file walker as the ledger key;
                // record persistent UUID separately in the method/scope fingerprint.
                let Some(uuid) = member.get("APFSVolumeUUID").and_then(|v| v.as_str()) else {
                    continue;
                };
                let Some(used) = member.get("CapacityInUse").and_then(|v| v.as_u64()) else {
                    continue;
                };
                volume.id = format!("apfs:{uuid}");
                volume.identity_stable = true;
                volume.scope =
                    format!("APFS volume {uuid}; capacity and available shared with its container");
                volume.used = Some(used.to_string());
                volume.capacity = container
                    .get("CapacityCeiling")
                    .and_then(|v| v.as_u64())
                    .map(|v| v.to_string());
                volume.available = container
                    .get("CapacityFree")
                    .and_then(|v| v.as_u64())
                    .map(|v| v.to_string());
                volume.method = "apfs-volume-capacity-in-use".into();
                volume.limitation = Some("Used space is this volume's reported allocation; capacity and available are shared by its APFS container. Clones and snapshots can prevent exact folder reconciliation.".into());
            }
        }
    }
}

// Match the mounted BSD device, never the user-editable volume label. A mounted
// snapshot whose identifier differs from its volume remains unknown rather than
// guessing away a snapshot suffix or using the shared container's used bytes.
#[cfg(any(target_os = "macos", test))]
fn mount_device(path: &Path) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut facts: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statfs(path.as_ptr(), &mut facts) } != 0 {
            return None;
        }
        let name = unsafe { std::ffi::CStr::from_ptr(facts.f_mntfromname.as_ptr()) }
            .to_str()
            .ok()?;
        Some(name.strip_prefix("/dev/")?.to_owned())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        None
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    #[repr(C)]
    struct Info {
        attributes: u32,
        created: [u32; 2],
        accessed: [u32; 2],
        written: [u32; 2],
        volume: u32,
        size_high: u32,
        size_low: u32,
        links: u32,
        index_high: u32,
        index_low: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *mut std::ffi::c_void,
            creation: u32,
            flags: u32,
            template: *mut std::ffi::c_void,
        ) -> *mut std::ffi::c_void;
        fn GetFileInformationByHandle(handle: *mut std::ffi::c_void, info: *mut Info) -> i32;
        fn GetFileInformationByHandleEx(
            handle: *mut std::ffi::c_void,
            class: i32,
            info: *mut std::ffi::c_void,
            size: u32,
        ) -> i32;
        fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
        fn GetCompressedFileSizeW(name: *const u16, high: *mut u32) -> u32;
        fn SetLastError(error: u32);
        fn GetLastError() -> u32;
        fn GetVolumeNameForVolumeMountPointW(mount: *const u16, name: *mut u16, size: u32) -> i32;
    }
    pub fn volume_guid(path: &Path) -> Option<String> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut out = [0u16; 64];
        if unsafe { GetVolumeNameForVolumeMountPointW(wide.as_ptr(), out.as_mut_ptr(), 64) } == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(
            &out[..out.iter().position(|c| *c == 0).unwrap_or(out.len())],
        ))
    }
    fn identity_of(info: &Info) -> String {
        format!(
            "{}:{}:{}:{}:{}",
            info.volume, info.index_high, info.index_low, info.created[0], info.created[1]
        )
    }
    /// FILE_STANDARD_INFO, class 1 of GetFileInformationByHandleEx.
    #[repr(C)]
    struct StandardInfo {
        allocation_size: i64,
        end_of_file: i64,
        links: u32,
        delete_pending: u8,
        directory: u8,
    }
    /// Opens `path` for metadata only and reads its file information, and the
    /// allocation size from the same handle. `flags` decides whether a reparse
    /// point is followed. Reading the size from the handle matters: sizing by
    /// name follows a reparse point, which an app execution alias refuses.
    fn query(path: &[u16], flags: u32) -> std::io::Result<(Info, Option<u64>)> {
        // SAFETY: `path` is NUL-terminated and outlives the call; the handle is
        // checked against INVALID_HANDLE_VALUE, closed exactly once, and `info`
        // is a plain struct that GetFileInformationByHandle fills.
        unsafe {
            let handle = CreateFileW(
                path.as_ptr(),
                0,
                7,
                std::ptr::null_mut(),
                3,
                flags,
                std::ptr::null_mut(),
            );
            if handle as isize == -1 {
                return Err(std::io::Error::last_os_error());
            }
            let mut info: Info = std::mem::zeroed();
            let ok = GetFileInformationByHandle(handle, &mut info);
            let error = std::io::Error::last_os_error();
            let mut standard: StandardInfo = std::mem::zeroed();
            let sized = ok != 0
                && GetFileInformationByHandleEx(
                    handle,
                    1,
                    (&mut standard as *mut StandardInfo).cast(),
                    std::mem::size_of::<StandardInfo>() as u32,
                ) != 0;
            CloseHandle(handle);
            if ok == 0 {
                return Err(error);
            }
            Ok((
                info,
                (sized && standard.allocation_size >= 0).then_some(standard.allocation_size as u64),
            ))
        }
    }
    pub fn facts(path: &Path, metadata: &Metadata) -> std::io::Result<FileFacts> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        // Metadata access only, share read/write/delete, open existing, no reparse traversal.
        let (info, handle_allocation) = query(&wide, 0x02200000)?;
        // SAFETY: `wide` is NUL-terminated; the out-pointer is a live local.
        let allocated = handle_allocation.or_else(|| unsafe {
            SetLastError(0);
            let mut high = 0;
            let low = GetCompressedFileSizeW(wide.as_ptr(), &mut high);
            if low == u32::MAX && GetLastError() != 0 {
                None
            } else {
                Some((u64::from(high) << 32) | u64::from(low))
            }
        });
        Ok(FileFacts {
            identity: identity_of(&info),
            volume: info.volume.to_string(),
            logical: metadata.len(),
            allocated,
            links: u64::from(info.links),
        })
    }
    /// FILE_FLAG_BACKUP_SEMANTICS without OPEN_REPARSE_POINT: a junction or
    /// symlink resolves to its target.
    pub fn followed_identity(path: &Path) -> std::io::Result<String> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        query(&wide, 0x02000000).map(|(info, _)| identity_of(&info))
    }
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(
            process: *mut std::ffi::c_void,
            access: u32,
            token: *mut *mut std::ffi::c_void,
        ) -> i32;
        fn GetTokenInformation(
            token: *mut std::ffi::c_void,
            class: u32,
            info: *mut std::ffi::c_void,
            length: u32,
            returned: *mut u32,
        ) -> i32;
        fn ConvertSidToStringSidW(sid: *mut std::ffi::c_void, out: *mut *mut u16) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn LocalFree(memory: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    }
    pub fn current_user_sid() -> Option<String> {
        const TOKEN_QUERY: u32 = 8;
        const TOKEN_USER: u32 = 1;
        // SAFETY: every pointer is to a live local or buffer; the token handle
        // is closed once; the string from ConvertSidToStringSidW is freed with
        // LocalFree after it is copied. The buffer is sized by the first call
        // and the SID pointer inside TOKEN_USER points into that same buffer.
        unsafe {
            let mut token = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return None;
            }
            let mut needed = 0u32;
            GetTokenInformation(token, TOKEN_USER, std::ptr::null_mut(), 0, &mut needed);
            let mut buffer = vec![0u8; needed as usize];
            let mut sid_text = None;
            if needed > 0
                && GetTokenInformation(
                    token,
                    TOKEN_USER,
                    buffer.as_mut_ptr().cast(),
                    needed,
                    &mut needed,
                ) != 0
            {
                // The buffer is a Vec<u8>, so the pointer inside it is not
                // guaranteed to be aligned: read it unaligned.
                let sid = (buffer.as_ptr() as *const *mut std::ffi::c_void).read_unaligned();
                let mut out: *mut u16 = std::ptr::null_mut();
                if ConvertSidToStringSidW(sid, &mut out) != 0 && !out.is_null() {
                    let mut len = 0;
                    while *out.add(len) != 0 {
                        len += 1;
                    }
                    sid_text = Some(String::from_utf16_lossy(std::slice::from_raw_parts(
                        out, len,
                    )));
                    LocalFree(out.cast());
                }
            }
            CloseHandle(token);
            sid_text
        }
    }
}

pub fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.is_symlink()
    }
}

#[cfg(test)]
mod volume_tests {
    use super::*;

    fn vol(id: &str, device: &str, mount: &str) -> Volume {
        Volume {
            id: id.into(),
            device: device.into(),
            identity_stable: false,
            mount: mount.into(),
            label: String::new(),
            scope: String::new(),
            capacity: None,
            used: None,
            available: None,
            method: String::new(),
            limitation: None,
        }
    }

    #[test]
    fn a_reused_inode_with_another_creation_time_is_another_identity() {
        let at = |n| Some(std::time::Duration::from_nanos(n));
        let id = |created| with_creation_time("1:42".into(), created);
        assert_ne!(id(at(5)), id(at(6)));
        assert_eq!(id(at(5)), id(at(5)));
        assert_eq!(id(None), "1:42", "no creation time is not a time of zero");
    }

    #[test]
    fn the_data_volume_wins_a_shared_device_whatever_the_order_or_the_ids() {
        for order in [[0usize, 1], [1, 0]] {
            let all = [
                vol("unverified:/", "7", "/"),
                vol("unverified:/System/Volumes/Data", "7", MACOS_DATA_MOUNT),
            ];
            let list: Vec<Volume> = order.iter().map(|&i| all[i].clone()).collect();
            assert_eq!(
                volume_for_device(&list, "7").unwrap().mount,
                MACOS_DATA_MOUNT
            );
        }
    }

    #[test]
    fn without_a_data_volume_the_first_match_stays_and_nothing_matches_an_empty_or_unknown_device()
    {
        let list = [
            vol("a", "1", "/"),
            vol("b", "1", "/mnt/bind"),
            vol("c", "2", "/data"),
        ];
        assert_eq!(volume_for_device(&list, "1").unwrap().id, "a");
        assert!(volume_for_device(&list, "").is_none());
        assert!(volume_for_device(&list, "9").is_none());
    }
}
