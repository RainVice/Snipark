use std::fs;
#[cfg(not(target_os = "windows"))]
use std::fs::File;
use std::path::Path;

/// Holds a process-lifetime OS lock preventing duplicate Snipark listeners.
pub struct SingleInstanceGuard {
    #[cfg(target_os = "windows")]
    handle: isize,
    #[cfg(not(target_os = "windows"))]
    _lock_file: File,
}

impl SingleInstanceGuard {
    pub fn acquire(data_dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;

        #[cfg(target_os = "windows")]
        {
            use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
            use windows::Win32::System::Threading::CreateMutexW;
            use windows::core::w;

            // SAFETY: CreateMutexW takes a valid static UTF-16 name and returns an owned HANDLE.
            let handle = unsafe { CreateMutexW(None, true, w!("Local\\SniparkSingleInstance")) }
                .map_err(|e| e.to_string())?;
            // SAFETY: GetLastError is thread-local and safe immediately after CreateMutexW.
            if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                // SAFETY: Close the duplicate handle before returning.
                let _ = unsafe { windows::Win32::Foundation::CloseHandle(handle) };
                return Err("Snipark is already running".to_string());
            }
            Ok(Self {
                handle: handle.0 as isize,
            })
        }

        #[cfg(not(target_os = "windows"))]
        {
            let lock_path = data_dir.join("snipark.lock");
            let file = File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&lock_path)
                .map_err(|e| e.to_string())?;
            file.try_lock()
                .map_err(|_| "Snipark is already running".to_string())?;
            Ok(Self { _lock_file: file })
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        // SAFETY: `self.handle` was created by CreateMutexW and is closed exactly once on drop.
        let _ = unsafe { CloseHandle(HANDLE(self.handle as *mut core::ffi::c_void)) };
    }
}
