use crate::hud_text::create_hud_badge;
use crate::window::{OverlayAction, OverlayWindow};
use fastview_capture::CapturedMonitorFrame;
use fastview_core::{
    map_cursor_to_plan, ComputedOverlayPlan, LayoutStyle, MonitorId, OverlayState,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::size_of;
use std::rc::Rc;
use windows::core::{Interface, PCSTR};
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP,
    D3D_FEATURE_LEVEL_11_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext,
    ID3D11PixelShader, ID3D11SamplerState, ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER,
    D3D11_BLEND_DESC, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD,
    D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_COMPARISON_ALWAYS,
    D3D11_CPU_ACCESS_WRITE, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_WRITE_DISCARD, D3D11_RENDER_TARGET_BLEND_DESC,
    D3D11_SAMPLER_DESC, D3D11_SDK_VERSION, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DYNAMIC,
    D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::DirectComposition::{DCompositionCreateDevice, IDCompositionDevice};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIDevice, IDXGIFactory2, DXGI_PRESENT,
};

const SHADER_SRC: &str = include_str!("shaders.hlsl");

#[repr(C)]
#[derive(Clone, Copy)]
struct QuadCB {
    dst_rect: [f32; 4],
    win_size: [f32; 4],
    src_uv: [f32; 4],
    fill_color: [f32; 4],
    border_color: [f32; 4],
    params: [f32; 4],
}

pub struct DirectCompRenderer {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    dxgi_factory: IDXGIFactory2,
    dcomp_device: IDCompositionDevice,
    adapter_luid: u64,
    vs_quad: ID3D11VertexShader,
    ps_panel: ID3D11PixelShader,
    ps_tile: ID3D11PixelShader,
    ps_solid: ID3D11PixelShader,
    ps_hud: ID3D11PixelShader,
    cb_quad: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    blend_premul: ID3D11BlendState,
    windows: Vec<OverlayWindow>,
    actions: Rc<RefCell<Vec<OverlayAction>>>,
    style: LayoutStyle,
    mode: OverlayState,
}

fn compile_shader(entry: &str, target: &str) -> Result<Vec<u8>, String> {
    let mut entry_z = entry.as_bytes().to_vec();
    entry_z.push(0);
    let mut target_z = target.as_bytes().to_vec();
    target_z.push(0);

    let mut blob: Option<ID3DBlob> = None;
    let mut err_blob: Option<ID3DBlob> = None;
    unsafe {
        let res = D3DCompile(
            SHADER_SRC.as_ptr() as *const _,
            SHADER_SRC.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR(entry_z.as_ptr()),
            PCSTR(target_z.as_ptr()),
            0,
            0,
            &mut blob,
            Some(&mut err_blob),
        );
        if res.is_err() {
            let msg = if let Some(eb) = err_blob {
                let slice = std::slice::from_raw_parts(
                    eb.GetBufferPointer() as *const u8,
                    eb.GetBufferSize(),
                );
                String::from_utf8_lossy(slice).into_owned()
            } else {
                res.unwrap_err().to_string()
            };
            return Err(format!("HLSL compile {entry} ({target}) failed: {msg}"));
        }
        let b = blob.ok_or_else(|| "D3DCompile returned empty blob".to_string())?;
        Ok(
            std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize())
                .to_vec(),
        )
    }
}

fn luid_to_u64(high: i32, low: u32) -> u64 {
    ((high as u32 as u64) << 32) | u64::from(low)
}

fn pick_adapter(preferred_luid: u64) -> Option<(IDXGIAdapter1, u64)> {
    unsafe {
        let factory: IDXGIFactory2 = CreateDXGIFactory1().ok()?;
        let mut fallback: Option<(IDXGIAdapter1, u64)> = None;
        let mut i = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            i += 1;
            if let Ok(desc) = adapter.GetDesc1() {
                let luid = luid_to_u64(desc.AdapterLuid.HighPart, desc.AdapterLuid.LowPart);
                if preferred_luid != 0 && luid == preferred_luid {
                    return Some((adapter, luid));
                }
                if fallback.is_none() && (desc.Flags & 2) == 0 {
                    fallback = Some((adapter, luid));
                }
            }
        }
        fallback
    }
}

impl DirectCompRenderer {
    pub fn new(preferred_adapter_luid: u64) -> Result<Self, String> {
        let (device, context, adapter_luid) = unsafe {
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            let mut chosen_luid = 0u64;

            let mut created = false;
            if let Some((adapter, luid)) = pick_adapter(preferred_adapter_luid) {
                if D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    None,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&[D3D_FEATURE_LEVEL_11_0]),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
                .is_ok()
                {
                    chosen_luid = luid;
                    created = true;
                }
            }

            if !created {
                if D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    None,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&[D3D_FEATURE_LEVEL_11_0]),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
                .is_ok()
                {
                    created = true;
                }
            }

            if !created {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    None,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&[D3D_FEATURE_LEVEL_11_0]),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
                .map_err(|e| format!("D3D11CreateDevice(WARP) failed: {e}"))?;
            }

            let dev = device.ok_or_else(|| "D3D11 device null".to_string())?;
            let ctx = context.ok_or_else(|| "D3D11 context null".to_string())?;
            if chosen_luid == 0 {
                if let Ok(dxgi_dev) = dev.cast::<IDXGIDevice>() {
                    if let Ok(adapter) = dxgi_dev.GetAdapter() {
                        if let Ok(desc) = adapter.GetDesc() {
                            chosen_luid =
                                luid_to_u64(desc.AdapterLuid.HighPart, desc.AdapterLuid.LowPart);
                        }
                    }
                }
            }
            (dev, ctx, chosen_luid)
        };

        let dxgi_device: IDXGIDevice = device
            .cast()
            .map_err(|e| format!("cast IDXGIDevice failed: {e}"))?;
        let dxgi_factory: IDXGIFactory2 = unsafe {
            let adapter = dxgi_device
                .GetAdapter()
                .map_err(|e| format!("GetAdapter failed: {e}"))?;
            adapter
                .GetParent()
                .map_err(|e| format!("GetParent(IDXGIFactory2) failed: {e}"))?
        };
        let dcomp_device: IDCompositionDevice = unsafe {
            DCompositionCreateDevice(&dxgi_device)
                .map_err(|e| format!("DCompositionCreateDevice failed: {e}"))?
        };

        let vs_bytes = compile_shader("vs_quad", "vs_5_0")?;
        let ps_panel_bytes = compile_shader("ps_panel", "ps_5_0")?;
        let ps_tile_bytes = compile_shader("ps_tile", "ps_5_0")?;
        let ps_solid_bytes = compile_shader("ps_solid_sdf", "ps_5_0")?;
        let ps_hud_bytes = compile_shader("ps_hud_tex", "ps_5_0")?;

        let (vs_quad, ps_panel, ps_tile, ps_solid, ps_hud) = unsafe {
            let mut vs = None;
            device
                .CreateVertexShader(&vs_bytes, None, Some(&mut vs))
                .map_err(|e| format!("CreateVertexShader: {e}"))?;
            let mut p_panel = None;
            device
                .CreatePixelShader(&ps_panel_bytes, None, Some(&mut p_panel))
                .map_err(|e| format!("CreatePixelShader(panel): {e}"))?;
            let mut p_tile = None;
            device
                .CreatePixelShader(&ps_tile_bytes, None, Some(&mut p_tile))
                .map_err(|e| format!("CreatePixelShader(tile): {e}"))?;
            let mut p_solid = None;
            device
                .CreatePixelShader(&ps_solid_bytes, None, Some(&mut p_solid))
                .map_err(|e| format!("CreatePixelShader(solid): {e}"))?;
            let mut p_hud = None;
            device
                .CreatePixelShader(&ps_hud_bytes, None, Some(&mut p_hud))
                .map_err(|e| format!("CreatePixelShader(hud): {e}"))?;
            (
                vs.unwrap(),
                p_panel.unwrap(),
                p_tile.unwrap(),
                p_solid.unwrap(),
                p_hud.unwrap(),
            )
        };

        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: size_of::<QuadCB>() as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let cb_quad = unsafe {
            let mut buf = None;
            device
                .CreateBuffer(&cb_desc, None, Some(&mut buf))
                .map_err(|e| format!("CreateBuffer(cb_quad): {e}"))?;
            buf.unwrap()
        };

        let sam_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MipLODBias: 0.0,
            MaxAnisotropy: 1,
            ComparisonFunc: D3D11_COMPARISON_ALWAYS,
            BorderColor: [0.0; 4],
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
        };
        let sampler = unsafe {
            let mut s = None;
            device
                .CreateSamplerState(&sam_desc, Some(&mut s))
                .map_err(|e| format!("CreateSamplerState: {e}"))?;
            s.unwrap()
        };

        let mut blend_desc = D3D11_BLEND_DESC::default();
        blend_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let blend_premul = unsafe {
            let mut b = None;
            device
                .CreateBlendState(&blend_desc, Some(&mut b))
                .map_err(|e| format!("CreateBlendState: {e}"))?;
            b.unwrap()
        };

        Ok(Self {
            device,
            context,
            dxgi_factory,
            dcomp_device,
            adapter_luid,
            vs_quad,
            ps_panel,
            ps_tile,
            ps_solid,
            ps_hud,
            cb_quad,
            sampler,
            blend_premul,
            windows: Vec::new(),
            actions: Rc::new(RefCell::new(Vec::new())),
            style: LayoutStyle::default(),
            mode: OverlayState::Active,
        })
    }

    pub fn device(&self) -> ID3D11Device {
        self.device.clone()
    }

    pub fn context(&self) -> ID3D11DeviceContext {
        self.context.clone()
    }

    pub fn adapter_luid(&self) -> u64 {
        self.adapter_luid
    }

    pub fn window_count(&self) -> usize {
        self.windows.len()
    }

    pub fn all_excluded_from_capture(&self) -> bool {
        !self.windows.is_empty() && self.windows.iter().all(|w| w.exclude_from_capture_ok)
    }

    pub fn drain_actions(&self) -> Vec<OverlayAction> {
        self.actions.borrow_mut().drain(..).collect()
    }

    pub fn take_any_window_dirty(&mut self) -> bool {
        let mut dirty = false;
        for w in &mut self.windows {
            if w.take_needs_redraw() {
                dirty = true;
            }
        }
        dirty
    }

    pub fn update_tiles_only(&mut self, plans: &[ComputedOverlayPlan]) -> Result<(), String> {
        for win in &mut self.windows {
            if let Some(plan) = plans.iter().find(|p| p.host_monitor == win.plan().host_monitor) {
                win.set_tiles_and_opacity(plan);
            }
        }
        Ok(())
    }

    pub fn sync_plans(
        &mut self,
        plans: &[ComputedOverlayPlan],
        style: &LayoutStyle,
        mode: OverlayState,
    ) -> Result<(), String> {
        self.style = style.clone();
        self.mode = mode;

        // Reuse existing windows by host_monitor when possible.
        let mut existing: HashMap<MonitorId, OverlayWindow> = self
            .windows
            .drain(..)
            .map(|w| (w.plan().host_monitor.clone(), w))
            .collect();

        for plan in plans {
            let mut win = if let Some(mut w) = existing.remove(&plan.host_monitor) {
                w.sync_plan(&self.device, plan.clone(), mode)?;
                w
            } else {
                OverlayWindow::create(
                    &self.device,
                    &self.dxgi_factory,
                    &self.dcomp_device,
                    plan.clone(),
                    mode,
                    self.actions.clone(),
                )?
            };
            self.refresh_badges(&mut win);
            self.windows.push(win);
        }

        unsafe {
            let _ = self.dcomp_device.Commit();
        }
        Ok(())
    }

    fn refresh_badges(&self, win: &mut OverlayWindow) {
        if self.style.show_monitor_badge {
            let labels: Vec<String> = win.plan().tiles.iter().map(|t| t.label.clone()).collect();
            let needed = labels.len();
            if win.tile_badges.len() != needed {
                win.tile_badges.resize_with(needed, || None);
            }
            for (idx, label) in labels.iter().enumerate() {
                let stale = win.tile_badges[idx]
                    .as_ref()
                    .map(|b| &b.text != label)
                    .unwrap_or(true);
                if stale {
                    win.tile_badges[idx] = create_hud_badge(
                        &self.device,
                        label,
                        12,
                        [24, 18, 12, 200],
                        [241, 245, 249],
                        7,
                        2,
                    );
                }
            }
        } else {
            win.tile_badges.clear();
        }

        let mode_text = match self.mode {
            OverlayState::Editing => {
                Some("编辑模式: 拖拽移动 | 拖拽边框缩放 | Shift+拖框裁剪ROI | 滚轮透明度 | S同步全屏 | R重置ROI | Enter保存 | Esc取消")
            }
            OverlayState::Pinned => Some("常驻置顶 (F3 取消 | F2 编辑 | Esc 隐藏)"),
            _ => None,
        };
        match mode_text {
            Some(text) => {
                let stale = win
                    .mode_badge
                    .as_ref()
                    .map(|b| b.text != text)
                    .unwrap_or(true);
                if stale {
                    let bg = if self.mode == OverlayState::Editing {
                        [130, 58, 15, 235]
                    } else {
                        [16, 85, 146, 225]
                    };
                    win.mode_badge =
                        create_hud_badge(&self.device, text, 13, bg, [255, 255, 255], 12, 4);
                }
            }
            None => {
                win.mode_badge = None;
            }
        }
    }

    pub fn render_all(
        &mut self,
        frames: &[CapturedMonitorFrame],
        cursor_pos: Option<(i32, i32)>,
    ) -> Result<(), String> {
        let frame_map: HashMap<&MonitorId, &CapturedMonitorFrame> =
            frames.iter().map(|f| (&f.monitor_id, f)).collect();

        let mut windows = std::mem::take(&mut self.windows);
        for win in &mut windows {
            win.ensure_swapchain_size(&self.device)?;
            let Some(rtv) = win.rtv().cloned() else {
                continue;
            };
            let plan = win.plan();
            let win_w = plan.window_rect.width.max(1) as f32;
            let win_h = plan.window_rect.height.max(1) as f32;
            let opacity = plan.opacity.clamp(0.2, 1.0);

            unsafe {
                let vp = D3D11_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: win_w,
                    Height: win_h,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                };
                self.context.RSSetViewports(Some(&[vp]));
                self.context
                    .OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
                self.context.OMSetBlendState(&self.blend_premul, None, u32::MAX);
                self.context.ClearRenderTargetView(&rtv, &[0.0, 0.0, 0.0, 0.0]);
                self.context
                    .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                self.context.VSSetShader(&self.vs_quad, None);
                self.context
                    .VSSetConstantBuffers(0, Some(&[Some(self.cb_quad.clone())]));
                self.context
                    .PSSetConstantBuffers(0, Some(&[Some(self.cb_quad.clone())]));
                self.context
                    .PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            }

            // 1. Background glass panel
            let panel_border = match self.mode {
                OverlayState::Editing => [0.22, 0.74, 0.97, 0.95], // vivid cyan
                OverlayState::Pinned => [0.98, 0.75, 0.14, 0.90],  // warm amber
                _ => [0.58, 0.64, 0.72, 0.42],
            };
            let panel_bw = if self.mode == OverlayState::Editing {
                2.5
            } else {
                1.5
            };
            self.draw_quad(
                &self.ps_panel,
                QuadCB {
                    dst_rect: [0.0, 0.0, win_w, win_h],
                    win_size: [win_w, win_h, self.style.corner_radius_px, panel_bw],
                    src_uv: [0.0, 0.0, 1.0, 1.0],
                    fill_color: [0.06, 0.08, 0.12, 0.84],
                    border_color: panel_border,
                    params: [opacity, 0.0, 0.0, 0.0],
                },
                None,
            );

            // 2. Monitor tiles (real-time captured frames)
            let tile_radius = (self.style.corner_radius_px - 3.0).max(2.0);
            for (idx, tile) in plan.tiles.iter().enumerate() {
                let d = tile.dest_rect;
                let border = if tile.is_host_monitor && self.style.highlight_self_border {
                    [0.22, 0.74, 0.97, 0.95]
                } else {
                    [0.39, 0.45, 0.55, 0.55]
                };
                let bw = if tile.is_host_monitor && self.style.highlight_self_border {
                    2.0
                } else {
                    1.0
                };

                if let Some(frame) = frame_map.get(&tile.source_monitor) {
                    if let Some(srv) = &frame.srv {
                        self.draw_quad(
                            &self.ps_tile,
                            QuadCB {
                                dst_rect: [d.x, d.y, d.width, d.height],
                                win_size: [win_w, win_h, tile_radius, bw],
                                src_uv: [
                                    tile.src_uv.x,
                                    tile.src_uv.y,
                                    tile.src_uv.width,
                                    tile.src_uv.height,
                                ],
                                fill_color: [1.0, 1.0, 1.0, 1.0],
                                border_color: border,
                                params: [
                                    opacity,
                                    if frame.is_hdr { 1.0 } else { 0.0 },
                                    tile.rotation as u8 as f32,
                                    0.0,
                                ],
                            },
                            Some(srv),
                        );
                    } else {
                        self.draw_quad(
                            &self.ps_solid,
                            QuadCB {
                                dst_rect: [d.x, d.y, d.width, d.height],
                                win_size: [win_w, win_h, tile_radius, bw],
                                src_uv: [0.0; 4],
                                fill_color: [0.11, 0.14, 0.20, 0.92],
                                border_color: border,
                                params: [opacity, 0.0, 0.0, 0.0],
                            },
                            None,
                        );
                    }
                } else {
                    self.draw_quad(
                        &self.ps_solid,
                        QuadCB {
                            dst_rect: [d.x, d.y, d.width, d.height],
                            win_size: [win_w, win_h, tile_radius, bw],
                            src_uv: [0.0; 4],
                            fill_color: [0.11, 0.14, 0.20, 0.92],
                            border_color: border,
                            params: [opacity, 0.0, 0.0, 0.0],
                        },
                        None,
                    );
                }

                // 3. Optional monitor badge
                if self.style.show_monitor_badge {
                    if let Some(Some(badge)) = win.tile_badges.get(idx) {
                        if d.width > badge.width as f32 + 12.0
                            && d.height > badge.height as f32 + 12.0
                        {
                            self.draw_quad(
                                &self.ps_hud,
                                QuadCB {
                                    dst_rect: [
                                        d.x + 6.0,
                                        d.y + 6.0,
                                        badge.width as f32,
                                        badge.height as f32,
                                    ],
                                    win_size: [win_w, win_h, 0.0, 0.0],
                                    src_uv: [0.0, 0.0, 1.0, 1.0],
                                    fill_color: [1.0; 4],
                                    border_color: [0.0; 4],
                                    params: [opacity, 0.0, 0.0, 0.0],
                                },
                                Some(&badge.srv),
                            );
                        }
                    }
                }
            }

            // 4. Live cursor indicator dot
            if self.style.show_cursor_indicator {
                if let Some((cx, cy)) = cursor_pos {
                    if let Some((lx, ly)) = map_cursor_to_plan(plan, cx, cy) {
                        let dot = 10.0_f32;
                        self.draw_quad(
                            &self.ps_solid,
                            QuadCB {
                                dst_rect: [lx - dot * 0.5, ly - dot * 0.5, dot, dot],
                                win_size: [win_w, win_h, dot * 0.5, 2.0],
                                src_uv: [0.0; 4],
                                fill_color: [0.98, 0.27, 0.27, 0.95],
                                border_color: [1.0, 1.0, 1.0, 0.95],
                                params: [opacity, 0.0, 0.0, 0.0],
                            },
                            None,
                        );
                    }
                }
            }

            // 5. Edit mode corner resize handles + active ROI crop box
            if self.mode == OverlayState::Editing {
                let hs = 10.0_f32;
                let corners = [
                    (2.0, 2.0),
                    (win_w - hs - 2.0, 2.0),
                    (2.0, win_h - hs - 2.0),
                    (win_w - hs - 2.0, win_h - hs - 2.0),
                ];
                for (hx, hy) in corners {
                    self.draw_quad(
                        &self.ps_solid,
                        QuadCB {
                            dst_rect: [hx, hy, hs, hs],
                            win_size: [win_w, win_h, 3.0, 1.0],
                            src_uv: [0.0; 4],
                            fill_color: [0.22, 0.74, 0.97, 0.95],
                            border_color: [1.0, 1.0, 1.0, 0.9],
                            params: [1.0, 0.0, 0.0, 0.0],
                        },
                        None,
                    );
                }

                if let Some(drag) = win.active_crop_drag() {
                    let r = drag.rect;
                    self.draw_quad(
                        &self.ps_solid,
                        QuadCB {
                            dst_rect: [r.x, r.y, r.width, r.height],
                            win_size: [win_w, win_h, 2.0, 2.0],
                            src_uv: [0.0; 4],
                            fill_color: [0.22, 0.74, 0.97, 0.22],
                            border_color: [0.98, 0.75, 0.14, 0.98],
                            params: [1.0, 0.0, 0.0, 0.0],
                        },
                        None,
                    );
                }
            }

            // 6. Mode hint pill at bottom center
            if let Some(badge) = &win.mode_badge {
                let max_w = (win_w - 16.0).max(40.0);
                let bw = (badge.width as f32).min(max_w);
                let bh = badge.height as f32 * (bw / badge.width.max(1) as f32);
                let bx = (win_w - bw) * 0.5;
                let by = (win_h - bh - 6.0).max(4.0);
                self.draw_quad(
                    &self.ps_hud,
                    QuadCB {
                        dst_rect: [bx, by, bw, bh],
                        win_size: [win_w, win_h, 0.0, 0.0],
                        src_uv: [0.0, 0.0, 1.0, 1.0],
                        fill_color: [1.0; 4],
                        border_color: [0.0; 4],
                        params: [1.0, 0.0, 0.0, 0.0],
                    },
                    Some(&badge.srv),
                );
            }

            unsafe {
                let _ = win.swap_chain().Present(0, DXGI_PRESENT(0));
            }
        }
        self.windows = windows;

        unsafe {
            let _ = self.dcomp_device.Commit();
        }
        Ok(())
    }

    fn draw_quad(
        &self,
        ps: &ID3D11PixelShader,
        cb: QuadCB,
        srv: Option<&windows::Win32::Graphics::Direct3D11::ID3D11ShaderResourceView>,
    ) {
        unsafe {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if self
                .context
                .Map(&self.cb_quad, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                .is_ok()
            {
                std::ptr::copy_nonoverlapping(
                    &cb as *const QuadCB as *const u8,
                    mapped.pData as *mut u8,
                    size_of::<QuadCB>(),
                );
                self.context.Unmap(&self.cb_quad, 0);
            }
            self.context.PSSetShader(ps, None);
            if let Some(s) = srv {
                self.context.PSSetShaderResources(0, Some(&[Some(s.clone())]));
            } else {
                self.context.PSSetShaderResources(0, Some(&[None]));
            }
            self.context.Draw(4, 0);
        }
    }

    pub fn destroy_windows(&mut self) {
        self.windows.clear();
        unsafe {
            let _ = self.dcomp_device.Commit();
            self.context.ClearState();
            self.context.Flush();
        }
    }
}
