use fastview_core::{MonitorId, MonitorInfo, PhysicalRect, Rotation};
use std::collections::HashMap;
use std::fmt;
use std::mem::size_of;
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::{
    D3D11_SRV_DIMENSION_TEXTURE2D, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Resource,
    ID3D11ShaderResourceView, ID3D11Texture2D, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION,
    D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_TEX2D_SRV,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput1, IDXGIOutput5,
    IDXGIOutputDuplication, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
    SRCCOPY,
};

#[derive(Debug, Clone)]
pub struct CaptureError(pub String);

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CaptureError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureBackendKind {
    DxgiSameAdapter,
    DxgiCrossAdapter,
    GdiFallback,
}

impl fmt::Display for CaptureBackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DxgiSameAdapter => f.write_str("DXGI(SameAdapter-ZeroCopy)"),
            Self::DxgiCrossAdapter => f.write_str("DXGI(CrossAdapter-Staging)"),
            Self::GdiFallback => f.write_str("GDI(BitBlt-Fallback)"),
        }
    }
}

pub struct CapturedMonitorFrame {
    pub monitor_id: MonitorId,
    pub srv: Option<ID3D11ShaderResourceView>,
    pub width: u32,
    pub height: u32,
    pub is_hdr: bool,
    pub rotation: Rotation,
    pub backend: CaptureBackendKind,
    pub updated: bool,
}

struct SharedOutput {
    texture: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
}

struct DxgiSource {
    output: IDXGIOutput,
    duplication: Option<IDXGIOutputDuplication>,
    capture_device: ID3D11Device,
    capture_context: ID3D11DeviceContext,
    same_adapter: bool,
    staging_tex: Option<(ID3D11Texture2D, u32, u32, DXGI_FORMAT)>,
    gpu_dest: Option<SharedOutput>,
    has_initial_frame: bool,
    consecutive_errors: u32,
}

struct GdiSource {
    bounds: PhysicalRect,
    mem_dc: HDC,
    dib: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u8,
    width: u32,
    height: u32,
    gpu_dest: Option<SharedOutput>,
    last_hash: u64,
    has_initial_frame: bool,
}

// GdiSource is only driven from the single worker render thread.
impl Drop for GdiSource {
    fn drop(&mut self) {
        unsafe {
            if !self.mem_dc.is_invalid() {
                if !self.old_obj.is_invalid() {
                    let _ = SelectObject(self.mem_dc, self.old_obj);
                }
                if !self.dib.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(self.dib.0));
                }
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }
}

enum MonitorSource {
    Dxgi(DxgiSource),
    Gdi(GdiSource),
}

struct MonitorEntry {
    info: MonitorInfo,
    source: MonitorSource,
}

pub struct CapturePool {
    render_device: ID3D11Device,
    render_context: ID3D11DeviceContext,
    entries: Vec<MonitorEntry>,
    frames: Vec<CapturedMonitorFrame>,
}

fn luid_to_u64(high: i32, low: u32) -> u64 {
    ((high as u32 as u64) << 32) | u64::from(low)
}

fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn create_render_texture_srv(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
) -> Result<SharedOutput, CaptureError> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width.max(1),
        Height: height.max(1),
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut tex: Option<ID3D11Texture2D> = None;
    unsafe {
        device
            .CreateTexture2D(&desc, None, Some(&mut tex))
            .map_err(|e| CaptureError(format!("CreateTexture2D failed: {e}")))?;
    }
    let texture = tex.ok_or_else(|| CaptureError("CreateTexture2D returned null".into()))?;

    let srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_SRV {
                MostDetailedMip: 0,
                MipLevels: 1,
            },
        },
    };
    let mut srv: Option<ID3D11ShaderResourceView> = None;
    unsafe {
        device
            .CreateShaderResourceView(&texture, Some(&srv_desc), Some(&mut srv))
            .map_err(|e| CaptureError(format!("CreateShaderResourceView failed: {e}")))?;
    }
    let srv = srv.ok_or_else(|| CaptureError("CreateShaderResourceView returned null".into()))?;

    Ok(SharedOutput {
        texture,
        srv,
        width: desc.Width,
        height: desc.Height,
        format,
    })
}

fn create_staging_texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
) -> Result<ID3D11Texture2D, CaptureError> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width.max(1),
        Height: height.max(1),
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut tex: Option<ID3D11Texture2D> = None;
    unsafe {
        device
            .CreateTexture2D(&desc, None, Some(&mut tex))
            .map_err(|e| CaptureError(format!("CreateTexture2D(staging) failed: {e}")))?;
    }
    tex.ok_or_else(|| CaptureError("CreateTexture2D(staging) returned null".into()))
}

fn duplicate_output(
    device: &ID3D11Device,
    output: &IDXGIOutput,
) -> Result<IDXGIOutputDuplication, windows::core::Error> {
    unsafe {
        if let Ok(output5) = output.cast::<IDXGIOutput5>() {
            let formats = [DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT];
            if let Ok(dupl) = output5.DuplicateOutput1(device, 0, &formats) {
                return Ok(dupl);
            }
        }
        let output1: IDXGIOutput1 = output.cast()?;
        output1.DuplicateOutput(device)
    }
}

fn create_device_for_adapter(
    adapter: &IDXGIAdapter1,
) -> Result<(ID3D11Device, ID3D11DeviceContext), CaptureError> {
    unsafe {
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            None,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .map_err(|e| CaptureError(format!("D3D11CreateDevice(secondary) failed: {e}")))?;
        Ok((
            device.ok_or_else(|| CaptureError("secondary device null".into()))?,
            context.ok_or_else(|| CaptureError("secondary context null".into()))?,
        ))
    }
}

fn create_gdi_source(bounds: PhysicalRect) -> Result<GdiSource, CaptureError> {
    let w = bounds.width.max(1);
    let h = bounds.height.max(1);
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err(CaptureError("GetDC(None) failed".into()));
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_invalid() {
            let _ = ReleaseDC(None, screen_dc);
            return Err(CaptureError("CreateCompatibleDC failed".into()));
        }
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32), // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
        let _ = ReleaseDC(None, screen_dc);
        let dib = match dib {
            Ok(bmp) if !bmp.is_invalid() && !bits.is_null() => bmp,
            _ => {
                let _ = DeleteDC(mem_dc);
                return Err(CaptureError("CreateDIBSection failed".into()));
            }
        };
        let old_obj = SelectObject(mem_dc, HGDIOBJ(dib.0));
        Ok(GdiSource {
            bounds,
            mem_dc,
            dib,
            old_obj,
            bits: bits as *mut u8,
            width: w,
            height: h,
            gpu_dest: None,
            last_hash: 0,
            has_initial_frame: false,
        })
    }
}

fn quick_sample_hash(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let step = (bytes.len() / 2048).max(16);
    let mut i = 0;
    while i + 4 <= bytes.len() {
        h ^= u64::from(u32::from_le_bytes([
            bytes[i],
            bytes[i + 1],
            bytes[i + 2],
            bytes[i + 3],
        ]));
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
        i += step;
    }
    h
}

impl CapturePool {
    pub fn new(
        render_device: ID3D11Device,
        render_context: ID3D11DeviceContext,
        render_adapter_luid: u64,
        monitors: &[MonitorInfo],
    ) -> Result<Self, CaptureError> {
        let factory: IDXGIFactory1 = unsafe {
            CreateDXGIFactory1()
                .map_err(|e| CaptureError(format!("CreateDXGIFactory1 failed: {e}")))?
        };

        // Enumerate all DXGI outputs keyed by GDI device name (e.g. "\\.\DISPLAY1").
        let mut dxgi_outputs: HashMap<String, (IDXGIAdapter1, IDXGIOutput, u64)> = HashMap::new();
        let mut adapter_idx = 0u32;
        while let Ok(adapter) = unsafe { factory.EnumAdapters1(adapter_idx) } {
            adapter_idx += 1;
            let adapter_luid = unsafe {
                adapter
                    .GetDesc1()
                    .map(|d| luid_to_u64(d.AdapterLuid.HighPart, d.AdapterLuid.LowPart))
                    .unwrap_or(0)
            };
            let mut out_idx = 0u32;
            while let Ok(output) = unsafe { adapter.EnumOutputs(out_idx) } {
                out_idx += 1;
                if let Ok(desc) = unsafe { output.GetDesc() } {
                    let name = wide_to_string(&desc.DeviceName).to_ascii_uppercase();
                    if !name.is_empty() {
                        dxgi_outputs.insert(name, (adapter.clone(), output, adapter_luid));
                    }
                }
            }
        }

        let mut secondary_devices: HashMap<u64, (ID3D11Device, ID3D11DeviceContext)> = HashMap::new();
        let mut entries = Vec::with_capacity(monitors.len());
        let mut frames = Vec::with_capacity(monitors.len());

        for mon in monitors {
            let key = mon.device_name.to_ascii_uppercase();
            let mut source_opt: Option<(MonitorSource, CaptureBackendKind)> = None;

            if let Some((adapter, output, luid)) = dxgi_outputs.get(&key) {
                let same_adapter = *luid == render_adapter_luid;
                let dev_pair = if same_adapter {
                    Some((render_device.clone(), render_context.clone()))
                } else if let Some(existing) = secondary_devices.get(luid) {
                    Some((existing.0.clone(), existing.1.clone()))
                } else if let Ok(created) = create_device_for_adapter(adapter) {
                    secondary_devices.insert(*luid, (created.0.clone(), created.1.clone()));
                    Some(created)
                } else {
                    None
                };

                if let Some((cap_dev, cap_ctx)) = dev_pair {
                    if let Ok(dupl) = duplicate_output(&cap_dev, output) {
                        let backend = if same_adapter {
                            CaptureBackendKind::DxgiSameAdapter
                        } else {
                            CaptureBackendKind::DxgiCrossAdapter
                        };
                        source_opt = Some((
                            MonitorSource::Dxgi(DxgiSource {
                                output: output.clone(),
                                duplication: Some(dupl),
                                capture_device: cap_dev,
                                capture_context: cap_ctx,
                                same_adapter,
                                staging_tex: None,
                                gpu_dest: None,
                                has_initial_frame: false,
                                consecutive_errors: 0,
                            }),
                            backend,
                        ));
                    }
                }
            }

            let (source, backend) = match source_opt {
                Some(pair) => pair,
                None => {
                    let gdi = create_gdi_source(mon.bounds)?;
                    (MonitorSource::Gdi(gdi), CaptureBackendKind::GdiFallback)
                }
            };

            frames.push(CapturedMonitorFrame {
                monitor_id: mon.id.clone(),
                srv: None,
                width: mon.bounds.width,
                height: mon.bounds.height,
                is_hdr: mon.is_hdr,
                rotation: mon.rotation,
                backend,
                updated: false,
            });
            entries.push(MonitorEntry {
                info: mon.clone(),
                source,
            });
        }

        Ok(Self {
            render_device,
            render_context,
            entries,
            frames,
        })
    }

    pub fn frames(&self) -> &[CapturedMonitorFrame] {
        &self.frames
    }

    /// Polls every monitor source. Returns `true` if any monitor frame changed.
    pub fn poll_frames(&mut self, timeout_ms: u32) -> Result<bool, CaptureError> {
        let mut any_updated = false;
        let per_output_timeout = if self.entries.is_empty() {
            0
        } else {
            (timeout_ms / self.entries.len() as u32).clamp(0, 16)
        };

        for idx in 0..self.entries.len() {
            let entry = &mut self.entries[idx];
            let frame = &mut self.frames[idx];
            frame.updated = false;

            let updated = match &mut entry.source {
                MonitorSource::Dxgi(src) => {
                    match poll_dxgi_source(
                        src,
                        &self.render_device,
                        &self.render_context,
                        frame,
                        if src.has_initial_frame {
                            per_output_timeout
                        } else {
                            50
                        },
                    ) {
                        Ok(u) => {
                            src.consecutive_errors = 0;
                            u
                        }
                        Err(_) => {
                            src.consecutive_errors += 1;
                            if src.consecutive_errors >= 4 {
                                // Promote persistent DXGI failure (e.g. virtual display) to GDI fallback.
                                if let Ok(gdi) = create_gdi_source(entry.info.bounds) {
                                    entry.source = MonitorSource::Gdi(gdi);
                                    frame.backend = CaptureBackendKind::GdiFallback;
                                    if let MonitorSource::Gdi(ref mut g) = entry.source {
                                        poll_gdi_source(
                                            g,
                                            &self.render_device,
                                            &self.render_context,
                                            frame,
                                        )
                                        .unwrap_or(false)
                                    } else {
                                        false
                                    }
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        }
                    }
                }
                MonitorSource::Gdi(src) => {
                    poll_gdi_source(src, &self.render_device, &self.render_context, frame)
                        .unwrap_or(false)
                }
            };

            if updated {
                frame.updated = true;
                any_updated = true;
            }
        }

        Ok(any_updated)
    }

    pub fn release(&mut self) {
        self.entries.clear();
        self.frames.clear();
    }
}

fn poll_dxgi_source(
    src: &mut DxgiSource,
    render_device: &ID3D11Device,
    render_context: &ID3D11DeviceContext,
    frame: &mut CapturedMonitorFrame,
    timeout_ms: u32,
) -> Result<bool, CaptureError> {
    if src.duplication.is_none() {
        let dupl = duplicate_output(&src.capture_device, &src.output)
            .map_err(|e| CaptureError(format!("recreate duplication failed: {e}")))?;
        src.duplication = Some(dupl);
    }
    let dupl = src.duplication.as_ref().unwrap();

    let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
    let mut desktop_res = None;
    let acquire_res = unsafe { dupl.AcquireNextFrame(timeout_ms, &mut frame_info, &mut desktop_res) };

    match acquire_res {
        Ok(()) => {}
        Err(e) => {
            if e.code() == DXGI_ERROR_WAIT_TIMEOUT {
                return Ok(false);
            }
            if e.code() == DXGI_ERROR_ACCESS_LOST {
                src.duplication = None;
                return Ok(false);
            }
            return Err(CaptureError(format!("AcquireNextFrame failed: {e}")));
        }
    }

    let result = (|| -> Result<bool, CaptureError> {
        // After the initial full capture, skip redundant copies if desktop surface did not update.
        if src.has_initial_frame
            && frame_info.LastPresentTime == 0
            && frame_info.TotalMetadataBufferSize == 0
        {
            return Ok(false);
        }

        let res = desktop_res.ok_or_else(|| CaptureError("AcquireNextFrame returned null resource".into()))?;
        let src_tex: ID3D11Texture2D = res
            .cast()
            .map_err(|e| CaptureError(format!("cast to ID3D11Texture2D failed: {e}")))?;

        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe {
            src_tex.GetDesc(&mut desc);
        }

        let need_dest = match &src.gpu_dest {
            Some(d) => d.width != desc.Width || d.height != desc.Height || d.format != desc.Format,
            None => true,
        };
        if need_dest {
            src.gpu_dest = Some(create_render_texture_srv(
                render_device,
                desc.Width,
                desc.Height,
                desc.Format,
            )?);
        }
        let dest = src.gpu_dest.as_ref().unwrap();

        if src.same_adapter {
            unsafe {
                let dst_res: ID3D11Resource = dest.texture.cast().unwrap();
                let s_res: ID3D11Resource = src_tex.cast().unwrap();
                render_context.CopyResource(&dst_res, &s_res);
            }
        } else {
            let need_stage = match &src.staging_tex {
                Some((_, w, h, f)) => *w != desc.Width || *h != desc.Height || *f != desc.Format,
                None => true,
            };
            if need_stage {
                let st = create_staging_texture(
                    &src.capture_device,
                    desc.Width,
                    desc.Height,
                    desc.Format,
                )?;
                src.staging_tex = Some((st, desc.Width, desc.Height, desc.Format));
            }
            let (staging, _, _, _) = src.staging_tex.as_ref().unwrap();
            unsafe {
                let dst_st: ID3D11Resource = staging.cast().unwrap();
                let s_res: ID3D11Resource = src_tex.cast().unwrap();
                src.capture_context.CopyResource(&dst_st, &s_res);
                src.capture_context.Flush();

                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                if src
                    .capture_context
                    .Map(&dst_st, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .is_ok()
                {
                    let dst_res: ID3D11Resource = dest.texture.cast().unwrap();
                    render_context.UpdateSubresource(
                        &dst_res,
                        0,
                        None,
                        mapped.pData,
                        mapped.RowPitch,
                        0,
                    );
                    src.capture_context.Unmap(&dst_st, 0);
                }
            }
        }

        src.has_initial_frame = true;
        frame.srv = Some(dest.srv.clone());
        frame.width = dest.width;
        frame.height = dest.height;
        frame.is_hdr = dest.format == DXGI_FORMAT_R16G16B16A16_FLOAT;
        Ok(true)
    })();

    unsafe {
        let _ = dupl.ReleaseFrame();
    }
    result
}

fn poll_gdi_source(
    src: &mut GdiSource,
    render_device: &ID3D11Device,
    render_context: &ID3D11DeviceContext,
    frame: &mut CapturedMonitorFrame,
) -> Result<bool, CaptureError> {
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err(CaptureError("GetDC(None) failed".into()));
        }
        let ok = BitBlt(
            src.mem_dc,
            0,
            0,
            src.width as i32,
            src.height as i32,
            screen_dc,
            src.bounds.x,
            src.bounds.y,
            SRCCOPY,
        );
        let _ = ReleaseDC(None, screen_dc);
        if ok.is_err() {
            return Ok(false);
        }

        let byte_len = (src.width as usize) * (src.height as usize) * 4;
        let slice = std::slice::from_raw_parts(src.bits, byte_len);
        let hash = quick_sample_hash(slice);
        if src.has_initial_frame && hash == src.last_hash {
            return Ok(false);
        }
        src.last_hash = hash;

        if src.gpu_dest.is_none() {
            src.gpu_dest = Some(create_render_texture_srv(
                render_device,
                src.width,
                src.height,
                DXGI_FORMAT_B8G8R8A8_UNORM,
            )?);
        }
        let dest = src.gpu_dest.as_ref().unwrap();
        let dst_res: ID3D11Resource = dest.texture.cast().unwrap();
        render_context.UpdateSubresource(
            &dst_res,
            0,
            None,
            src.bits as *const _,
            src.width * 4,
            0,
        );

        src.has_initial_frame = true;
        frame.srv = Some(dest.srv.clone());
        frame.width = dest.width;
        frame.height = dest.height;
        frame.is_hdr = false;
        Ok(true)
    }
}
