use crate::error::{from_wide_nul, to_wide_null, PlatformError};
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Foundation::WIN32_ERROR;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ, REG_VALUE_TYPE,
};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "FastView";

fn format_autostart_cmd(exe_path: &Path) -> String {
    format!("\"{}\" --minimized", exe_path.display())
}

fn read_autostart_value() -> Option<String> {
    unsafe {
        let key_w = to_wide_null(RUN_KEY);
        let val_w = to_wide_null(VALUE_NAME);
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_w.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        ) != WIN32_ERROR(0)
        {
            return None;
        }
        let mut size = 0u32;
        let mut kind = REG_VALUE_TYPE::default();
        let q = RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut kind),
            None,
            Some(&mut size),
        );
        if q != WIN32_ERROR(0) || size == 0 {
            let _ = RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u16; (size as usize + 1) / 2];
        let q2 = RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut size),
        );
        let _ = RegCloseKey(hkey);
        if q2 != WIN32_ERROR(0) {
            return None;
        }
        Some(from_wide_nul(&buf))
    }
}

pub fn is_autostart_enabled() -> bool {
    read_autostart_value().is_some()
}

pub fn set_autostart(enabled: bool, exe_path: &Path) -> Result<(), PlatformError> {
    unsafe {
        let key_w = to_wide_null(RUN_KEY);
        let val_w = to_wide_null(VALUE_NAME);
        let mut hkey = HKEY::default();
        let status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_w.as_ptr()),
            0,
            KEY_WRITE,
            &mut hkey,
        );
        if status != WIN32_ERROR(0) {
            return Err(PlatformError::new(format!(
                "RegOpenKeyExW failed: {:?}",
                status
            )));
        }

        let res = if enabled {
            let cmd = format_autostart_cmd(exe_path);
            let cmd_w = to_wide_null(&cmd);
            let byte_len = cmd_w.len() * 2;
            let bytes = std::slice::from_raw_parts(cmd_w.as_ptr() as *const u8, byte_len);
            RegSetValueExW(hkey, PCWSTR(val_w.as_ptr()), 0, REG_SZ, Some(bytes))
        } else {
            let del = RegDeleteValueW(hkey, PCWSTR(val_w.as_ptr()));
            if del == WIN32_ERROR(2) {
                WIN32_ERROR(0)
            } else {
                del
            }
        };

        let _ = RegCloseKey(hkey);
        if res != WIN32_ERROR(0) {
            return Err(PlatformError::new(format!(
                "failed updating autostart registry value: {:?}",
                res
            )));
        }
        Ok(())
    }
}

pub fn reconcile_autostart_path(exe_path: &Path) -> Result<(), PlatformError> {
    if let Some(current) = read_autostart_value() {
        let expected = format_autostart_cmd(exe_path);
        if !current.eq_ignore_ascii_case(&expected) {
            set_autostart(true, exe_path)?;
        }
    }
    Ok(())
}
