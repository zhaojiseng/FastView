use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct MonitorId(pub String);

impl fmt::Display for MonitorId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TopologyId(pub String);

impl fmt::Display for TopologyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Deterministic 64-bit FNV-1a hash helper (stable across runs and Rust versions).
pub struct Fnv1a64(u64);

impl Fnv1a64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    pub fn new() -> Self {
        Self(Self::OFFSET_BASIS)
    }

    pub fn update_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }

    pub fn update_str(&mut self, s: &str) {
        self.update_bytes(s.as_bytes());
        self.update_bytes(&[0xff]);
    }

    pub fn update_i32(&mut self, v: i32) {
        self.update_bytes(&v.to_le_bytes());
    }

    pub fn update_u32(&mut self, v: u32) {
        self.update_bytes(&v.to_le_bytes());
    }

    pub fn update_u8(&mut self, v: u8) {
        self.update_bytes(&[v]);
    }

    pub fn finish(&self) -> u64 {
        self.0
    }
}

impl Default for Fnv1a64 {
    fn default() -> Self {
        Self::new()
    }
}

/// Generates a stable monitor identifier from a device path or fallback name.
pub fn stable_monitor_id(seed: &str) -> MonitorId {
    let mut h = Fnv1a64::new();
    h.update_str(&seed.to_ascii_lowercase());
    MonitorId(format!("mon_{:016x}", h.finish()))
}

/// Computes a stable topology fingerprint over sorted `(id, bounds, rotation)`.
pub fn compute_topology_id(monitors: &[MonitorInfo]) -> TopologyId {
    let mut items: Vec<_> = monitors
        .iter()
        .map(|m| (&m.id.0, m.bounds, m.rotation as u8))
        .collect();
    items.sort_by(|a, b| a.0.cmp(b.0).then(a.1.x.cmp(&b.1.x)).then(a.1.y.cmp(&b.1.y)));

    let mut h = Fnv1a64::new();
    h.update_u32(items.len() as u32);
    for (id, bounds, rot) in items {
        h.update_str(id);
        h.update_i32(bounds.x);
        h.update_i32(bounds.y);
        h.update_u32(bounds.width);
        h.update_u32(bounds.height);
        h.update_u8(rot);
    }
    TopologyId(format!("topo_{:016x}", h.finish()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl PhysicalRect {
    pub fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(&self) -> i32 {
        self.x.saturating_add(self.width as i32)
    }

    pub fn bottom(&self) -> i32 {
        self.y.saturating_add(self.height as i32)
    }

    pub fn contains_point(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    /// Clamps a child rectangle to stay fully within `self` with minimum dimensions.
    pub fn clamp_child(&self, child: PhysicalRect, min_w: u32, min_h: u32) -> PhysicalRect {
        let max_w = self.width.max(1);
        let max_h = self.height.max(1);
        let eff_min_w = min_w.min(max_w);
        let eff_min_h = min_h.min(max_h);

        let w = child.width.clamp(eff_min_w, max_w);
        let h = child.height.clamp(eff_min_h, max_h);

        let max_x = self.right().saturating_sub(w as i32);
        let max_y = self.bottom().saturating_sub(h as i32);
        let x = child.x.clamp(self.x, max_x.max(self.x));
        let y = child.y.clamp(self.y, max_y.max(self.y));

        PhysicalRect {
            x,
            y,
            width: w,
            height: h,
        }
    }

    /// Intersects two rectangles, returning `None` if disjoint or zero-area.
    pub fn intersect(&self, other: &PhysicalRect) -> Option<PhysicalRect> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        if x1 > x0 && y1 > y0 {
            Some(PhysicalRect {
                x: x0,
                y: y0,
                width: (x1 - x0) as u32,
                height: (y1 - y0) as u32,
            })
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RectF32 {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl RectF32 {
    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    pub fn contains_point(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
    }
}

/// Normalized rectangle in `[0.0, 1.0]`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormalizedRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl NormalizedRect {
    pub const FULL: NormalizedRect = NormalizedRect {
        x: 0.0,
        y: 0.0,
        width: 1.0,
        height: 1.0,
    };

    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn is_valid(&self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width > 0.0
            && self.height > 0.0
    }

    pub fn clamped(&self) -> Self {
        let min_size = 0.02_f32;
        if !self.x.is_finite()
            || !self.y.is_finite()
            || !self.width.is_finite()
            || !self.height.is_finite()
        {
            return Self::FULL;
        }
        let w = self.width.clamp(min_size, 1.0);
        let h = self.height.clamp(min_size, 1.0);
        let x = self.x.clamp(0.0, 1.0 - w);
        let y = self.y.clamp(0.0, 1.0 - h);
        Self {
            x,
            y,
            width: w,
            height: h,
        }
    }

    pub fn is_full(&self) -> bool {
        (self.x).abs() < 1e-4
            && (self.y).abs() < 1e-4
            && (self.width - 1.0).abs() < 1e-4
            && (self.height - 1.0).abs() < 1e-4
    }
}

impl Default for NormalizedRect {
    fn default() -> Self {
        Self::FULL
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[repr(u8)]
pub enum Rotation {
    #[default]
    Deg0 = 0,
    Deg90 = 1,
    Deg180 = 2,
    Deg270 = 3,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub id: MonitorId,
    pub friendly_name: String,
    pub device_name: String,
    pub adapter_luid: u64,
    pub output_index: u32,
    pub bounds: PhysicalRect,
    pub work_area: PhysicalRect,
    pub dpi: u32,
    pub rotation: Rotation,
    pub is_primary: bool,
    pub is_hdr: bool,
}
