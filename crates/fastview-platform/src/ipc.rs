use crate::error::{to_wide_null, PlatformError};
use std::io::{self, Read, Write};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_PIPE_CONNECTED, ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE,
    HANDLE, INVALID_HANDLE_VALUE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE, OPEN_EXISTING,
    PIPE_ACCESS_INBOUND, PIPE_ACCESS_OUTBOUND,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, WaitNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};

pub struct PipeHandle(HANDLE);

unsafe impl Send for PipeHandle {}

impl PipeHandle {
    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for PipeHandle {
    fn drop(&mut self) {
        unsafe {
            if self.0 != INVALID_HANDLE_VALUE && !self.0.is_invalid() {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

impl Read for PipeHandle {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut read_bytes = 0u32;
        let res = unsafe { ReadFile(self.0, Some(buf), Some(&mut read_bytes), None) };
        match res {
            Ok(()) => Ok(read_bytes as usize),
            Err(e) => {
                let code = e.code().0 as u32 & 0xFFFF;
                // ERROR_BROKEN_PIPE (109) -> EOF
                if code == 109 {
                    Ok(0)
                } else {
                    Err(io::Error::new(io::ErrorKind::BrokenPipe, e.to_string()))
                }
            }
        }
    }
}

impl Write for PipeHandle {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut written = 0u32;
        let res = unsafe { WriteFile(self.0, Some(buf), Some(&mut written), None) };
        res.map(|()| written as usize)
            .map_err(|e| io::Error::new(io::ErrorKind::BrokenPipe, e.to_string()))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Two unidirectional synchronous pipes (d2w + w2d) avoid duplex blocking deadlocks.
pub struct PipeServerPair {
    d2w: Option<PipeHandle>,
    w2d: Option<PipeHandle>,
}

impl PipeServerPair {
    pub fn create(base_name: &str) -> Result<Self, PlatformError> {
        let d2w_name = to_wide_null(&format!(r"\\.\pipe\{base_name}.d2w"));
        let w2d_name = to_wide_null(&format!(r"\\.\pipe\{base_name}.w2d"));
        unsafe {
            let d2w = CreateNamedPipeW(
                PCWSTR(d2w_name.as_ptr()),
                PIPE_ACCESS_OUTBOUND,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                65536,
                65536,
                0,
                None,
            );
            if d2w == INVALID_HANDLE_VALUE {
                return Err(PlatformError::new("CreateNamedPipeW(d2w) failed"));
            }
            let w2d = CreateNamedPipeW(
                PCWSTR(w2d_name.as_ptr()),
                PIPE_ACCESS_INBOUND,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                65536,
                65536,
                0,
                None,
            );
            if w2d == INVALID_HANDLE_VALUE {
                let _ = CloseHandle(d2w);
                return Err(PlatformError::new("CreateNamedPipeW(w2d) failed"));
            }
            Ok(Self {
                d2w: Some(PipeHandle(d2w)),
                w2d: Some(PipeHandle(w2d)),
            })
        }
    }

    /// Blocks until the worker connects to both pipes. Returns `(writer_to_worker, reader_from_worker)`.
    pub fn accept(mut self) -> Result<(PipeHandle, PipeHandle), PlatformError> {
        let d2w = self.d2w.take().ok_or_else(|| PlatformError::new("d2w missing"))?;
        let w2d = self.w2d.take().ok_or_else(|| PlatformError::new("w2d missing"))?;
        accept_one(d2w.raw())?;
        accept_one(w2d.raw())?;
        Ok((d2w, w2d))
    }
}

fn accept_one(handle: HANDLE) -> Result<(), PlatformError> {
    unsafe {
        match ConnectNamedPipe(handle, None) {
            Ok(()) => Ok(()),
            Err(e) => {
                if GetLastError() == ERROR_PIPE_CONNECTED {
                    Ok(())
                } else {
                    Err(PlatformError::new(format!("ConnectNamedPipe failed: {e}")))
                }
            }
        }
    }
}

/// Connects client ends: returns `(reader_from_daemon, writer_to_daemon)`.
pub fn connect_client_pair(
    base_name: &str,
    timeout_ms: u32,
) -> Result<(PipeHandle, PipeHandle), PlatformError> {
    let d2w_name = format!(r"\\.\pipe\{base_name}.d2w");
    let w2d_name = format!(r"\\.\pipe\{base_name}.w2d");
    let reader = connect_one(&d2w_name, GENERIC_READ.0, timeout_ms)?;
    let writer = connect_one(&w2d_name, GENERIC_WRITE.0, timeout_ms)?;
    Ok((reader, writer))
}

fn connect_one(pipe_name: &str, access: u32, timeout_ms: u32) -> Result<PipeHandle, PlatformError> {
    let wide = to_wide_null(pipe_name);
    let start = std::time::Instant::now();
    loop {
        unsafe {
            match CreateFileW(
                PCWSTR(wide.as_ptr()),
                access,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            ) {
                Ok(h) if h != INVALID_HANDLE_VALUE => return Ok(PipeHandle(h)),
                _ => {
                    let err = GetLastError();
                    if start.elapsed().as_millis() as u32 >= timeout_ms {
                        return Err(PlatformError::new(format!(
                            "timed out connecting pipe {pipe_name}: {:?}",
                            err
                        )));
                    }
                    if err == ERROR_PIPE_BUSY {
                        let _ = WaitNamedPipeW(PCWSTR(wide.as_ptr()), 200);
                    } else {
                        std::thread::sleep(std::time::Duration::from_millis(25));
                    }
                }
            }
        }
    }
}
