//! The Windows file operations behind reviewed changes. Everything goes through open handles.

use super::*;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, PathBuf, Prefix};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileInformationByHandle, GetFinalPathNameByHandleW, BY_HANDLE_FILE_INFORMATION,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
};

mod handles;
mod lifecycle;
mod preflight;
mod recovery_fs;
mod restore;
pub(in crate::tools::commands) use self::handles::*;
pub(in crate::tools::commands) use self::lifecycle::*;
pub(in crate::tools::commands) use self::preflight::*;
pub(in crate::tools::commands) use self::recovery_fs::*;
pub(in crate::tools::commands) use self::restore::*;
