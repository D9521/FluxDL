//! OS shell helpers: reveal file in Explorer, open files with default app, open `aria2.conf` in editor.

use std::io;
use std::path::Path;
use std::process::Command;

/// Opens the containing folder and selects `path` when it exists as a file.
pub fn reveal_in_folder(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        if path.is_file() {
            let mut arg = std::ffi::OsString::from("/select,");
            arg.push(path.as_os_str());
            Command::new("explorer.exe").arg(arg).spawn()?;
            return Ok(());
        }
        let target = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        open_path(target)
    }

    #[cfg(target_os = "macos")]
    {
        if path.is_file() {
            Command::new("open").arg("-R").arg(path).spawn()?;
        } else {
            let target = if path.is_dir() {
                path
            } else {
                path.parent().unwrap_or(path)
            };
            Command::new("open").arg(target).spawn()?;
        }
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        Command::new("xdg-open").arg(target).spawn()?;
        Ok(())
    }
}

/// Opens `conf` in the system default editor, falling back to `notepad.exe` on Windows if unassociated.
pub fn open_in_editor(conf: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        if shell_execute_open(conf).is_ok() {
            return Ok(());
        }
        Command::new("notepad.exe").arg(conf).spawn()?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg("-t").arg(conf).spawn()?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open").arg(conf).spawn()?;
        Ok(())
    }
}

/// Opens a file or directory using the system default handler.
pub fn open_path(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        shell_execute_open(path)
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(path).spawn()?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open").arg(path).spawn()?;
        Ok(())
    }
}

#[cfg(windows)]
fn shell_execute_open(path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let target: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `verb` and `target` are NUL-terminated UTF-16 buffers valid for the duration of the call.
    let result = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    };

    // ShellExecuteW returns a pseudo-HINSTANCE > 32 on success.
    if (result as isize) > 32 {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "ShellExecuteW failed with code {}",
            result as isize
        )))
    }
}
