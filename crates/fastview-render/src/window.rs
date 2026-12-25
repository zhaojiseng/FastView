use crate::hud_text::HudBadgeTexture;
use fastview_core::{
    hit_test_tile, local_drag_to_monitor_crop, window_rect_to_normalized, ComputedOverlayPlan,
    MonitorId, NormalizedRect, OverlayState, PhysicalRect, RectF32, MIN_OVERLAY_HEIGHT,
    MIN_OVERLAY_WIDTH,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::OnceLock;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11RenderTargetView, ID3D11Texture2D,
};
use windows::Win32::Graphics::DirectComposition::{
    IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIFactory2, IDXGISwapChain1, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_ESCAPE, VK_RETURN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GetCursorPos, GetWindowLongPtrW, LoadCursorW, RegisterClassExW, SetCursor, SetForegroundWindow,
    SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow, TrackPopupMenu,
    CS_DBLCLKS, GWL_EXSTYLE, GWLP_USERDATA, IDC_ARROW, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS,
    IDC_SIZENWSE, IDC_SIZEWE, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, SWP_NOACTIVATE,
    SWP_NOZORDER, SW_SHOWNOACTIVATE, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    WDA_EXCLUDEFROMCAPTURE, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONUP, WM_SETCURSOR, WNDCLASSEXW, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const EDGE_MARGIN_PX: f32 = 12.0;

const EDGE_LEFT: u8 = 1;
const EDGE_RIGHT: u8 = 2;
const EDGE_TOP: u8 = 4;
const EDGE_BOTTOM: u8 = 8;

const CTX_EDIT: u32 = 2001;
const CTX_PIN: u32 = 2002;
const CTX_RESET: u32 = 2003;
const CTX_HIDE: u32 = 2004;

#[derive(Debug, Clone)]
pub enum OverlayAction {
    Hide,
    EnterEditMode,
    TogglePin,
    CommitEdit,
    CancelEdit,
    ResetTopology,
    TeleportCursor {
        x: i32,
        y: i32,
    },
    PreviewWindowRect {
        host_monitor: MonitorId,
        norm_rect: NormalizedRect,
        opacity: f32,
    },
    SyncWindowRectAll {
        host_monitor: MonitorId,
        norm_rect: NormalizedRect,
        opacity: f32,
    },
    SetMonitorCrop {
        monitor_id: MonitorId,
        crop: NormalizedRect,
    },
    ResetMonitorCrop {
        monitor_id: MonitorId,
    },
}

#[derive(Debug, Clone)]
pub struct CropDragVisual {
    pub rect: RectF32,
}

#[derive(Debug, Clone)]
enum DragKind {
    Move {
        start_cursor: (i32, i32),
        orig_rect: PhysicalRect,
    },
    Resize {
        edges: u8,
        start_cursor: (i32, i32),
        orig_rect: PhysicalRect,
    },
    Crop {
        tile_idx: usize,
        start_local: (f32, f32),
        curr_local: (f32, f32),
    },
}

struct WindowContext {
    plan: ComputedOverlayPlan,
    mode: OverlayState,
    click_through: bool,
    drag: Option<DragKind>,
    last_local: (f32, f32),
    actions: Rc<RefCell<Vec<OverlayAction>>>,
    needs_resize: bool,
    needs_redraw: bool,
}

pub struct OverlayWindow {
    pub hwnd: HWND,
    pub exclude_from_capture_ok: bool,
    swap_chain: IDXGISwapChain1,
    rtv: Option<ID3D11RenderTargetView>,
    swap_size: (u32, u32),
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    ctx: Box<WindowContext>,
    pub tile_badges: Vec<Option<HudBadgeTexture>>,
    pub mode_badge: Option<HudBadgeTexture>,
}

fn ensure_window_class() -> &'static [u16] {
    static CLASS_NAME: OnceLock<Vec<u16>> = OnceLock::new();
    CLASS_NAME.get_or_init(|| {
        let name: Vec<u16> = "FastViewOverlayWindowClass\0".encode_utf16().collect();
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(overlay_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(name.as_ptr()),
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
        }
        name
    })
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn hit_test_edges(w: f32, h: f32, lx: f32, ly: f32) -> u8 {
    let mut mask = 0u8;
    if lx <= EDGE_MARGIN_PX {
        mask |= EDGE_LEFT;
    } else if lx >= w - EDGE_MARGIN_PX {
        mask |= EDGE_RIGHT;
    }
    if ly <= EDGE_MARGIN_PX {
        mask |= EDGE_TOP;
    } else if ly >= h - EDGE_MARGIN_PX {
        mask |= EDGE_BOTTOM;
    }
    mask
}

fn cursor_for_edges(edges: u8) {
    let id = match edges {
        0 => IDC_SIZEALL,
        e if e == EDGE_LEFT || e == EDGE_RIGHT => IDC_SIZEWE,
        e if e == EDGE_TOP || e == EDGE_BOTTOM => IDC_SIZENS,
        e if e == (EDGE_LEFT | EDGE_TOP) || e == (EDGE_RIGHT | EDGE_BOTTOM) => IDC_SIZENWSE,
        _ => IDC_SIZENESW,
    };
    unsafe {
        if let Ok(cur) = LoadCursorW(None, id) {
            let _ = SetCursor(cur);
        }
    }
}

fn decode_lparam_xy(lparam: LPARAM) -> (f32, f32) {
    let x = (lparam.0 & 0xFFFF) as i16 as f32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
    (x, y)
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowContext;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let ctx = &mut *ptr;

    match msg {
        WM_SETCURSOR => {
            if ctx.mode == OverlayState::Editing {
                let mut pt = POINT::default();
                if GetCursorPos(&mut pt).is_ok() {
                    let lx = (pt.x - ctx.plan.window_rect.x) as f32;
                    let ly = (pt.y - ctx.plan.window_rect.y) as f32;
                    let shift = (GetKeyState(i32::from(VK_SHIFT.0)) as u16 & 0x8000) != 0;
                    if shift {
                        if let Ok(cur) = LoadCursorW(None, IDC_ARROW) {
                            let _ = SetCursor(cur);
                        }
                    } else {
                        let edges = hit_test_edges(
                            ctx.plan.window_rect.width as f32,
                            ctx.plan.window_rect.height as f32,
                            lx,
                            ly,
                        );
                        cursor_for_edges(edges);
                    }
                    return LRESULT(1);
                }
            } else if let Ok(cur) = LoadCursorW(None, IDC_ARROW) {
                let _ = SetCursor(cur);
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            let (lx, ly) = decode_lparam_xy(lparam);
            ctx.last_local = (lx, ly);

            if ctx.mode == OverlayState::Editing {
                let shift = (GetKeyState(i32::from(VK_SHIFT.0)) as u16 & 0x8000) != 0;
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                if shift {
                    if let Some(tile_idx) = ctx
                        .plan
                        .tiles
                        .iter()
                        .position(|t| t.dest_rect.contains_point(lx, ly))
                    {
                        ctx.drag = Some(DragKind::Crop {
                            tile_idx,
                            start_local: (lx, ly),
                            curr_local: (lx, ly),
                        });
                        let _ = SetCapture(hwnd);
                        ctx.needs_redraw = true;
                        return LRESULT(0);
                    }
                }
                let edges = hit_test_edges(
                    ctx.plan.window_rect.width as f32,
                    ctx.plan.window_rect.height as f32,
                    lx,
                    ly,
                );
                if edges != 0 {
                    ctx.drag = Some(DragKind::Resize {
                        edges,
                        start_cursor: (pt.x, pt.y),
                        orig_rect: ctx.plan.window_rect,
                    });
                } else {
                    ctx.drag = Some(DragKind::Move {
                        start_cursor: (pt.x, pt.y),
                        orig_rect: ctx.plan.window_rect,
                    });
                }
                let _ = SetCapture(hwnd);
                return LRESULT(0);
            }

            if let Some((_, (dx, dy))) = hit_test_tile(&ctx.plan, lx, ly) {
                ctx.actions
                    .borrow_mut()
                    .push(OverlayAction::TeleportCursor { x: dx, y: dy });
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            if ctx.mode == OverlayState::Editing {
                let (lx, ly) = decode_lparam_xy(lparam);
                if let Some(tile) = ctx
                    .plan
                    .tiles
                    .iter()
                    .find(|t| t.dest_rect.contains_point(lx, ly))
                {
                    ctx.actions
                        .borrow_mut()
                        .push(OverlayAction::ResetMonitorCrop {
                            monitor_id: tile.source_monitor.clone(),
                        });
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (lx, ly) = decode_lparam_xy(lparam);
            ctx.last_local = (lx, ly);
            if let Some(drag) = ctx.drag.clone() {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                match drag {
                    DragKind::Move {
                        start_cursor,
                        orig_rect,
                    } => {
                        let dx = pt.x - start_cursor.0;
                        let dy = pt.y - start_cursor.1;
                        let moved = ctx.plan.host_bounds.clamp_child(
                            PhysicalRect::new(
                                orig_rect.x + dx,
                                orig_rect.y + dy,
                                orig_rect.width,
                                orig_rect.height,
                            ),
                            MIN_OVERLAY_WIDTH,
                            MIN_OVERLAY_HEIGHT,
                        );
                        if moved != ctx.plan.window_rect {
                            ctx.plan.window_rect = moved;
                            let _ = SetWindowPos(
                                hwnd,
                                None,
                                moved.x,
                                moved.y,
                                moved.width as i32,
                                moved.height as i32,
                                SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                            let norm = window_rect_to_normalized(ctx.plan.host_work_area, moved);
                            ctx.actions
                                .borrow_mut()
                                .push(OverlayAction::PreviewWindowRect {
                                    host_monitor: ctx.plan.host_monitor.clone(),
                                    norm_rect: norm,
                                    opacity: ctx.plan.opacity,
                                });
                            ctx.needs_redraw = true;
                        }
                    }
                    DragKind::Resize {
                        edges,
                        start_cursor,
                        orig_rect,
                    } => {
                        let dx = pt.x - start_cursor.0;
                        let dy = pt.y - start_cursor.1;
                        let mut x0 = orig_rect.x;
                        let mut y0 = orig_rect.y;
                        let mut x1 = orig_rect.right();
                        let mut y1 = orig_rect.bottom();
                        if (edges & EDGE_LEFT) != 0 {
                            x0 = (x0 + dx).min(x1 - MIN_OVERLAY_WIDTH as i32);
                        }
                        if (edges & EDGE_RIGHT) != 0 {
                            x1 = (x1 + dx).max(x0 + MIN_OVERLAY_WIDTH as i32);
                        }
                        if (edges & EDGE_TOP) != 0 {
                            y0 = (y0 + dy).min(y1 - MIN_OVERLAY_HEIGHT as i32);
                        }
                        if (edges & EDGE_BOTTOM) != 0 {
                            y1 = (y1 + dy).max(y0 + MIN_OVERLAY_HEIGHT as i32);
                        }
                        let resized = ctx.plan.host_bounds.clamp_child(
                            PhysicalRect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32),
                            MIN_OVERLAY_WIDTH,
                            MIN_OVERLAY_HEIGHT,
                        );
                        if resized != ctx.plan.window_rect {
                            ctx.plan.window_rect = resized;
                            let _ = SetWindowPos(
                                hwnd,
                                None,
                                resized.x,
                                resized.y,
                                resized.width as i32,
                                resized.height as i32,
                                SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                            ctx.needs_resize = true;
                            ctx.needs_redraw = true;
                            let norm = window_rect_to_normalized(ctx.plan.host_work_area, resized);
                            ctx.actions
                                .borrow_mut()
                                .push(OverlayAction::PreviewWindowRect {
                                    host_monitor: ctx.plan.host_monitor.clone(),
                                    norm_rect: norm,
                                    opacity: ctx.plan.opacity,
                                });
                        }
                    }
                    DragKind::Crop {
                        tile_idx,
                        start_local,
                        ..
                    } => {
                        ctx.drag = Some(DragKind::Crop {
                            tile_idx,
                            start_local,
                            curr_local: (lx, ly),
                        });
                        ctx.needs_redraw = true;
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Some(drag) = ctx.drag.take() {
                let _ = ReleaseCapture();
                if let DragKind::Crop {
                    tile_idx,
                    start_local,
                    curr_local,
                } = drag
                {
                    if let Some(tile) = ctx.plan.tiles.get(tile_idx) {
                        if (curr_local.0 - start_local.0).abs() >= 8.0
                            && (curr_local.1 - start_local.1).abs() >= 8.0
                        {
                            let crop = local_drag_to_monitor_crop(
                                tile,
                                start_local.0,
                                start_local.1,
                                curr_local.0,
                                curr_local.1,
                            );
                            ctx.actions.borrow_mut().push(OverlayAction::SetMonitorCrop {
                                monitor_id: tile.source_monitor.clone(),
                                crop,
                            });
                        }
                    }
                    ctx.needs_redraw = true;
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            if ctx.mode == OverlayState::Editing {
                let delta = ((wparam.0 >> 16) as u16 as i16) as f32 / 120.0;
                ctx.plan.opacity = (ctx.plan.opacity + delta * 0.05).clamp(0.25, 1.0);
                let norm = window_rect_to_normalized(ctx.plan.host_work_area, ctx.plan.window_rect);
                ctx.actions
                    .borrow_mut()
                    .push(OverlayAction::PreviewWindowRect {
                        host_monitor: ctx.plan.host_monitor.clone(),
                        norm_rect: norm,
                        opacity: ctx.plan.opacity,
                    });
                ctx.needs_redraw = true;
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let Ok(menu) = CreatePopupMenu() else {
                return LRESULT(0);
            };
            let edit_w = to_wide_null("编辑位置与显示区域 (F2)");
            let pin_w = to_wide_null("常驻置顶 (F3)");
            let reset_w = to_wide_null("重置当前布局自定义");
            let hide_w = to_wide_null("隐藏预览 (Esc)");

            let _ = AppendMenuW(menu, MF_STRING, CTX_EDIT as usize, PCWSTR(edit_w.as_ptr()));
            let _ = AppendMenuW(
                menu,
                MF_STRING
                    | if ctx.mode == OverlayState::Pinned {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    },
                CTX_PIN as usize,
                PCWSTR(pin_w.as_ptr()),
            );
            let _ = AppendMenuW(menu, MF_STRING, CTX_RESET as usize, PCWSTR(reset_w.as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, CTX_HIDE as usize, PCWSTR(hide_w.as_ptr()));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);
            let sel = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_LEFTALIGN,
                pt.x,
                pt.y,
                0,
                hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            match sel.0 as u32 {
                CTX_EDIT => ctx.actions.borrow_mut().push(OverlayAction::EnterEditMode),
                CTX_PIN => ctx.actions.borrow_mut().push(OverlayAction::TogglePin),
                CTX_RESET => ctx.actions.borrow_mut().push(OverlayAction::ResetTopology),
                CTX_HIDE => ctx.actions.borrow_mut().push(OverlayAction::Hide),
                _ => {}
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            if ctx.mode == OverlayState::Editing {
                if vk == u32::from(VK_RETURN.0) {
                    ctx.actions.borrow_mut().push(OverlayAction::CommitEdit);
                } else if vk == u32::from(VK_ESCAPE.0) {
                    ctx.actions.borrow_mut().push(OverlayAction::CancelEdit);
                } else if vk == u32::from(b'S') {
                    let norm =
                        window_rect_to_normalized(ctx.plan.host_work_area, ctx.plan.window_rect);
                    ctx.actions
                        .borrow_mut()
                        .push(OverlayAction::SyncWindowRectAll {
                            host_monitor: ctx.plan.host_monitor.clone(),
                            norm_rect: norm,
                            opacity: ctx.plan.opacity,
                        });
                } else if vk == u32::from(b'R') {
                    let (lx, ly) = ctx.last_local;
                    if let Some(tile) = ctx
                        .plan
                        .tiles
                        .iter()
                        .find(|t| t.dest_rect.contains_point(lx, ly))
                    {
                        ctx.actions
                            .borrow_mut()
                            .push(OverlayAction::ResetMonitorCrop {
                                monitor_id: tile.source_monitor.clone(),
                            });
                    }
                }
            } else if vk == u32::from(VK_ESCAPE.0) {
                ctx.actions.borrow_mut().push(OverlayAction::Hide);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

impl OverlayWindow {
    pub fn create(
        d3d_device: &ID3D11Device,
        dxgi_factory: &IDXGIFactory2,
        dcomp_device: &IDCompositionDevice,
        plan: ComputedOverlayPlan,
        mode: OverlayState,
        actions: Rc<RefCell<Vec<OverlayAction>>>,
    ) -> Result<Self, String> {
        let class_name = ensure_window_class();
        let title = to_wide_null("FastView Overlay");

        let mut ex_style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP;
        if mode != OverlayState::Editing {
            ex_style |= WS_EX_NOACTIVATE;
            if plan.click_through {
                ex_style |= WS_EX_TRANSPARENT;
            }
        }

        let r = plan.window_rect;
        let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_POPUP,
                r.x,
                r.y,
                r.width as i32,
                r.height as i32,
                None,
                None,
                hinst,
                None,
            )
            .map_err(|e| format!("CreateWindowExW failed: {e}"))?
        };

        // Exclude this overlay window from Desktop Duplication & WGC to prevent mirror recursion.
        let exclude_ok = unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_ok() };

        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: r.width.max(1),
            Height: r.height.max(1),
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };

        let swap_chain = unsafe {
            dxgi_factory
                .CreateSwapChainForComposition(d3d_device, &desc, None)
                .map_err(|e| {
                    let _ = DestroyWindow(hwnd);
                    format!("CreateSwapChainForComposition failed: {e}")
                })?
        };

        let target = unsafe {
            dcomp_device.CreateTargetForHwnd(hwnd, true).map_err(|e| {
                let _ = DestroyWindow(hwnd);
                format!("CreateTargetForHwnd failed: {e}")
            })?
        };
        let visual = unsafe {
            dcomp_device.CreateVisual().map_err(|e| {
                let _ = DestroyWindow(hwnd);
                format!("CreateVisual failed: {e}")
            })?
        };
        unsafe {
            visual
                .SetContent(&swap_chain)
                .map_err(|e| format!("visual.SetContent failed: {e}"))?;
            target
                .SetRoot(&visual)
                .map_err(|e| format!("target.SetRoot failed: {e}"))?;
        }

        let rtv = create_rtv(d3d_device, &swap_chain)?;
        let mut ctx = Box::new(WindowContext {
            click_through: plan.click_through,
            plan,
            mode,
            drag: None,
            last_local: (0.0, 0.0),
            actions,
            needs_resize: false,
            needs_redraw: true,
        });

        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&mut *ctx as *mut WindowContext) as isize);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            if mode == OverlayState::Editing {
                let _ = SetForegroundWindow(hwnd);
            }
        }

        Ok(Self {
            hwnd,
            exclude_from_capture_ok: exclude_ok,
            swap_chain,
            rtv: Some(rtv),
            swap_size: (r.width.max(1), r.height.max(1)),
            _target: target,
            _visual: visual,
            ctx,
            tile_badges: Vec::new(),
            mode_badge: None,
        })
    }

    pub fn set_tiles_and_opacity(&mut self, plan: &ComputedOverlayPlan) {
        self.ctx.plan.tiles = plan.tiles.clone();
        self.ctx.plan.opacity = plan.opacity;
        self.ctx.needs_redraw = true;
    }

    pub fn plan(&self) -> &ComputedOverlayPlan {
        &self.ctx.plan
    }

    pub fn swap_chain(&self) -> &IDXGISwapChain1 {
        &self.swap_chain
    }

    pub fn rtv(&self) -> Option<&ID3D11RenderTargetView> {
        self.rtv.as_ref()
    }

    pub fn take_needs_redraw(&mut self) -> bool {
        let v = self.ctx.needs_redraw;
        self.ctx.needs_redraw = false;
        v
    }

    pub fn active_crop_drag(&self) -> Option<CropDragVisual> {
        if let Some(DragKind::Crop {
            tile_idx,
            start_local,
            curr_local,
        }) = self.ctx.drag
        {
            if let Some(tile) = self.ctx.plan.tiles.get(tile_idx) {
                let x0 = start_local
                    .0
                    .min(curr_local.0)
                    .clamp(tile.dest_rect.x, tile.dest_rect.right());
                let y0 = start_local
                    .1
                    .min(curr_local.1)
                    .clamp(tile.dest_rect.y, tile.dest_rect.bottom());
                let x1 = start_local
                    .0
                    .max(curr_local.0)
                    .clamp(tile.dest_rect.x, tile.dest_rect.right());
                let y1 = start_local
                    .1
                    .max(curr_local.1)
                    .clamp(tile.dest_rect.y, tile.dest_rect.bottom());
                return Some(CropDragVisual {
                    rect: RectF32 {
                        x: x0,
                        y: y0,
                        width: (x1 - x0).max(1.0),
                        height: (y1 - y0).max(1.0),
                    },
                });
            }
        }
        None
    }

    pub fn sync_plan(
        &mut self,
        d3d_device: &ID3D11Device,
        plan: ComputedOverlayPlan,
        mode: OverlayState,
    ) -> Result<(), String> {
        let r = plan.window_rect;
        let old_rect = self.ctx.plan.window_rect;
        let mode_changed = self.ctx.mode != mode;
        let click_changed = self.ctx.click_through != plan.click_through;

        self.ctx.plan = plan;
        self.ctx.mode = mode;
        self.ctx.click_through = self.ctx.plan.click_through;

        if mode_changed || click_changed {
            let mut ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP;
            if mode != OverlayState::Editing {
                ex |= WS_EX_NOACTIVATE;
                if self.ctx.click_through {
                    ex |= WS_EX_TRANSPARENT;
                }
            }
            unsafe {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex.0 as isize);
                if mode == OverlayState::Editing {
                    let _ = SetForegroundWindow(self.hwnd);
                }
            }
        }

        if r != old_rect {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    r.x,
                    r.y,
                    r.width as i32,
                    r.height as i32,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }

        if self.swap_size != (r.width.max(1), r.height.max(1)) || self.ctx.needs_resize {
            self.resize_swapchain(d3d_device, r.width.max(1), r.height.max(1))?;
            self.ctx.needs_resize = false;
        }
        self.ctx.needs_redraw = true;
        Ok(())
    }

    pub fn ensure_swapchain_size(&mut self, d3d_device: &ID3D11Device) -> Result<(), String> {
        let r = self.ctx.plan.window_rect;
        let target_size = (r.width.max(1), r.height.max(1));
        if self.swap_size != target_size || self.ctx.needs_resize {
            self.resize_swapchain(d3d_device, target_size.0, target_size.1)?;
            self.ctx.needs_resize = false;
        }
        Ok(())
    }

    fn resize_swapchain(
        &mut self,
        d3d_device: &ID3D11Device,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        // Must drop RTV before ResizeBuffers or DXGI fails with DXGI_ERROR_INVALID_CALL.
        self.rtv = None;
        unsafe {
            self.swap_chain
                .ResizeBuffers(
                    2,
                    width,
                    height,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )
                .map_err(|e| format!("ResizeBuffers failed: {e}"))?;
        }
        self.rtv = Some(create_rtv(d3d_device, &self.swap_chain)?);
        self.swap_size = (width, height);
        Ok(())
    }
}

impl Drop for OverlayWindow {
    fn drop(&mut self) {
        self.rtv = None;
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn create_rtv(
    device: &ID3D11Device,
    swap_chain: &IDXGISwapChain1,
) -> Result<ID3D11RenderTargetView, String> {
    unsafe {
        let back_buf: ID3D11Texture2D = swap_chain
            .GetBuffer(0)
            .map_err(|e| format!("swap_chain.GetBuffer failed: {e}"))?;
        let mut rtv: Option<ID3D11RenderTargetView> = None;
        device
            .CreateRenderTargetView(&back_buf, None, Some(&mut rtv))
            .map_err(|e| format!("CreateRenderTargetView failed: {e}"))?;
        rtv.ok_or_else(|| "CreateRenderTargetView returned null".into())
    }
}
