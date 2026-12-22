//! Open the official authorization URL locally without crossing the FRB boundary.

pub(super) async fn open(url: &str) -> Result<(), ()> {
    #[cfg(windows)]
    {
        let url = url.encode_utf16().chain([0]).collect::<Vec<_>>();
        tokio::task::spawn_blocking(move || {
            use std::ptr::null;
            use windows_sys::Win32::UI::Shell::ShellExecuteW;
            // SAFETY: all optional pointers are null; the URL is an initialized,
            // NUL-terminated UTF-16 buffer alive for the entire synchronous call.
            let result = unsafe {
                ShellExecuteW(
                    std::ptr::null_mut(),
                    null(),
                    url.as_ptr(),
                    null(),
                    null(),
                    1,
                )
            };
            (result as isize > 32).then_some(()).ok_or(())
        })
        .await
        .map_err(|_| ())?
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::process::Stdio;
        #[cfg(target_os = "linux")]
        let program = "xdg-open";
        #[cfg(target_os = "macos")]
        let program = "/usr/bin/open";
        // Pass one argument, never compose a shell command or log the URL.
        let status = tokio::process::Command::new(program)
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .status()
            .await
            .map_err(|_| ())?;
        status.success().then_some(()).ok_or(())
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = url;
        Err(())
    }
}
