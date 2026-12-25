pub mod config;
pub mod error;
pub mod ipc;
pub mod layout;
pub mod model;

pub use config::{
    parse_hotkey, Anchor, AppConfig, GeneralConfig, HotkeyConfig, HotkeySpec, LayoutStyle,
    MemoryMode, PlacementUnit, SourceRegionConfig, TopologyProfile, TriggerMode, WindowPlacement,
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
};
pub use error::CoreError;
pub use ipc::{read_frame, write_frame, DaemonCommand, OverlayState, WorkerEvent};
pub use layout::{
    compute_overlay_plans, hit_test_tile, local_drag_to_monitor_crop, map_cursor_to_plan,
    resolve_window_rect, window_rect_to_normalized, ComputedOverlayPlan, ComputedTile,
    MIN_OVERLAY_HEIGHT, MIN_OVERLAY_WIDTH,
};
pub use model::{
    compute_topology_id, stable_monitor_id, MonitorId, MonitorInfo, NormalizedRect, PhysicalRect,
    RectF32, Rotation, TopologyId,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn sample_monitors() -> Vec<MonitorInfo> {
        vec![
            MonitorInfo {
                id: stable_monitor_id("mon_primary"),
                friendly_name: "Primary".into(),
                device_name: r"\\.\DISPLAY1".into(),
                adapter_luid: 1,
                output_index: 0,
                bounds: PhysicalRect::new(0, 0, 2560, 1440),
                work_area: PhysicalRect::new(0, 0, 2560, 1392),
                dpi: 96,
                rotation: Rotation::Deg0,
                is_primary: true,
                is_hdr: false,
            },
            MonitorInfo {
                id: stable_monitor_id("mon_left"),
                friendly_name: "Left".into(),
                device_name: r"\\.\DISPLAY2".into(),
                adapter_luid: 1,
                output_index: 1,
                bounds: PhysicalRect::new(-3840, 0, 2560, 1440),
                work_area: PhysicalRect::new(-3840, 0, 2560, 1392),
                dpi: 144,
                rotation: Rotation::Deg0,
                is_primary: false,
                is_hdr: false,
            },
            MonitorInfo {
                id: stable_monitor_id("mon_top"),
                friendly_name: "Top".into(),
                device_name: r"\\.\DISPLAY3".into(),
                adapter_luid: 2,
                output_index: 0,
                bounds: PhysicalRect::new(0, -1080, 1920, 1080),
                work_area: PhysicalRect::new(0, -1080, 1920, 1032),
                dpi: 96,
                rotation: Rotation::Deg0,
                is_primary: false,
                is_hdr: true,
            },
        ]
    }

    #[test]
    fn topology_id_is_order_independent() {
        let mut a = sample_monitors();
        let topo_a = compute_topology_id(&a);
        a.reverse();
        let topo_b = compute_topology_id(&a);
        assert_eq!(topo_a, topo_b);
        assert!(topo_a.0.starts_with("topo_"));
    }

    #[test]
    fn negative_xy_three_monitor_layout_produces_valid_non_overlapping_tiles() {
        let monitors = sample_monitors();
        let cfg = AppConfig::default();
        let plans = compute_overlay_plans(&monitors, &cfg);
        assert_eq!(plans.len(), 3);

        for (i, plan) in plans.iter().enumerate() {
            assert_eq!(plan.tiles.len(), 3);
            assert!(monitors[i].bounds.contains_point(plan.window_rect.x, plan.window_rect.y));
            assert!(monitors[i].bounds.contains_point(
                plan.window_rect.right() - 1,
                plan.window_rect.bottom() - 1
            ));
            let self_count = plan.tiles.iter().filter(|t| t.is_host_monitor).count();
            assert_eq!(self_count, 1);

            for t in &plan.tiles {
                assert!(t.dest_rect.x >= 0.0 && t.dest_rect.y >= 0.0);
                assert!(t.dest_rect.right() <= plan.window_rect.width as f32 + 0.5);
                assert!(t.dest_rect.bottom() <= plan.window_rect.height as f32 + 0.5);
                assert!(t.src_uv.is_valid());
            }
        }
    }

    #[test]
    fn all_anchors_and_clamping_stay_inside_host_bounds() {
        let host = &sample_monitors()[1]; // negative X monitor
        let anchors = [
            Anchor::TopLeft,
            Anchor::TopCenter,
            Anchor::TopRight,
            Anchor::CenterLeft,
            Anchor::Center,
            Anchor::CenterRight,
            Anchor::BottomLeft,
            Anchor::BottomCenter,
            Anchor::BottomRight,
            Anchor::Custom,
        ];
        for anchor in anchors {
            let placement = WindowPlacement {
                enabled: true,
                anchor,
                rect: PlacementUnit::physical(PhysicalRect::new(5000, 5000, 900, 500)),
                margin_px: 20,
                opacity: 0.9,
                click_through: false,
            };
            let rect = resolve_window_rect(host, &placement);
            assert!(rect.x >= host.bounds.x);
            assert!(rect.y >= host.bounds.y);
            assert!(rect.right() <= host.bounds.right());
            assert!(rect.bottom() <= host.bounds.bottom());
        }
    }

    #[test]
    fn crop_and_hit_test_roundtrip_and_cursor_mapping() {
        let monitors = sample_monitors();
        let topo = compute_topology_id(&monitors);
        let mut cfg = AppConfig::default();
        cfg.default_source.exclude_taskbar = true;
        cfg.update_monitor_crop(&topo, &monitors[0].id, NormalizedRect::new(0.2, 0.1, 0.5, 0.6));

        let plans = compute_overlay_plans(&monitors, &cfg);
        let primary_plan = &plans[0];
        let tile = primary_plan
            .tiles
            .iter()
            .find(|t| t.source_monitor == monitors[0].id)
            .unwrap();
        assert!((tile.src_uv.x - 0.2).abs() < 0.01);
        assert!((tile.src_uv.y - 0.1).abs() < 0.01);
        assert!(tile.src_uv.width < 0.51);

        let cx = tile.dest_rect.x + tile.dest_rect.width * 0.5;
        let cy = tile.dest_rect.y + tile.dest_rect.height * 0.5;
        let (hit, (dx, dy)) = hit_test_tile(primary_plan, cx, cy).unwrap();
        assert_eq!(hit.source_monitor, monitors[0].id);

        let mapped = map_cursor_to_plan(primary_plan, dx, dy).unwrap();
        assert!((mapped.0 - cx).abs() < 2.0);
        assert!((mapped.1 - cy).abs() < 2.0);

        // Point outside crop returns None.
        assert!(map_cursor_to_plan(primary_plan, 10, 10).is_none());
    }

    #[test]
    fn virtual_desktop_viewport_clips_monitors() {
        let monitors = sample_monitors();
        let mut cfg = AppConfig::default();
        // Rightmost half covers primary + top monitors, excludes far-left monitor at -3840.
        cfg.default_source.virtual_desktop_viewport = NormalizedRect::new(0.55, 0.0, 0.45, 1.0);
        let plans = compute_overlay_plans(&monitors, &cfg);
        assert!(plans[0]
            .tiles
            .iter()
            .all(|t| t.source_monitor != monitors[1].id));
        assert!(plans[0]
            .tiles
            .iter()
            .any(|t| t.source_monitor == monitors[0].id));
    }

    #[test]
    fn hotkey_parser_handles_standard_and_invalid_inputs() {
        let hk = parse_hotkey("Ctrl + Alt + Space").unwrap();
        assert_eq!(hk.modifiers, MOD_CONTROL | MOD_ALT);
        assert_eq!(hk.vk, 0x20);

        let f2 = parse_hotkey("F2").unwrap();
        assert_eq!(f2.modifiers, 0);
        assert_eq!(f2.vk, 0x71);

        let win_shift_v = parse_hotkey("Win+Shift+V").unwrap();
        assert_eq!(win_shift_v.modifiers, MOD_WIN | MOD_SHIFT);
        assert_eq!(win_shift_v.vk, u32::from(b'V'));

        assert!(parse_hotkey("").is_err());
        assert!(parse_hotkey("Ctrl+Alt").is_err());
        assert!(parse_hotkey("Alt+A+B").is_err());
    }

    #[test]
    fn config_toml_roundtrip_preserves_fields() {
        let mut cfg = AppConfig::default();
        let monitors = sample_monitors();
        let topo = compute_topology_id(&monitors);
        cfg.update_window_rect(
            &topo,
            &[monitors[0].id.clone()],
            NormalizedRect::new(0.1, 0.2, 0.4, 0.3),
            0.82,
            false,
            &monitors[0].id,
        );
        cfg.update_monitor_crop(&topo, &monitors[2].id, NormalizedRect::new(0.1, 0.0, 0.8, 0.9));

        let serialized = toml::to_string_pretty(&cfg).unwrap();
        let decoded: AppConfig = toml::from_str(&serialized).unwrap();
        assert_eq!(decoded.hotkey.trigger, "Win+G");
        let crop = decoded.resolve_source_region(&topo).per_monitor_crop[&monitors[2].id.0];
        assert!((crop.width - 0.8).abs() < 1e-4);
    }

    #[test]
    fn ipc_framing_roundtrip() {
        let cmd = DaemonCommand::Show {
            mode: TriggerMode::Toggle,
            config: Box::new(AppConfig::default()),
        };
        let mut buf = Vec::new();
        write_frame(&mut buf, &cmd).unwrap();
        let mut cur = Cursor::new(buf);
        let decoded: DaemonCommand = read_frame(&mut cur).unwrap();
        assert!(matches!(decoded, DaemonCommand::Show { .. }));
    }
}
