use crate::config::{Anchor, AppConfig, PlacementUnit, SourceRegionConfig, WindowPlacement};
use crate::model::{
    compute_topology_id, MonitorId, MonitorInfo, NormalizedRect, PhysicalRect, RectF32, Rotation,
};

pub const MIN_OVERLAY_WIDTH: u32 = 160;
pub const MIN_OVERLAY_HEIGHT: u32 = 100;

#[derive(Debug, Clone)]
pub struct ComputedTile {
    pub source_monitor: MonitorId,
    pub source_device_name: String,
    pub source_bounds: PhysicalRect,
    pub dest_rect: RectF32,
    pub src_uv: NormalizedRect,
    pub rotation: Rotation,
    pub is_host_monitor: bool,
    pub is_hdr: bool,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct ComputedOverlayPlan {
    pub host_monitor: MonitorId,
    pub host_bounds: PhysicalRect,
    pub host_work_area: PhysicalRect,
    pub window_rect: PhysicalRect,
    pub opacity: f32,
    pub click_through: bool,
    pub tiles: Vec<ComputedTile>,
}

/// Computes overlay window geometries and inner screen-tile layouts for all enabled monitors.
pub fn compute_overlay_plans(
    monitors: &[MonitorInfo],
    config: &AppConfig,
) -> Vec<ComputedOverlayPlan> {
    if monitors.is_empty() {
        return Vec::new();
    }

    let topo_id = compute_topology_id(monitors);
    let source = config.resolve_source_region(&topo_id);

    let mut plans = Vec::with_capacity(monitors.len());
    for (host_idx, host) in monitors.iter().enumerate() {
        let placement = config.resolve_window_placement(&topo_id, &host.id);
        if !placement.enabled {
            continue;
        }

        let window_rect = resolve_window_rect(host, &placement);
        let tiles = compute_tiles_for_host(
            monitors,
            host_idx,
            window_rect,
            &source,
            config.style.padding_px,
            config.style.tile_gap_px,
        );

        plans.push(ComputedOverlayPlan {
            host_monitor: host.id.clone(),
            host_bounds: host.bounds,
            host_work_area: host.work_area,
            window_rect,
            opacity: placement.opacity.clamp(0.2, 1.0),
            click_through: placement.click_through,
            tiles,
        });
    }

    plans
}

/// Converts a concrete physical overlay window rect into normalized coordinates relative to host work area.
pub fn window_rect_to_normalized(
    host_work_area: PhysicalRect,
    window_rect: PhysicalRect,
) -> NormalizedRect {
    let wa_w = host_work_area.width.max(1) as f32;
    let wa_h = host_work_area.height.max(1) as f32;
    NormalizedRect::new(
        (window_rect.x - host_work_area.x) as f32 / wa_w,
        (window_rect.y - host_work_area.y) as f32 / wa_h,
        window_rect.width as f32 / wa_w,
        window_rect.height as f32 / wa_h,
    )
    .clamped()
}

/// Computes the physical window rect on `host` according to `placement` and clamps it inside `host.bounds`.
pub fn resolve_window_rect(host: &MonitorInfo, placement: &WindowPlacement) -> PhysicalRect {
    let wa = host.work_area;
    let wa_w = wa.width.max(1) as f32;
    let wa_h = wa.height.max(1) as f32;

    let (raw_x, raw_y, raw_w, raw_h) = match &placement.rect {
        PlacementUnit::Normalized {
            x,
            y,
            width,
            height,
        } => {
            let w = (width.clamp(0.05, 1.0) * wa_w).round().max(1.0) as u32;
            let h = (height.clamp(0.05, 1.0) * wa_h).round().max(1.0) as u32;
            let px = wa.x + (x.clamp(0.0, 1.0) * wa_w).round() as i32;
            let py = wa.y + (y.clamp(0.0, 1.0) * wa_h).round() as i32;
            (px, py, w, h)
        }
        PlacementUnit::Physical {
            x,
            y,
            width,
            height,
        } => (
            wa.x.saturating_add(*x),
            wa.y.saturating_add(*y),
            (*width).max(1),
            (*height).max(1),
        ),
    };

    let w = raw_w.clamp(MIN_OVERLAY_WIDTH.min(host.bounds.width), host.bounds.width.max(1));
    let h = raw_h.clamp(
        MIN_OVERLAY_HEIGHT.min(host.bounds.height),
        host.bounds.height.max(1),
    );
    let m = placement.margin_px as i32;

    let (x, y) = match placement.anchor {
        Anchor::Custom => (raw_x, raw_y),
        Anchor::TopLeft => (wa.x + m, wa.y + m),
        Anchor::TopCenter => (wa.x + (wa.width as i32 - w as i32) / 2, wa.y + m),
        Anchor::TopRight => (wa.right() - w as i32 - m, wa.y + m),
        Anchor::CenterLeft => (wa.x + m, wa.y + (wa.height as i32 - h as i32) / 2),
        Anchor::Center => (
            wa.x + (wa.width as i32 - w as i32) / 2,
            wa.y + (wa.height as i32 - h as i32) / 2,
        ),
        Anchor::CenterRight => (
            wa.right() - w as i32 - m,
            wa.y + (wa.height as i32 - h as i32) / 2,
        ),
        Anchor::BottomLeft => (wa.x + m, wa.bottom() - h as i32 - m),
        Anchor::BottomCenter => (
            wa.x + (wa.width as i32 - w as i32) / 2,
            wa.bottom() - h as i32 - m,
        ),
        Anchor::BottomRight => (wa.right() - w as i32 - m, wa.bottom() - h as i32 - m),
    };

    host.bounds
        .clamp_child(PhysicalRect::new(x, y, w, h), MIN_OVERLAY_WIDTH, MIN_OVERLAY_HEIGHT)
}

struct PreparedSource {
    index: usize,
    clipped_phys: PhysicalRect,
    uv: NormalizedRect,
}

fn compute_tiles_for_host(
    monitors: &[MonitorInfo],
    host_idx: usize,
    window_rect: PhysicalRect,
    source: &SourceRegionConfig,
    padding_px: f32,
    tile_gap_px: f32,
) -> Vec<ComputedTile> {
    let host_id = &monitors[host_idx].id;

    // 1. Gather effective visible monitor rects (apply exclusion + taskbar + per-monitor ROI crop).
    let mut prepared: Vec<PreparedSource> = Vec::new();
    for (idx, m) in monitors.iter().enumerate() {
        if source.exclude_self_monitor && &m.id == host_id {
            continue;
        }
        if source.excluded_monitors.iter().any(|id| id == &m.id.0) {
            continue;
        }

        let base_rect = if source.exclude_taskbar {
            m.bounds.intersect(&m.work_area).unwrap_or(m.bounds)
        } else {
            m.bounds
        };

        let crop = source
            .per_monitor_crop
            .get(&m.id.0)
            .copied()
            .unwrap_or(NormalizedRect::FULL)
            .clamped();

        // Physical region corresponding to base_rect * crop.
        let cx = base_rect.x + (base_rect.width as f32 * crop.x).round() as i32;
        let cy = base_rect.y + (base_rect.height as f32 * crop.y).round() as i32;
        let cw = (base_rect.width as f32 * crop.width).round().max(1.0) as u32;
        let ch = (base_rect.height as f32 * crop.height).round().max(1.0) as u32;
        let cropped_phys = match PhysicalRect::new(cx, cy, cw, ch).intersect(&m.bounds) {
            Some(r) => r,
            None => continue,
        };

        let uv = rect_to_uv(m.bounds, cropped_phys);
        prepared.push(PreparedSource {
            index: idx,
            clipped_phys: cropped_phys,
            uv,
        });
    }

    if prepared.is_empty() {
        return Vec::new();
    }

    // 2. Compute total virtual desktop bounding box across full monitor bounds (preserves true layout proportions).
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    for p in &prepared {
        let b = monitors[p.index].bounds;
        min_x = min_x.min(b.x);
        min_y = min_y.min(b.y);
        max_x = max_x.max(b.right());
        max_y = max_y.max(b.bottom());
    }

    let full_w = (max_x - min_x).max(1) as f32;
    let full_h = (max_y - min_y).max(1) as f32;

    // 3. Apply virtual_desktop_viewport filter/zoom.
    let vp = source.virtual_desktop_viewport.clamped();
    let vp_x = min_x + (full_w * vp.x).round() as i32;
    let vp_y = min_y + (full_h * vp.y).round() as i32;
    let vp_w = (full_w * vp.width).round().max(1.0) as u32;
    let vp_h = (full_h * vp.height).round().max(1.0) as u32;
    let viewport_rect = PhysicalRect::new(vp_x, vp_y, vp_w, vp_h);

    let mut clipped: Vec<PreparedSource> = Vec::new();
    for p in prepared {
        if let Some(inter) = p.clipped_phys.intersect(&viewport_rect) {
            let m = &monitors[p.index];
            let uv = rect_to_uv(m.bounds, inter);
            clipped.push(PreparedSource {
                index: p.index,
                clipped_phys: inter,
                uv,
            });
        }
    }

    if clipped.is_empty() {
        return Vec::new();
    }

    // 4. Fit viewport rect into padded window canvas preserving aspect ratio.
    let pad = padding_px.max(0.0).min((window_rect.width.min(window_rect.height) as f32) * 0.25);
    let inner_w = (window_rect.width as f32 - pad * 2.0).max(1.0);
    let inner_h = (window_rect.height as f32 - pad * 2.0).max(1.0);

    let scale = (inner_w / vp_w as f32).min(inner_h / vp_h as f32);
    let content_w = vp_w as f32 * scale;
    let content_h = vp_h as f32 * scale;
    let origin_x = pad + (inner_w - content_w) * 0.5;
    let origin_y = pad + (inner_h - content_h) * 0.5;

    let mut tiles = Vec::with_capacity(clipped.len());
    for p in clipped {
        let m = &monitors[p.index];
        // Map the monitor's full cropped physical rect relative to the viewport origin.
        let tx = origin_x + (p.clipped_phys.x - viewport_rect.x) as f32 * scale;
        let ty = origin_y + (p.clipped_phys.y - viewport_rect.y) as f32 * scale;
        let tw = p.clipped_phys.width as f32 * scale;
        let th = p.clipped_phys.height as f32 * scale;

        // Inset each tile by half of tile_gap_px to create crisp visual separation while preserving layout center.
        let half_gap = (tile_gap_px * 0.5).max(0.0).min(tw.min(th) * 0.18);
        let dest_rect = RectF32 {
            x: tx + half_gap,
            y: ty + half_gap,
            width: (tw - half_gap * 2.0).max(1.0),
            height: (th - half_gap * 2.0).max(1.0),
        };

        let label = format!("{}  {}×{}", p.index + 1, m.bounds.width, m.bounds.height);
        tiles.push(ComputedTile {
            source_monitor: m.id.clone(),
            source_device_name: m.device_name.clone(),
            source_bounds: m.bounds,
            dest_rect,
            src_uv: p.uv,
            rotation: m.rotation,
            is_host_monitor: p.index == host_idx,
            is_hdr: m.is_hdr,
            label,
        });
    }

    tiles
}

fn rect_to_uv(bounds: PhysicalRect, sub: PhysicalRect) -> NormalizedRect {
    let bw = bounds.width.max(1) as f32;
    let bh = bounds.height.max(1) as f32;
    NormalizedRect {
        x: ((sub.x - bounds.x) as f32 / bw).clamp(0.0, 1.0),
        y: ((sub.y - bounds.y) as f32 / bh).clamp(0.0, 1.0),
        width: (sub.width as f32 / bw).clamp(0.0, 1.0),
        height: (sub.height as f32 / bh).clamp(0.0, 1.0),
    }
}

/// Hit-tests a local window coordinate against all tiles and maps it to the exact desktop physical coordinate.
pub fn hit_test_tile<'a>(
    plan: &'a ComputedOverlayPlan,
    local_x: f32,
    local_y: f32,
) -> Option<(&'a ComputedTile, (i32, i32))> {
    for tile in &plan.tiles {
        if tile.dest_rect.contains_point(local_x, local_y) {
            let rx = ((local_x - tile.dest_rect.x) / tile.dest_rect.width.max(1.0)).clamp(0.0, 1.0);
            let ry =
                ((local_y - tile.dest_rect.y) / tile.dest_rect.height.max(1.0)).clamp(0.0, 1.0);
            let u = (tile.src_uv.x + rx * tile.src_uv.width).clamp(0.0, 1.0);
            let v = (tile.src_uv.y + ry * tile.src_uv.height).clamp(0.0, 1.0);
            let px = tile.source_bounds.x
                + (u * (tile.source_bounds.width.saturating_sub(1)) as f32).round() as i32;
            let py = tile.source_bounds.y
                + (v * (tile.source_bounds.height.saturating_sub(1)) as f32).round() as i32;
            return Some((tile, (px, py)));
        }
    }
    None
}

/// Maps a desktop physical cursor coordinate onto the corresponding local position inside `plan`.
pub fn map_cursor_to_plan(
    plan: &ComputedOverlayPlan,
    cursor_x: i32,
    cursor_y: i32,
) -> Option<(f32, f32)> {
    for tile in &plan.tiles {
        if tile.source_bounds.contains_point(cursor_x, cursor_y) {
            let bw = tile.source_bounds.width.max(1) as f32;
            let bh = tile.source_bounds.height.max(1) as f32;
            let u = (cursor_x - tile.source_bounds.x) as f32 / bw;
            let v = (cursor_y - tile.source_bounds.y) as f32 / bh;
            if u < tile.src_uv.x
                || u > tile.src_uv.x + tile.src_uv.width
                || v < tile.src_uv.y
                || v > tile.src_uv.y + tile.src_uv.height
            {
                return None;
            }
            let rx = (u - tile.src_uv.x) / tile.src_uv.width.max(1e-5);
            let ry = (v - tile.src_uv.y) / tile.src_uv.height.max(1e-5);
            return Some((
                tile.dest_rect.x + rx * tile.dest_rect.width,
                tile.dest_rect.y + ry * tile.dest_rect.height,
            ));
        }
    }
    None
}

/// Maps a local drag rectangle inside a tile into an updated per-monitor ROI crop in source monitor coordinates.
pub fn local_drag_to_monitor_crop(
    tile: &ComputedTile,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
) -> NormalizedRect {
    let lx0 = x0.min(x1).clamp(tile.dest_rect.x, tile.dest_rect.right());
    let ly0 = y0.min(y1).clamp(tile.dest_rect.y, tile.dest_rect.bottom());
    let lx1 = x0.max(x1).clamp(tile.dest_rect.x, tile.dest_rect.right());
    let ly1 = y0.max(y1).clamp(tile.dest_rect.y, tile.dest_rect.bottom());

    let rx0 = (lx0 - tile.dest_rect.x) / tile.dest_rect.width.max(1.0);
    let ry0 = (ly0 - tile.dest_rect.y) / tile.dest_rect.height.max(1.0);
    let rx1 = (lx1 - tile.dest_rect.x) / tile.dest_rect.width.max(1.0);
    let ry1 = (ly1 - tile.dest_rect.y) / tile.dest_rect.height.max(1.0);

    NormalizedRect::new(
        tile.src_uv.x + rx0 * tile.src_uv.width,
        tile.src_uv.y + ry0 * tile.src_uv.height,
        (rx1 - rx0) * tile.src_uv.width,
        (ry1 - ry0) * tile.src_uv.height,
    )
    .clamped()
}
