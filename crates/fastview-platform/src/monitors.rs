use crate::error::{from_wide_nul, PlatformError};
use fastview_core::{stable_monitor_id, MonitorInfo, PhysicalRect, Rotation};
use std::collections::HashMap;
use std::mem::size_of;
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
    DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_ROTATION_IDENTITY, DISPLAYCONFIG_ROTATION_ROTATE180,
    DISPLAYCONFIG_ROTATION_ROTATE270, DISPLAYCONFIG_ROTATION_ROTATE90,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
};
use windows::Win32::Foundation::{BOOL, LPARAM, RECT, WIN32_ERROR};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

#[derive(Debug, Clone)]
struct DisplayConfigMeta {
    monitor_device_path: String,
    friendly_name: String,
    adapter_luid: u64,
    output_index: u32,
    rotation: Rotation,
    is_hdr: bool,
}

fn query_display_config_map() -> HashMap<String, DisplayConfigMeta> {
    let mut map = HashMap::new();
    unsafe {
        let mut path_count = 0u32;
        let mut mode_count = 0u32;
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
            != WIN32_ERROR(0)
        {
            return map;
        }
        if path_count == 0 {
            return map;
        }

        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut path_count,
            paths.as_mut_ptr(),
            &mut mode_count,
            modes.as_mut_ptr(),
            None,
        ) != WIN32_ERROR(0)
        {
            return map;
        }
        paths.truncate(path_count as usize);

        for path in &paths {
            let mut src_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            src_name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            src_name.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
            src_name.header.adapterId = path.sourceInfo.adapterId;
            src_name.header.id = path.sourceInfo.id;
            if DisplayConfigGetDeviceInfo(&mut src_name.header) != 0 {
                continue;
            }
            let gdi_name = from_wide_nul(&src_name.viewGdiDeviceName);
            if gdi_name.is_empty() {
                continue;
            }

            let mut tgt_name = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            tgt_name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
            tgt_name.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
            tgt_name.header.adapterId = path.targetInfo.adapterId;
            tgt_name.header.id = path.targetInfo.id;
            let (friendly_name, monitor_device_path) =
                if DisplayConfigGetDeviceInfo(&mut tgt_name.header) == 0 {
                    (
                        from_wide_nul(&tgt_name.monitorFriendlyDeviceName),
                        from_wide_nul(&tgt_name.monitorDevicePath),
                    )
                } else {
                    (String::new(), String::new())
                };

            let mut color_info = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO::default();
            color_info.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO;
            color_info.header.size = size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>() as u32;
            color_info.header.adapterId = path.targetInfo.adapterId;
            color_info.header.id = path.targetInfo.id;
            let is_hdr = if DisplayConfigGetDeviceInfo(&mut color_info.header) == 0 {
                // Bit 1 is advancedColorEnabled (HDR / WCG active).
                (color_info.Anonymous.value & 0x2) != 0
            } else {
                false
            };

            let rotation = match path.targetInfo.rotation {
                DISPLAYCONFIG_ROTATION_IDENTITY => Rotation::Deg0,
                DISPLAYCONFIG_ROTATION_ROTATE90 => Rotation::Deg90,
                DISPLAYCONFIG_ROTATION_ROTATE180 => Rotation::Deg180,
                DISPLAYCONFIG_ROTATION_ROTATE270 => Rotation::Deg270,
                _ => Rotation::Deg0,
            };

            let luid = path.targetInfo.adapterId;
            let adapter_luid = ((luid.HighPart as u32 as u64) << 32) | (luid.LowPart as u64);

            map.insert(
                gdi_name.to_ascii_uppercase(),
                DisplayConfigMeta {
                    monitor_device_path,
                    friendly_name,
                    adapter_luid,
                    output_index: path.sourceInfo.id,
                    rotation,
                    is_hdr,
                },
            );
        }
    }
    map
}

struct EnumState {
    monitors: Vec<MonitorInfo>,
    meta_map: HashMap<String, DisplayConfigMeta>,
}

unsafe extern "system" fn enum_monitor_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let state = &mut *(lparam.0 as *mut EnumState);
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if !GetMonitorInfoW(hmon, &mut info.monitorInfo as *mut _ as *mut _).as_bool() {
        return BOOL(1);
    }

    let device_name = from_wide_nul(&info.szDevice);
    let rc = info.monitorInfo.rcMonitor;
    let wa = info.monitorInfo.rcWork;
    let is_primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;

    let mut dpi_x = 96u32;
    let mut dpi_y = 96u32;
    if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_err() {
        dpi_x = 96;
    }

    let meta = state.meta_map.get(&device_name.to_ascii_uppercase());
    let (id_seed, friendly_name, adapter_luid, output_index, rotation, is_hdr) = match meta {
        Some(m) => {
            let seed = if !m.monitor_device_path.is_empty() {
                m.monitor_device_path.clone()
            } else {
                device_name.clone()
            };
            let friendly = if !m.friendly_name.is_empty() {
                m.friendly_name.clone()
            } else {
                device_name.clone()
            };
            (
                seed,
                friendly,
                m.adapter_luid,
                m.output_index,
                m.rotation,
                m.is_hdr,
            )
        }
        None => (
            device_name.clone(),
            device_name.clone(),
            0,
            state.monitors.len() as u32,
            Rotation::Deg0,
            false,
        ),
    };

    state.monitors.push(MonitorInfo {
        id: stable_monitor_id(&id_seed),
        friendly_name,
        device_name,
        adapter_luid,
        output_index,
        bounds: PhysicalRect::new(
            rc.left,
            rc.top,
            (rc.right - rc.left).max(0) as u32,
            (rc.bottom - rc.top).max(0) as u32,
        ),
        work_area: PhysicalRect::new(
            wa.left,
            wa.top,
            (wa.right - wa.left).max(0) as u32,
            (wa.bottom - wa.top).max(0) as u32,
        ),
        dpi: dpi_x,
        rotation,
        is_primary,
        is_hdr,
    });

    BOOL(1)
}

pub fn enumerate_monitors() -> Result<Vec<MonitorInfo>, PlatformError> {
    let mut state = EnumState {
        monitors: Vec::new(),
        meta_map: query_display_config_map(),
    };
    unsafe {
        let ok = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(enum_monitor_proc),
            LPARAM(&mut state as *mut EnumState as isize),
        );
        if !ok.as_bool() && state.monitors.is_empty() {
            return Err(PlatformError::new("EnumDisplayMonitors failed"));
        }
    }

    // Primary first, then left-to-right, then top-to-bottom.
    state.monitors.sort_by(|a, b| {
        b.is_primary
            .cmp(&a.is_primary)
            .then(a.bounds.x.cmp(&b.bounds.x))
            .then(a.bounds.y.cmp(&b.bounds.y))
    });

    Ok(state.monitors)
}
