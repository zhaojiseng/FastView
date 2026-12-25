use std::mem::size_of;
use windows::core::PCWSTR;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11ShaderResourceView, ID3D11Texture2D, D3D11_BIND_SHADER_RESOURCE,
    D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC_0,
    D3D11_SUBRESOURCE_DATA, D3D11_TEX2D_SRV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_IMMUTABLE,
};
use windows::Win32::Graphics::Direct3D::D3D11_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
    SelectObject, SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    CLEARTYPE_QUALITY, DIB_RGB_COLORS, DT_CALCRECT, DT_CENTER, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, FW_SEMIBOLD, HGDIOBJ, TRANSPARENT,
};

pub struct HudBadgeTexture {
    pub srv: ID3D11ShaderResourceView,
    pub width: u32,
    pub height: u32,
    pub text: String,
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Rasterizes UTF-16 text into a small premultiplied-alpha BGRA texture using GDI (zero DirectWrite bloat).
pub fn create_hud_badge(
    device: &ID3D11Device,
    text: &str,
    font_px: i32,
    bg_argb: [u8; 4], // [b, g, r, a]
    fg_rgb: [u8; 3],  // [r, g, b]
    pad_x: i32,
    pad_y: i32,
) -> Option<HudBadgeTexture> {
    unsafe {
        let hdc = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return None;
        }
        let face = to_wide_null("Microsoft YaHei UI");
        let font = CreateFontW(
            -font_px,
            0,
            0,
            0,
            FW_SEMIBOLD.0 as i32,
            0,
            0,
            0,
            1, // DEFAULT_CHARSET
            0,
            0,
            CLEARTYPE_QUALITY.0 as u32,
            0,
            PCWSTR(face.as_ptr()),
        );
        let old_font = if !font.is_invalid() {
            SelectObject(hdc, HGDIOBJ(font.0))
        } else {
            HGDIOBJ::default()
        };

        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut calc = RECT::default();
        DrawTextW(
            hdc,
            &mut wide,
            &mut calc,
            DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX | DT_LEFT,
        );
        let w = (calc.right - calc.left + pad_x * 2).clamp(8, 1200) as u32;
        let h = (calc.bottom - calc.top + pad_y * 2).clamp(8, 120) as u32;

        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let dib = match CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bmp) if !bmp.is_invalid() && !bits.is_null() => bmp,
            _ => {
                if !font.is_invalid() {
                    let _ = SelectObject(hdc, old_font);
                    let _ = DeleteObject(HGDIOBJ(font.0));
                }
                let _ = DeleteDC(hdc);
                return None;
            }
        };

        let old_bmp = SelectObject(hdc, HGDIOBJ(dib.0));
        let byte_len = (w as usize) * (h as usize) * 4;
        std::ptr::write_bytes(bits as *mut u8, 0, byte_len);

        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextColor(hdc, windows::Win32::Foundation::COLORREF(0x00FFFFFF));
        let mut draw_rc = RECT {
            left: 0,
            top: 0,
            right: w as i32,
            bottom: h as i32,
        };
        DrawTextW(
            hdc,
            &mut wide,
            &mut draw_rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        let raw = std::slice::from_raw_parts_mut(bits as *mut u8, byte_len);
        let bg_a = f32::from(bg_argb[3]) / 255.0;
        let bg_b = f32::from(bg_argb[0]) / 255.0;
        let bg_g = f32::from(bg_argb[1]) / 255.0;
        let bg_r = f32::from(bg_argb[2]) / 255.0;
        let fg_r = f32::from(fg_rgb[0]) / 255.0;
        let fg_g = f32::from(fg_rgb[1]) / 255.0;
        let fg_b = f32::from(fg_rgb[2]) / 255.0;

        let radius = (h as f32 * 0.35).min(8.0);
        let hw = w as f32 * 0.5;
        let hh = h as f32 * 0.5;

        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                let text_cov = (f32::from(raw[idx]) * 0.114
                    + f32::from(raw[idx + 1]) * 0.587
                    + f32::from(raw[idx + 2]) * 0.299)
                    / 255.0;

                // Rounded pill alpha mask
                let px = (x as f32 + 0.5 - hw).abs() - hw + radius;
                let py = (y as f32 + 0.5 - hh).abs() - hh + radius;
                let dist = (px.max(0.0).hypot(py.max(0.0))) + px.max(py).min(0.0) - radius;
                let pill_a = (0.5 - dist).clamp(0.0, 1.0);

                let ba = bg_a * pill_a;
                let fa = text_cov.clamp(0.0, 1.0) * pill_a;

                // Premultiplied src-over: fg over bg
                let out_a = fa + ba * (1.0 - fa);
                let out_r = fg_r * fa + bg_r * ba * (1.0 - fa);
                let out_g = fg_g * fa + bg_g * ba * (1.0 - fa);
                let out_b = fg_b * fa + bg_b * ba * (1.0 - fa);

                raw[idx] = (out_b.clamp(0.0, 1.0) * 255.0) as u8;
                raw[idx + 1] = (out_g.clamp(0.0, 1.0) * 255.0) as u8;
                raw[idx + 2] = (out_r.clamp(0.0, 1.0) * 255.0) as u8;
                raw[idx + 3] = (out_a.clamp(0.0, 1.0) * 255.0) as u8;
            }
        }

        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_IMMUTABLE,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: raw.as_ptr() as *const _,
            SysMemPitch: w * 4,
            SysMemSlicePitch: 0,
        };
        let mut tex: Option<ID3D11Texture2D> = None;
        let srv_opt = if device.CreateTexture2D(&desc, Some(&init), Some(&mut tex)).is_ok() {
            if let Some(t) = tex {
                let sdesc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_SRV {
                            MostDetailedMip: 0,
                            MipLevels: 1,
                        },
                    },
                };
                let mut srv: Option<ID3D11ShaderResourceView> = None;
                let _ = device.CreateShaderResourceView(&t, Some(&sdesc), Some(&mut srv));
                srv
            } else {
                None
            }
        } else {
            None
        };

        let _ = SelectObject(hdc, old_bmp);
        let _ = DeleteObject(HGDIOBJ(dib.0));
        if !font.is_invalid() {
            let _ = SelectObject(hdc, old_font);
            let _ = DeleteObject(HGDIOBJ(font.0));
        }
        let _ = DeleteDC(hdc);

        srv_opt.map(|srv| HudBadgeTexture {
            srv,
            width: w,
            height: h,
            text: text.to_string(),
        })
    }
}
