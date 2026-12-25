use crate::error::PlatformError;
use fastview_core::{HotkeySpec, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, VK_CONTROL, VK_LWIN,
    VK_MENU, VK_RWIN, VK_SHIFT,
};

pub fn register_hotkey(hwnd: HWND, id: i32, spec: &HotkeySpec) -> Result<(), PlatformError> {
    unsafe {
        RegisterHotKey(
            hwnd,
            id,
            HOT_KEY_MODIFIERS(spec.modifiers | MOD_NOREPEAT),
            spec.vk,
        )?;
    }
    Ok(())
}

pub fn unregister_hotkey(hwnd: HWND, id: i32) {
    unsafe {
        let _ = UnregisterHotKey(hwnd, id);
    }
}

fn is_vk_down(vk: i32) -> bool {
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

pub fn is_hotkey_held(spec: &HotkeySpec) -> bool {
    if !is_vk_down(spec.vk as i32) {
        return false;
    }
    if (spec.modifiers & MOD_CONTROL) != 0 && !is_vk_down(i32::from(VK_CONTROL.0)) {
        return false;
    }
    if (spec.modifiers & MOD_ALT) != 0 && !is_vk_down(i32::from(VK_MENU.0)) {
        return false;
    }
    if (spec.modifiers & MOD_SHIFT) != 0 && !is_vk_down(i32::from(VK_SHIFT.0)) {
        return false;
    }
    if (spec.modifiers & MOD_WIN) != 0
        && !is_vk_down(i32::from(VK_LWIN.0))
        && !is_vk_down(i32::from(VK_RWIN.0))
    {
        return false;
    }
    true
}
