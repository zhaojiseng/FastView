use fastview_capture::CapturePool;
use fastview_core::{compute_overlay_plans, compute_topology_id, AppConfig};
use fastview_platform::{
    attach_parent_console, current_process_memory, enable_per_monitor_dpi_v2, enumerate_monitors,
};
use fastview_render::DirectCompRenderer;
use std::time::{Duration, Instant};

pub fn run_self_test() -> i32 {
    attach_parent_console();
    enable_per_monitor_dpi_v2();

    println!("=== FastView Live Multi-Monitor Self-Test ===");
    let monitors = match enumerate_monitors() {
        Ok(m) => m,
        Err(e) => {
            eprintln!("ERROR: enumerate_monitors failed: {e}");
            return 1;
        }
    };
    if monitors.is_empty() {
        eprintln!("ERROR: no monitors found");
        return 1;
    }

    let topo = compute_topology_id(&monitors);
    println!("Monitors detected: {}  TopologyId: {}", monitors.len(), topo);
    for (i, m) in monitors.iter().enumerate() {
        println!(
            "  [{i}] {} ({}) id={} bounds=({},{} {}x{}) work=({},{} {}x{}) dpi={} primary={} hdr={} rot={:?} luid=0x{:x}",
            m.device_name,
            m.friendly_name,
            m.id,
            m.bounds.x,
            m.bounds.y,
            m.bounds.width,
            m.bounds.height,
            m.work_area.x,
            m.work_area.y,
            m.work_area.width,
            m.work_area.height,
            m.dpi,
            m.is_primary,
            m.is_hdr,
            m.rotation,
            m.adapter_luid
        );
    }

    let cfg = AppConfig::default();
    let plans = compute_overlay_plans(&monitors, &cfg);
    println!("Computed overlay plans: {}", plans.len());
    for p in &plans {
        println!(
            "  host={} window=({},{} {}x{}) tiles={}",
            p.host_monitor,
            p.window_rect.x,
            p.window_rect.y,
            p.window_rect.width,
            p.window_rect.height,
            p.tiles.len()
        );
    }

    let preferred_luid = monitors
        .iter()
        .find(|m| m.is_primary)
        .map(|m| m.adapter_luid)
        .unwrap_or(0);

    let t0 = Instant::now();
    let mut renderer = match DirectCompRenderer::new(preferred_luid) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("ERROR: DirectCompRenderer::new failed: {e}");
            return 1;
        }
    };
    println!(
        "Renderer initialized in {:.1}ms (adapter_luid=0x{:x})",
        t0.elapsed().as_secs_f64() * 1000.0,
        renderer.adapter_luid()
    );

    let mut capture = match CapturePool::new(
        renderer.device(),
        renderer.context(),
        renderer.adapter_luid(),
        &monitors,
    ) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ERROR: CapturePool::new failed: {e}");
            return 1;
        }
    };

    if let Err(e) = renderer.sync_plans(&plans, &cfg.style, fastview_core::OverlayState::Active) {
        eprintln!("ERROR: sync_plans failed: {e}");
        return 1;
    }

    let excluded = renderer.all_excluded_from_capture();
    println!(
        "Overlay windows created: {}  WDA_EXCLUDEFROMCAPTURE all OK: {}",
        renderer.window_count(),
        excluded
    );
    if !excluded {
        eprintln!("ERROR: WDA_EXCLUDEFROMCAPTURE failed on one or more overlay windows");
        return 1;
    }

    for frame_idx in 0..5 {
        let tf = Instant::now();
        if let Err(e) = capture.poll_frames(64) {
            eprintln!("ERROR: poll_frames failed on frame {frame_idx}: {e}");
            return 1;
        }
        let cursor = fastview_platform::get_cursor_pos();
        if let Err(e) = renderer.render_all(capture.frames(), cursor) {
            eprintln!("ERROR: render_all failed on frame {frame_idx}: {e}");
            return 1;
        }
        println!(
            "  Frame {frame_idx}: {:.1}ms  captured={}/{}",
            tf.elapsed().as_secs_f64() * 1000.0,
            capture.frames().iter().filter(|f| f.srv.is_some()).count(),
            capture.frames().len()
        );
        std::thread::sleep(Duration::from_millis(40));
    }

    for (i, f) in capture.frames().iter().enumerate() {
        println!(
            "  Capture [{i}] monitor={} backend={} size={}x{} hdr={} has_frame={}",
            f.monitor_id,
            f.backend,
            f.width,
            f.height,
            f.is_hdr,
            f.srv.is_some()
        );
    }

    let mem = current_process_memory();
    println!(
        "Active Worker memory: WS={:.2} MB  Private={:.2} MB",
        mem.working_set_bytes as f64 / (1024.0 * 1024.0),
        mem.private_bytes as f64 / (1024.0 * 1024.0)
    );

    renderer.destroy_windows();
    capture.release();
    println!("=== Self-Test PASSED ===");
    0
}
