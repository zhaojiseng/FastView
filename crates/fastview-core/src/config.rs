use crate::error::CoreError;
use crate::model::{MonitorId, NormalizedRect, PhysicalRect, TopologyId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub const CONFIG_VERSION: u32 = 1;

// Win32 modifier constants (kept here so fastview-core stays OS-agnostic).
pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;
pub const MOD_NOREPEAT: u32 = 0x4000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MemoryMode {
    #[default]
    EphemeralWorker,
    ResidentTrim,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TriggerMode {
    #[default]
    Toggle,
    Hold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Anchor {
    TopLeft,
    TopCenter,
    TopRight,
    CenterLeft,
    #[default]
    Center,
    CenterRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
    Custom,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum PlacementUnit {
    Normalized {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    },
    Physical {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    },
}

impl PlacementUnit {
    pub fn normalized(r: NormalizedRect) -> Self {
        Self::Normalized {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        }
    }

    pub fn physical(r: PhysicalRect) -> Self {
        Self::Physical {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    pub autostart: bool,
    pub memory_mode: MemoryMode,
    pub worker_idle_ttl_secs: u64,
    pub max_fps: u32,
    pub click_to_teleport: bool,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            autostart: false,
            memory_mode: MemoryMode::EphemeralWorker,
            worker_idle_ttl_secs: 15,
            max_fps: 30,
            click_to_teleport: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    pub trigger: String,
    pub mode: TriggerMode,
    pub edit_mode_key: String,
    pub pin_toggle_key: String,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            trigger: "Win+G".to_string(),
            mode: TriggerMode::Toggle,
            edit_mode_key: "F2".to_string(),
            pin_toggle_key: "F3".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeySpec {
    pub modifiers: u32,
    pub vk: u32,
}

pub fn parse_hotkey(input: &str) -> Result<HotkeySpec, CoreError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidHotkey("empty hotkey string".to_string()));
    }

    let mut modifiers = 0u32;
    let mut vk: Option<u32> = None;

    for raw_part in trimmed.split('+') {
        let part = raw_part.trim();
        if part.is_empty() {
            return Err(CoreError::InvalidHotkey(format!(
                "empty token in '{trimmed}'"
            )));
        }
        let upper = part.to_ascii_uppercase();
        match upper.as_str() {
            "CTRL" | "CONTROL" => modifiers |= MOD_CONTROL,
            "ALT" => modifiers |= MOD_ALT,
            "SHIFT" => modifiers |= MOD_SHIFT,
            "WIN" | "SUPER" | "META" => modifiers |= MOD_WIN,
            _ => {
                if vk.is_some() {
                    return Err(CoreError::InvalidHotkey(format!(
                        "multiple primary keys in '{trimmed}'"
                    )));
                }
                vk = Some(parse_vk(&upper).ok_or_else(|| {
                    CoreError::InvalidHotkey(format!("unknown key '{part}' in '{trimmed}'"))
                })?);
            }
        }
    }

    let vk = vk.ok_or_else(|| {
        CoreError::InvalidHotkey(format!("missing primary key in '{trimmed}'"))
    })?;
    Ok(HotkeySpec { modifiers, vk })
}

fn parse_vk(upper: &str) -> Option<u32> {
    if upper.len() == 1 {
        let b = upper.as_bytes()[0];
        if b.is_ascii_uppercase() || b.is_ascii_digit() {
            return Some(u32::from(b));
        }
        return match b {
            b'`' | b'~' => Some(0xC0),
            b'-' | b'_' => Some(0xBD),
            b'=' => Some(0xBB),
            b';' => Some(0xBA),
            b'/' => Some(0xBF),
            b'[' => Some(0xDB),
            b'\\' => Some(0xDC),
            b']' => Some(0xDD),
            b'\'' => Some(0xDE),
            b',' => Some(0xBC),
            b'.' => Some(0xBE),
            _ => None,
        };
    }

    if let Some(rest) = upper.strip_prefix('F') {
        if let Ok(n) = rest.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some(0x70 + (n - 1));
            }
        }
    }

    match upper {
        "SPACE" | "SPACEBAR" => Some(0x20),
        "TAB" => Some(0x09),
        "ENTER" | "RETURN" => Some(0x0D),
        "ESC" | "ESCAPE" => Some(0x1B),
        "BACKSPACE" | "BACK" => Some(0x08),
        "DELETE" | "DEL" => Some(0x2E),
        "INSERT" | "INS" => Some(0x2D),
        "HOME" => Some(0x24),
        "END" => Some(0x23),
        "PAGEUP" | "PGUP" => Some(0x21),
        "PAGEDOWN" | "PGDN" => Some(0x22),
        "LEFT" => Some(0x25),
        "UP" => Some(0x26),
        "RIGHT" => Some(0x27),
        "DOWN" => Some(0x28),
        "OEM3" | "GRAVE" | "TILDE" => Some(0xC0),
        "MINUS" => Some(0xBD),
        "PLUS" | "EQUALS" => Some(0xBB),
        "SEMICOLON" => Some(0xBA),
        "SLASH" => Some(0xBF),
        "BACKSLASH" => Some(0xDC),
        "COMMA" => Some(0xBC),
        "PERIOD" => Some(0xBE),
        _ => None,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowPlacement {
    pub enabled: bool,
    pub anchor: Anchor,
    pub rect: PlacementUnit,
    pub margin_px: u32,
    pub opacity: f32,
    pub click_through: bool,
}

impl Default for WindowPlacement {
    fn default() -> Self {
        Self {
            enabled: true,
            anchor: Anchor::Center,
            rect: PlacementUnit::normalized(NormalizedRect::new(0.25, 0.25, 0.50, 0.50)),
            margin_px: 24,
            opacity: 0.95,
            click_through: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceRegionConfig {
    pub virtual_desktop_viewport: NormalizedRect,
    pub per_monitor_crop: BTreeMap<String, NormalizedRect>,
    pub excluded_monitors: Vec<String>,
    pub exclude_self_monitor: bool,
    pub exclude_taskbar: bool,
}

impl Default for SourceRegionConfig {
    fn default() -> Self {
        Self {
            virtual_desktop_viewport: NormalizedRect::FULL,
            per_monitor_crop: BTreeMap::new(),
            excluded_monitors: Vec::new(),
            exclude_self_monitor: false,
            exclude_taskbar: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutStyle {
    pub padding_px: f32,
    pub tile_gap_px: f32,
    pub corner_radius_px: f32,
    pub highlight_self_border: bool,
    pub show_cursor_indicator: bool,
    pub show_monitor_badge: bool,
}

impl Default for LayoutStyle {
    fn default() -> Self {
        Self {
            padding_px: 12.0,
            tile_gap_px: 8.0,
            corner_radius_px: 10.0,
            highlight_self_border: true,
            show_cursor_indicator: true,
            show_monitor_badge: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TopologyProfile {
    pub per_monitor_window: BTreeMap<String, WindowPlacement>,
    pub source: Option<SourceRegionConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub version: u32,
    pub general: GeneralConfig,
    pub hotkey: HotkeyConfig,
    pub default_window: WindowPlacement,
    pub default_source: SourceRegionConfig,
    pub style: LayoutStyle,
    pub profiles: BTreeMap<String, TopologyProfile>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            general: GeneralConfig::default(),
            hotkey: HotkeyConfig::default(),
            default_window: WindowPlacement::default(),
            default_source: SourceRegionConfig::default(),
            style: LayoutStyle::default(),
            profiles: BTreeMap::new(),
        }
    }
}

impl AppConfig {
    pub fn sanitize(&mut self) {
        self.version = CONFIG_VERSION;
        self.general.max_fps = self.general.max_fps.clamp(5, 120);
        self.default_window.opacity = self.default_window.opacity.clamp(0.2, 1.0);
        self.default_source.virtual_desktop_viewport =
            self.default_source.virtual_desktop_viewport.clamped();
        for crop in self.default_source.per_monitor_crop.values_mut() {
            *crop = crop.clamped();
        }
        self.style.padding_px = self.style.padding_px.clamp(0.0, 120.0);
        self.style.tile_gap_px = self.style.tile_gap_px.clamp(0.0, 80.0);
        self.style.corner_radius_px = self.style.corner_radius_px.clamp(0.0, 48.0);
        for profile in self.profiles.values_mut() {
            for placement in profile.per_monitor_window.values_mut() {
                placement.opacity = placement.opacity.clamp(0.2, 1.0);
            }
            if let Some(source) = profile.source.as_mut() {
                source.virtual_desktop_viewport = source.virtual_desktop_viewport.clamped();
                for crop in source.per_monitor_crop.values_mut() {
                    *crop = crop.clamped();
                }
            }
        }
    }

    pub fn load_or_create_default(path: &Path) -> Result<Self, CoreError> {
        if !path.exists() {
            let cfg = Self::default();
            cfg.save_atomic(path)?;
            return Ok(cfg);
        }
        let text = fs::read_to_string(path)?;
        let mut cfg: Self = toml::from_str(&text)
            .map_err(|e| CoreError::InvalidConfig(format!("{}: {e}", path.display())))?;
        cfg.sanitize();
        Ok(cfg)
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), CoreError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let text = toml::to_string_pretty(self)
            .map_err(|e| CoreError::Serialization(e.to_string()))?;

        let tmp_name = match path.file_name().and_then(|n| n.to_str()) {
            Some(name) => format!("{name}.tmp"),
            None => "config.toml.tmp".to_string(),
        };
        let tmp_path = path.with_file_name(tmp_name);
        fs::write(&tmp_path, text.as_bytes())?;
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        fs::rename(&tmp_path, path)?;
        Ok(())
    }

    pub fn resolve_window_placement(
        &self,
        topology_id: &TopologyId,
        monitor_id: &MonitorId,
    ) -> WindowPlacement {
        self.profiles
            .get(&topology_id.0)
            .and_then(|p| p.per_monitor_window.get(&monitor_id.0))
            .cloned()
            .unwrap_or_else(|| self.default_window.clone())
    }

    pub fn resolve_source_region(&self, topology_id: &TopologyId) -> SourceRegionConfig {
        self.profiles
            .get(&topology_id.0)
            .and_then(|p| p.source.clone())
            .unwrap_or_else(|| self.default_source.clone())
    }

    pub fn update_window_rect(
        &mut self,
        topology_id: &TopologyId,
        target_monitors: &[MonitorId],
        norm_rect: NormalizedRect,
        opacity: f32,
        sync_all: bool,
        host_monitor: &MonitorId,
    ) {
        let clamped_rect = norm_rect.clamped();
        let clamped_opacity = opacity.clamp(0.2, 1.0);

        if sync_all {
            self.default_window.anchor = Anchor::Custom;
            self.default_window.rect = PlacementUnit::normalized(clamped_rect);
            self.default_window.opacity = clamped_opacity;
        }

        let profile = self.profiles.entry(topology_id.0.clone()).or_default();
        if sync_all {
            for mon in target_monitors {
                let entry = profile
                    .per_monitor_window
                    .entry(mon.0.clone())
                    .or_insert_with(|| self.default_window.clone());
                entry.anchor = Anchor::Custom;
                entry.rect = PlacementUnit::normalized(clamped_rect);
                entry.opacity = clamped_opacity;
            }
        } else {
            let entry = profile
                .per_monitor_window
                .entry(host_monitor.0.clone())
                .or_insert_with(|| self.default_window.clone());
            entry.anchor = Anchor::Custom;
            entry.rect = PlacementUnit::normalized(clamped_rect);
            entry.opacity = clamped_opacity;
        }
    }

    pub fn update_monitor_crop(
        &mut self,
        topology_id: &TopologyId,
        monitor_id: &MonitorId,
        crop: NormalizedRect,
    ) {
        let clamped = crop.clamped();
        let profile = self.profiles.entry(topology_id.0.clone()).or_default();
        let source = profile
            .source
            .get_or_insert_with(|| self.default_source.clone());
        if clamped.is_full() {
            source.per_monitor_crop.remove(&monitor_id.0);
        } else {
            source.per_monitor_crop.insert(monitor_id.0.clone(), clamped);
        }
    }

    pub fn reset_monitor_crop(&mut self, topology_id: &TopologyId, monitor_id: &MonitorId) {
        if let Some(profile) = self.profiles.get_mut(&topology_id.0) {
            if let Some(source) = profile.source.as_mut() {
                source.per_monitor_crop.remove(&monitor_id.0);
            }
        }
    }

    pub fn reset_topology_placements(&mut self, topology_id: &TopologyId) {
        self.profiles.remove(&topology_id.0);
    }
}
