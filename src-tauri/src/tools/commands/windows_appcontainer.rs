//! The strict sandbox on Windows: commands run in an AppContainer with no access to the project.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeleteAppContainerProfile,
};
use windows_sys::Win32::Security::{
    EqualSid, FreeSid, GetTokenInformation, TokenAppContainerSid, TokenIsAppContainer, PSID,
    SECURITY_CAPABILITIES, TOKEN_APPCONTAINER_INFORMATION, TOKEN_QUERY,
};
use windows_sys::Win32::System::Threading::{
    DeleteProcThreadAttributeList, InitializeProcThreadAttributeList, OpenProcessToken,
    UpdateProcThreadAttribute, LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
};

// This Userenv export returns a COM-allocated path. Bind it explicitly
// because its generated module location varies across Windows SDK bindings.
#[link(name = "userenv")]
extern "system" {
    fn GetAppContainerFolderPath(sid: *const u16, path: *mut *mut u16) -> i32;
}

// The exclusive lease belongs to the broker process, not the sandbox.
// Only an explicitly persisted idle marker authorizes retrying deletion.
// Missing, corrupt or uncertain markers are deliberately retained.
mod attributes;
mod broker_launch;
mod broker_protocol;
mod broker_wire;
mod contained;
mod host_output;
mod profile;
mod stdio;
mod supervise;
pub(in crate::tools::commands) use self::attributes::*;
pub(in crate::tools::commands) use self::broker_launch::*;
pub(in crate::tools::commands) use self::broker_protocol::*;
pub(in crate::tools::commands) use self::broker_wire::*;
pub(crate) use self::contained::*;
pub(in crate::tools::commands) use self::host_output::*;
pub(in crate::tools::commands) use self::profile::*;
pub(in crate::tools::commands) use self::stdio::*;
pub(in crate::tools::commands) use self::supervise::*;
mod profile_lease;

#[cfg(test)]
mod tests;
