//! Codex Desktop unpacks the CLI under a build-specific directory. Check the
//! signature before using a discovery candidate, without starting it.

use std::fs::{self, File};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HWND, INVALID_HANDLE_VALUE};
use windows::Win32::Security::Cryptography::{
    szOID_ORGANIZATION_NAME, CertGetNameStringW, CERT_NAME_ATTR_TYPE,
};
use windows::Win32::Security::WinTrust::*;
use windows::Win32::Storage::FileSystem::{
    FileBasicInfo, FileIdInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_BASIC_INFO, FILE_ID_INFO, FILE_SHARE_READ,
};

pub(super) fn in_bin(path: &Path, bin: &Path) -> bool {
    let mut parts = path.components();
    bin.components().all(|p| {
        parts
            .next()
            .is_some_and(|q| p.as_os_str().eq_ignore_ascii_case(q.as_os_str()))
    })
}

fn regular(path: &Path) -> Option<fs::Metadata> {
    let meta = path.symlink_metadata().ok()?;
    (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0).then_some(meta)
}

pub(super) fn discover(bin: &Path, trusted: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    // The same bin holds other tools and old runtimes. Never recurse or
    // follow a junction, and bound both enumeration and signature checks.
    if !regular(bin)?.is_dir() {
        return None;
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(bin).ok()?.take(64).flatten() {
        let name = entry.file_name();
        let hash = name.as_encoded_bytes();
        if !(8..=64).contains(&hash.len())
            || !hash.iter().all(u8::is_ascii_hexdigit)
            || !regular(&entry.path()).is_some_and(|m| m.is_dir())
        {
            continue;
        }
        let path = entry.path().join("codex.exe");
        if let Some(meta) = regular(&path).filter(fs::Metadata::is_file) {
            files.push((meta.last_write_time(), path));
        }
    }
    files.sort_unstable_by(|a, b| b.cmp(a));
    files
        .into_iter()
        .take(4)
        .map(|(_, path)| path)
        .find(|p| trusted(p))
}

#[derive(PartialEq, Eq)]
struct Stamp {
    id: FILE_ID_INFO,
    changed: i64,
    written: i64,
}

fn stamp(handle: HANDLE) -> Option<Stamp> {
    let mut id = FILE_ID_INFO::default();
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: both buffers have the type and size required by their info
    // class. The caller owns an open handle until verification finishes.
    unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            std::ptr::from_mut(&mut id).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
        .ok()?;
        GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            std::ptr::from_mut(&mut info).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
        .ok()?;
    }
    Some(Stamp {
        id,
        changed: info.ChangeTime,
        written: info.LastWriteTime,
    })
}

pub(super) fn trusted(path: &Path) -> bool {
    // Fingerprinting and collecting often resolve the same 400 MB binary
    // several times in one pass. Only reuse a recent result for the same
    // file identity and change times. No file lock survives this call.
    static LAST: Mutex<Option<(Stamp, Instant, bool)>> = Mutex::new(None);
    let Ok(file) = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(path)
    else {
        return false;
    };
    let handle = HANDLE(file.as_raw_handle());
    let Some(current) = stamp(handle) else {
        return verify(handle, path);
    };
    let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((old, at, result)) = last.as_ref() {
        if *old == current && at.elapsed() < Duration::from_secs(30) {
            return *result;
        }
    }
    let result = verify(handle, path);
    *last = Some((current, Instant::now(), result));
    result
}

fn verify(handle: HANDLE, path: &Path) -> bool {
    let name = HSTRING::from(path.as_os_str());
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(name.as_ptr()),
        hFile: handle,
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let hwnd = HWND(INVALID_HANDLE_VALUE.0);
    // SAFETY: name, file and handle outlive both calls. The signer is
    // checked on the verified chain while the provider state is still open.
    unsafe {
        let status = WinVerifyTrust(hwnd, &mut action, std::ptr::from_mut(&mut data).cast());
        let ok = status == 0 && openai_signer(data.hWVTStateData);
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(hwnd, &mut action, std::ptr::from_mut(&mut data).cast());
        ok
    }
}

/// SAFETY: `state` belongs to a successful, still-open WinVerifyTrust call.
unsafe fn openai_signer(state: HANDLE) -> bool {
    let provider = WTHelperProvDataFromStateData(state);
    if provider.is_null() {
        return false;
    }
    let signer = WTHelperGetProvSignerFromChain(provider, 0, false, 0);
    if signer.is_null() {
        return false;
    }
    let Some(leaf) = WTHelperGetProvCertFromChain(signer, 0).as_ref() else {
        return false;
    };
    if leaf.pCert.is_null() {
        return false;
    }
    // Match the organisation on the trusted leaf, never a substring of the
    // subject, the file's version info or a timestamp countersignature.
    let mut org = [0u16; 128];
    let count = CertGetNameStringW(
        leaf.pCert,
        CERT_NAME_ATTR_TYPE,
        0,
        Some(szOID_ORGANIZATION_NAME.as_ptr().cast()),
        Some(&mut org),
    ) as usize;
    (2..=org.len()).contains(&count)
        && org[..count - 1]
            .iter()
            .copied()
            .eq("OpenAI OpCo, LLC".encode_utf16())
}
