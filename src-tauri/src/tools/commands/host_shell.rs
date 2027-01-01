//! The shell of the host on each system, and how its exit code is read.

#[cfg(all(test, windows))]
use super::*;

// Windows PowerShell 5.1 turns any stderr output of a native program into an
// error record and exits with 1 even when the program succeeded (cargo, npm
// and python report progress on stderr). Report the native exit code instead,
// and fail only for genuine PowerShell errors. Emit UTF-8 so non-ASCII text
// (for example Spanish error messages) is not garbled.
pub(in crate::tools) fn powershell_host_script(script: &str) -> String {
    format!(
        "try {{ [Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false) }} catch {{ }}\n\
         try {{ [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) }} catch {{ }}\n\
         $OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n\
         $ErrorActionPreference = 'Continue'\n\
         $ProgressPreference = 'SilentlyContinue'\n\
         $global:LASTEXITCODE = 0\n\
         $Error.Clear()\n\
         {script}\n\
         $loorsNativeExit = $global:LASTEXITCODE\n\
         $loorsErrors = @($Error | Where-Object {{ \"$($_.FullyQualifiedErrorId)\" -notlike 'NativeCommandError*' }}).Count\n\
         if ($loorsNativeExit) {{ exit $loorsNativeExit }}\n\
         if ($loorsErrors -gt 0) {{ exit 1 }}\n\
         exit 0"
    )
}

// canonicalize() returns verbatim `\\?\C:\...` paths on Windows. PowerShell
// cannot resolve relative provider paths (Set-Content, New-Item, Get-Item)
// against a verbatim working directory, so use the equivalent drive path.
pub(in crate::tools) fn host_shell_directory(root: &std::path::Path) -> std::path::PathBuf {
    #[cfg(windows)]
    if let Some(rest) = root.to_str().and_then(|path| path.strip_prefix(r"\\?\")) {
        let bytes = rest.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\'
        {
            return std::path::PathBuf::from(rest);
        }
    }
    root.to_path_buf()
}

#[cfg(all(test, windows))]
#[test]
pub(in crate::tools) fn host_shell_directory_drops_only_drive_verbatim_prefix() {
    use std::path::Path;
    assert_eq!(
        host_shell_directory(Path::new(r"\\?\C:\work\repo")),
        Path::new(r"C:\work\repo")
    );
    assert_eq!(
        host_shell_directory(Path::new(r"\\?\UNC\server\share")),
        Path::new(r"\\?\UNC\server\share")
    );
    assert_eq!(
        host_shell_directory(Path::new(r"C:\work")),
        Path::new(r"C:\work")
    );
}

#[cfg(all(test, windows))]
#[tokio::test]
pub(in crate::tools) async fn host_powershell_reports_native_exit_codes_and_utf8_output() {
    let dir = tempfile::tempdir().unwrap();
    let run = |script: &'static str| {
        let root = dir.path().to_path_buf();
        async move {
            let mut cmd = shell_command(&root, script).unwrap();
            let out = bounded_output(&mut cmd, 60).await.unwrap();
            (
                out.status.code(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
            )
        }
    };
    // Progress on stderr from a successful native program is not a failure.
    assert_eq!(run("cmd /c 'echo progress 1>&2 & exit 0'").await.0, Some(0));
    assert_eq!(
        run("cmd /c 'echo progress 1>&2' 2>&1 | Select-Object -First 5")
            .await
            .0,
        Some(0)
    );
    // Real native failures keep their exit code.
    assert_eq!(run("cmd /c 'echo boom 1>&2 & exit 3'").await.0, Some(3));
    // PowerShell errors still fail, and explicit exits are preserved.
    assert_eq!(
        run("Get-Item -LiteralPath 'missing-loors-file.txt'")
            .await
            .0,
        Some(1)
    );
    assert_eq!(run("exit 5").await.0, Some(5));
    let (code, stdout) = run("Write-Output 'línea acción'").await;
    assert_eq!(code, Some(0));
    assert_eq!(stdout.trim(), "línea acción");
}
