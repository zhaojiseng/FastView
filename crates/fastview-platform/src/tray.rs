use crate::error::{to_wide_null, PlatformError};
use std::mem::size_of;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, DeleteObject, HGDIOBJ,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    SetForegroundWindow, TrackPopupMenu, HICON, ICONINFO, MF_CHECKED, MF_SEPARATOR, MF_STRING,
    MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
};

pub const CMD_TOGGLE: u32 = 1001;
pub const CMD_EDIT: u32 = 1002;
pub const CMD_PIN: u32 = 1003;
pub const CMD_AUTOSTART: u32 = 1004;
pub const CMD_OPEN_CONFIG: u32 = 1005;
pub const CMD_RELOAD_CONFIG: u32 = 1006;
pub const CMD_RESET_LAYOUT: u32 = 1007;
pub const CMD_EXIT: u32 = 1008;

pub struct TrayIcon {
    hwnd: HWND,
    id: u32,
    icon: HICON,
}

impl TrayIcon {
    pub fn create(hwnd: HWND, id: u32, callback_msg: u32, tooltip: &str) -> Result<Self, PlatformError> {
        let icon = create_multiscreen_icon()?;
        let mut data = NOTIFYICONDATAW::default();
        data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = hwnd;
        data.uID = id;
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = callback_msg;
        data.hIcon = icon;

        let tip_w = to_wide_null(tooltip);
        let copy_len = tip_w.len().min(data.szTip.len());
        data.szTip[..copy_len].copy_from_slice(&tip_w[..copy_len]);
        if let Some(last) = data.szTip.last_mut() {
            *last = 0;
        }

        unsafe {
            if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
                let _ = DestroyIcon(icon);
                return Err(PlatformError::new("Shell_NotifyIconW(NIM_ADD) failed"));
            }
        }
        Ok(Self { hwnd, id, icon })
    }

    pub fn show_context_menu(
        &self,
        is_visible: bool,
        is_pinned: bool,
        autostart_enabled: bool,
    ) -> u32 {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return 0;
            };

            let toggle_label = to_wide_null(if is_visible {
                "隐藏预览 (Esc)"
            } else {
                "显示多屏预览"
            });
            let edit_label = to_wide_null("编辑预览位置与显示区域 (F2)");
            let pin_label = to_wide_null("常驻置顶 (F3)");
            let reset_label = to_wide_null("重置当前布局自定义");
            let auto_label = to_wide_null("开机自启");
            let cfg_label = to_wide_null("打开配置文件");
            let reload_label = to_wide_null("重新加载配置");
            let exit_label = to_wide_null("退出 FastView");

            let _ = AppendMenuW(menu, MF_STRING, CMD_TOGGLE as usize, PCWSTR(toggle_label.as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, CMD_EDIT as usize, PCWSTR(edit_label.as_ptr()));
            let _ = AppendMenuW(
                menu,
                MF_STRING | if is_pinned { MF_CHECKED } else { MF_UNCHECKED },
                CMD_PIN as usize,
                PCWSTR(pin_label.as_ptr()),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                CMD_RESET_LAYOUT as usize,
                PCWSTR(reset_label.as_ptr()),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(
                menu,
                MF_STRING
                    | if autostart_enabled {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    },
                CMD_AUTOSTART as usize,
                PCWSTR(auto_label.as_ptr()),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                CMD_OPEN_CONFIG as usize,
                PCWSTR(cfg_label.as_ptr()),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                CMD_RELOAD_CONFIG as usize,
                PCWSTR(reload_label.as_ptr()),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, CMD_EXIT as usize, PCWSTR(exit_label.as_ptr()));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);
            let selected = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            selected.0 as u32
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        unsafe {
            let mut data = NOTIFYICONDATAW::default();
            data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            data.hWnd = self.hwnd;
            data.uID = self.id;
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            let _ = DestroyIcon(self.icon);
        }
    }
}

/// Generates a crisp 16x16 multi-screen grid HICON without external icon assets.
fn create_multiscreen_icon() -> Result<HICON, PlatformError> {
    const W: i32 = 16;
    const H: i32 = 16;
    let mut pixels = vec![0u32; (W * H) as usize];

    let fill_rect = |buf: &mut [u32], x0: i32, y0: i32, x1: i32, y1: i32, argb: u32| {
        for y in y0..y1 {
            for x in x0..x1 {
                if x >= 0 && x < W && y >= 0 && y < H {
                    buf[(y * W + x) as usize] = argb;
                }
            }
        }
    };

    // Dark rounded frame
    fill_rect(&mut pixels, 0, 1, 16, 15, 0xFF141820);
    fill_rect(&mut pixels, 1, 0, 15, 16, 0xFF141820);
    // Top screen (accent cyan)
    fill_rect(&mut pixels, 5, 2, 11, 6, 0xFF38BDF8);
    // Left screen (blue)
    fill_rect(&mut pixels, 2, 7, 7, 13, 0xFF60A5FA);
    // Primary/right screen (vivid sky)
    fill_rect(&mut pixels, 8, 7, 14, 13, 0xFF0EA5E9);
    // Inner bright highlights
    fill_rect(&mut pixels, 6, 3, 10, 5, 0xFF7DD3FC);
    fill_rect(&mut pixels, 9, 8, 13, 12, 0xFF38BDF8);

    let mask_bytes = vec![0u8; ((W + 15) / 16 * 2 * H) as usize];
    unsafe {
        let hbm_color = CreateBitmap(W, H, 1, 32, Some(pixels.as_ptr() as *const _));
        if hbm_color.is_invalid() {
            return Err(PlatformError::new("CreateBitmap(color) failed"));
        }
        let hbm_mask = CreateBitmap(W, H, 1, 1, Some(mask_bytes.as_ptr() as *const _));
        if hbm_mask.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(hbm_color.0));
            return Err(PlatformError::new("CreateBitmap(mask) failed"));
        }
        let ii = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&ii);
        let _ = DeleteObject(HGDIOBJ(hbm_color.0));
        let _ = DeleteObject(HGDIOBJ(hbm_mask.0));
        Ok(icon?)
    }
}
