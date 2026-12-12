//! DACL grants for the per-workspace capability SID and their audit records.
//!
//! Every grant is an inheritable allow ACE on an allowed root. The record under
//! `<data>/sandbox/acl-<sid>.json` is the authoritative list of persistent side
//! effects; [`cleanup_workspace_acl_with_data_dir`] revokes them.

use std::ffi::c_void;
use std::io;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS};
use windows_sys::Win32::Security::Authorization::{
    GetNamedSecurityInfoW, SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W,
    GRANT_ACCESS, REVOKE_ACCESS, SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    AclSizeInformation, EqualSid, GetAce, GetAclInformation, ACCESS_ALLOWED_ACE, ACL,
    ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION, PSID, SUB_CONTAINERS_AND_OBJECTS_INHERIT,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_DELETE_CHILD, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
};

use super::appcontainer;
use super::sid::{normalize_path, sid_from_string, Sid};
use crate::error::SandboxError;

/// ACE type for a plain allow ACE.
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;

/// Filesystem access requested for an allowed root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RootAccess {
    /// Read and execute only.
    Read,
    /// Read, write, execute and delete-child (workspace-write).
    Write,
}

impl RootAccess {
    pub(crate) fn mask(self) -> u32 {
        match self {
            Self::Read => FILE_GENERIC_READ | FILE_GENERIC_EXECUTE,
            Self::Write => {
                FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE | FILE_DELETE_CHILD
            }
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Read => "read-execute",
            Self::Write => "read-write-execute-delete-child",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct AclRecordEntry {
    pub path: String,
    pub access: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct AclRecord {
    pub version: u32,
    pub sid: String,
    pub mechanism: String,
    pub workspace_root: String,
    pub additional_writable_roots: Vec<String>,
    pub mode: String,
    pub aces: Vec<AclRecordEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_container_profile: Option<String>,
    pub created_at_unix: u64,
    pub updated_at_unix: u64,
}

/// Summary of a cleanup run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AclCleanupReport {
    /// ACL record files removed.
    pub records_removed: usize,
    /// Paths whose capability-SID ACE was revoked.
    pub aces_revoked: usize,
    /// AppContainer profiles deleted.
    pub profiles_deleted: usize,
    /// Non-fatal cleanup errors; empty means the recorded side effects are gone.
    pub errors: Vec<String>,
}

impl AclCleanupReport {
    pub fn is_clean(&self) -> bool {
        self.errors.is_empty()
    }
}

fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Adds or merges an inheritable allow ACE for `sid` on `path`.
pub(crate) fn grant(path: &Path, sid: &Sid, access: RootAccess) -> io::Result<()> {
    let wpath = wide(path);
    let mut old_dacl: *mut ACL = null_mut();
    let mut security_descriptor: PSID = null_mut();
    // SAFETY: all pointers are valid out-parameters and `wpath` is
    // NUL-terminated.
    let rc = unsafe {
        GetNamedSecurityInfoW(
            wpath.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut old_dacl,
            null_mut(),
            &mut security_descriptor,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }

    let mut trustee: TRUSTEE_W = unsafe { std::mem::zeroed() };
    trustee.TrusteeForm = TRUSTEE_IS_SID;
    trustee.TrusteeType = TRUSTEE_IS_UNKNOWN;
    trustee.ptstrName = sid.as_ptr() as *mut u16;
    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: access.mask(),
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
        Trustee: trustee,
    };

    let mut new_dacl: *mut ACL = null_mut();
    // SAFETY: `entry` is initialized; `old_dacl` belongs to `security_descriptor`.
    let rc = unsafe { SetEntriesInAclW(1, &entry, old_dacl, &mut new_dacl) };
    if rc != ERROR_SUCCESS {
        // SAFETY: `security_descriptor` is owned by this function.
        unsafe {
            LocalFree(security_descriptor);
        }
        return Err(io::Error::from_raw_os_error(rc as i32));
    }

    // SAFETY: `wpath` is NUL-terminated and `new_dacl` is a valid ACL.
    let rc = unsafe {
        SetNamedSecurityInfoW(
            wpath.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            new_dacl,
            null_mut(),
        )
    };
    // SAFETY: both buffers were allocated by the security APIs above.
    unsafe {
        LocalFree(new_dacl as *mut c_void);
        LocalFree(security_descriptor);
    }
    if rc != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    Ok(())
}

/// Revokes every explicit ACE for `sid` on `path`.
pub(crate) fn revoke(path: &Path, sid: &Sid) -> io::Result<()> {
    let wpath = wide(path);
    let mut old_dacl: *mut ACL = null_mut();
    let mut security_descriptor: PSID = null_mut();
    // SAFETY: see `grant`.
    let rc = unsafe {
        GetNamedSecurityInfoW(
            wpath.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut old_dacl,
            null_mut(),
            &mut security_descriptor,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }

    let mut trustee: TRUSTEE_W = unsafe { std::mem::zeroed() };
    trustee.TrusteeForm = TRUSTEE_IS_SID;
    trustee.TrusteeType = TRUSTEE_IS_UNKNOWN;
    trustee.ptstrName = sid.as_ptr() as *mut u16;
    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: 0,
        grfAccessMode: REVOKE_ACCESS,
        grfInheritance: 0,
        Trustee: trustee,
    };
    let mut new_dacl: *mut ACL = null_mut();
    // SAFETY: `entry` is an initialized REVOKE_ACCESS request.
    let rc = unsafe { SetEntriesInAclW(1, &entry, old_dacl, &mut new_dacl) };
    if rc != ERROR_SUCCESS {
        // SAFETY: `security_descriptor` is owned by this function.
        unsafe {
            LocalFree(security_descriptor);
        }
        return Err(io::Error::from_raw_os_error(rc as i32));
    }

    // SAFETY: `wpath` is NUL-terminated and `new_dacl` is valid.
    let rc = unsafe {
        SetNamedSecurityInfoW(
            wpath.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            new_dacl,
            null_mut(),
        )
    };
    // SAFETY: both buffers were allocated by the security APIs above.
    unsafe {
        LocalFree(new_dacl as *mut c_void);
        LocalFree(security_descriptor);
    }
    if rc != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    Ok(())
}

/// Returns true when the object's DACL contains an allow ACE for `sid`.
pub(crate) fn has_ace(path: &Path, sid: &Sid) -> io::Result<bool> {
    let wpath = wide(path);
    let mut dacl: *mut ACL = null_mut();
    let mut security_descriptor: PSID = null_mut();
    // SAFETY: standard out-parameters.
    let rc = unsafe {
        GetNamedSecurityInfoW(
            wpath.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut security_descriptor,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    if dacl.is_null() {
        // SAFETY: the descriptor is owned by this function.
        unsafe {
            LocalFree(security_descriptor);
        }
        return Ok(false);
    }

    let mut info: ACL_SIZE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `info` has the exact size of the requested structure.
    let ok = unsafe {
        GetAclInformation(
            dacl,
            &mut info as *mut _ as *mut c_void,
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    };
    if ok == 0 {
        let error = io::Error::last_os_error();
        // SAFETY: the descriptor is owned by this function.
        unsafe {
            LocalFree(security_descriptor);
        }
        return Err(error);
    }

    let mut found = false;
    for index in 0..info.AceCount {
        let mut ace: *mut c_void = null_mut();
        // SAFETY: `index` is within `AceCount`.
        if unsafe { GetAce(dacl, index, &mut ace) } == 0 {
            continue;
        }
        // SAFETY: GetAce returned a pointer to an ACE header.
        let header = unsafe { &*(ace as *const windows_sys::Win32::Security::ACE_HEADER) };
        if header.AceType != ACCESS_ALLOWED_ACE_TYPE {
            continue;
        }
        // SAFETY: ACCESS_ALLOWED_ACE starts with ACE_HEADER, which reports the
        // size; the ACE is inside the DACL buffer.
        let allowed = unsafe { &*(ace as *const ACCESS_ALLOWED_ACE) };
        let ace_sid = &allowed.SidStart as *const u32 as PSID;
        // SAFETY: both SIDs are valid for the comparison.
        if unsafe { EqualSid(ace_sid, sid.as_ptr()) } != 0 {
            found = true;
            break;
        }
    }
    // SAFETY: the descriptor is owned by this function.
    unsafe {
        LocalFree(security_descriptor);
    }
    Ok(found)
}

/// Builds the record path for a SID string.
pub(crate) fn record_path(data_dir: &Path, sid_string: &str) -> PathBuf {
    data_dir.join(format!("acl-{sid_string}.json"))
}

/// Writes or updates the ACL record, preserving `created_at_unix`.
pub(crate) fn write_record(data_dir: &Path, record: &AclRecord) -> io::Result<PathBuf> {
    let path = record_path(data_dir, &record.sid);
    let created = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<AclRecord>(&text).ok())
        .map(|existing| existing.created_at_unix)
        .unwrap_or(record.created_at_unix);
    let mut stored = record.clone();
    stored.created_at_unix = created;
    let text = serde_json::to_vec_pretty(&stored)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    std::fs::write(&path, text)?;
    Ok(path)
}

struct RecordScan {
    records: Vec<(PathBuf, AclRecord)>,
    errors: Vec<String>,
}

fn read_records(data_dir: &Path) -> io::Result<RecordScan> {
    let mut records = Vec::new();
    let mut errors = Vec::new();
    let entries = match std::fs::read_dir(data_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(RecordScan { records, errors })
        }
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("acl-") || !name.ends_with(".json") {
            continue;
        }
        let text = match std::fs::read_to_string(entry.path()) {
            Ok(text) => text,
            Err(error) => {
                errors.push(format!("read {}: {error}", entry.path().display()));
                continue;
            }
        };
        match serde_json::from_str::<AclRecord>(&text) {
            Ok(record) => records.push((entry.path(), record)),
            Err(error) => errors.push(format!(
                "corrupt ACL record {}: {error}",
                entry.path().display()
            )),
        }
    }
    Ok(RecordScan { records, errors })
}

/// Revokes every recorded side effect for `workspace_root`.
///
/// Paths that no longer exist are skipped (their ACLs are gone with them).
/// Errors are collected in the report instead of aborting mid-cleanup, so the
/// caller can still inspect and retry.
pub(crate) fn cleanup_workspace_acl_with_data_dir(
    data_dir: &Path,
    workspace_root: &Path,
) -> Result<AclCleanupReport, SandboxError> {
    let normalized = normalize_path(workspace_root);
    let mut report = AclCleanupReport::default();
    let scan = read_records(data_dir).map_err(SandboxError::Io)?;
    report.errors.extend(scan.errors);

    for (record_file, record) in scan.records {
        if normalize_path(Path::new(&record.workspace_root)) != normalized {
            continue;
        }
        let sid = match sid_from_string(&record.sid) {
            Ok(sid) => sid,
            Err(error) => {
                report
                    .errors
                    .push(format!("{}: invalid SID: {error}", record_file.display()));
                continue;
            }
        };
        let errors_before = report.errors.len();
        for ace in &record.aces {
            let path = Path::new(&ace.path);
            if !path.exists() {
                continue;
            }
            match revoke(path, &sid) {
                Ok(()) => report.aces_revoked += 1,
                Err(error) => report
                    .errors
                    .push(format!("revoke {}: {error}", path.display())),
            }
        }
        if let Some(profile) = record.app_container_profile.as_deref() {
            match appcontainer::delete_profile(profile) {
                Ok(()) => report.profiles_deleted += 1,
                Err(error) => report
                    .errors
                    .push(format!("delete AppContainer profile {profile}: {error}")),
            }
        }
        if report.errors.len() == errors_before {
            match std::fs::remove_file(&record_file) {
                Ok(()) => report.records_removed += 1,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => report
                    .errors
                    .push(format!("remove {}: {error}", record_file.display())),
            }
        } else {
            // Keep the record so cleanup can be retried.
        }
    }

    // The capability SID file is the only way to retry a failed revocation;
    // keep it when any error remains.
    if report.errors.is_empty() {
        let cap_path = super::sid::cap_sid_path(data_dir, &normalized);
        if cap_path.exists() {
            if let Err(error) = std::fs::remove_file(&cap_path) {
                report
                    .errors
                    .push(format!("remove {}: {error}", cap_path.display()));
            }
        }
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::sid::{current_user_sid, normalize_path};

    fn fake_sid() -> Sid {
        current_user_sid()
            .unwrap()
            .with_last_subauthority(1_700_000_123)
            .unwrap()
    }

    fn temp_root() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn grant_and_revoke_round_trip() {
        let dir = temp_root();
        let target = dir.path().join("workspace");
        std::fs::create_dir_all(&target).unwrap();
        let sid = fake_sid();

        assert!(!has_ace(&target, &sid).unwrap());
        grant(&target, &sid, RootAccess::Read).unwrap();
        assert!(has_ace(&target, &sid).unwrap());
        revoke(&target, &sid).unwrap();
        assert!(!has_ace(&target, &sid).unwrap());
    }

    #[test]
    fn revoke_removes_inherited_child_ace() {
        let dir = temp_root();
        let target = dir.path().join("workspace");
        std::fs::create_dir_all(target.join("sub")).unwrap();
        let sid = fake_sid();

        grant(&target, &sid, RootAccess::Write).unwrap();
        std::fs::write(target.join("sub").join("file.txt"), b"x").unwrap();
        assert!(has_ace(&target.join("sub").join("file.txt"), &sid).unwrap());
        revoke(&target, &sid).unwrap();
        assert!(!has_ace(&target.join("sub").join("file.txt"), &sid).unwrap());
    }

    #[test]
    fn cleanup_matches_workspace_and_removes_record() {
        let data = temp_root();
        let workspace = data.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let sid = fake_sid();
        grant(&workspace, &sid, RootAccess::Read).unwrap();
        let record = AclRecord {
            version: 1,
            sid: sid.string().unwrap(),
            mechanism: "restricted-token".to_string(),
            workspace_root: normalize_path(&workspace),
            additional_writable_roots: Vec::new(),
            mode: "read-only".to_string(),
            aces: vec![AclRecordEntry {
                path: workspace.to_string_lossy().into_owned(),
                access: RootAccess::Read.label().to_string(),
            }],
            app_container_profile: None,
            created_at_unix: 1,
            updated_at_unix: 1,
        };
        let record_path = write_record(data.path(), &record).unwrap();
        assert!(record_path.exists());

        let report = cleanup_workspace_acl_with_data_dir(data.path(), &workspace).unwrap();
        assert!(report.is_clean(), "{:?}", report.errors);
        assert_eq!(report.records_removed, 1);
        assert!(!record_path.exists());
        assert!(!has_ace(&workspace, &sid).unwrap());
    }
}
