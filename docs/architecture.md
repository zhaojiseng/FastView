# FastView Architecture

FastView is an ultra-low-memory native Windows multi-monitor real-time layout preview tool written in Rust (`x86_64-pc-windows-msvc`, targeting Windows 10 2004+ / Windows 11).

## Core Principles

1. **Zero heavy UI/async frameworks**: Pure Rust + official `windows` crate (Win32, DXGI, D3D11, DirectComposition). Blocking native `GetMessageW` event loop ensures 0% idle CPU.
2. **Ultra-low idle memory (Daemon + Ephemeral Worker, single binary)**:
   - On Windows, loading `d3d11.dll` and user-mode GPU drivers leaves 20-50 MB resident even after releasing every `ID3D11Device`.
   - `fastview.exe` is built with MSVC `/DELAYLOAD` for `d3d11.dll`, `dxgi.dll`, `dcomp.dll`, and `d3dcompiler_47.dll`.
   - **Daemon mode** (`fastview.exe` / `--minimized`): Handles global hotkeys, system tray, autostart, config loading, single-instance guard, and display topology notifications without ever loading graphics DLLs (~1.5-3 MB RAM).
   - **Worker mode** (`fastview.exe --worker --pipe <name>`): Spawned on demand when preview is triggered. Releases swapchains and capture sessions immediately on hide, stays warm briefly for `worker_idle_ttl_secs` (default `15s`) for fast re-open, then exits so the OS reclaims 100% of GPU driver heap memory.
3. **Capture once, share across all previews, zero CPU copies on primary GPU**:
   - For `N` connected monitors, FastView creates `N` capture streams (not `N x N`).
   - Same-adapter outputs use `IDXGIOutput5::DuplicateOutput1` (with `DuplicateOutput` fallback) and GPU-side `CopyResource`.
   - Secondary adapters (multi-GPU / iGPU + dGPU) use one capture device per adapter and stage into the render device.
   - Virtual or unsupported outputs fall back per-monitor to GDI `BitBlt` into a reusable 32bpp DIB section.
4. **No infinite recursion**:
   - Every preview window calls `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` immediately on creation so DWM strips preview overlays from Desktop Duplication frames.

## Workspace Crates

| Crate | Responsibility | Graphics DLLs |
| :--- | :--- | :--- |
| `crates/fastview-core` | Pure Rust domain models, deterministic IDs/topology fingerprint, layout & ROI UV engine, config schema & atomic TOML persistence, hotkey parser, IPC framing | None |
| `crates/fastview-platform` | Win32 DPI, monitor enumeration (`EnumDisplayMonitors` + `QueryDisplayConfig`), hotkey, autostart (`HKCU\...\Run`), single-instance mutex, native tray icon/menu, named-pipe IPC, memory/cursor helpers | None |
| `crates/fastview-capture` | Multi-GPU `CapturePool` using DXGI Desktop Duplication with per-monitor GDI fallback | `d3d11`, `dxgi` (Worker only) |
| `crates/fastview-render` | DirectComposition flip-model premultiplied-alpha overlay windows, D3D11 HLSL shaders (rounded SDF glass panel, ROI tile with HDR tone-mapping, cursor/crop overlays, cached GDI HUD text), interactive Edit Mode | `d3d11`, `dxgi`, `dcomp`, `d3dcompiler_47` (Worker only) |
| `crates/fastview-app` | Single binary entrypoint (`--minimized`, `--worker --pipe <name>`, `--self-test`), Daemon/Worker state machines, manifest & `/DELAYLOAD` build script | Delay-loaded in Worker only |

## Coordinate System & Customization Model

- All layout math runs in physical pixels (supporting negative X/Y monitor coordinates, mixed DPI, and rotations) under `Per-Monitor DPI Aware V2`.
- Persisted customization is split into two orthogonal layers:
  1. **WindowPlacement**: Target overlay position/size (`Anchor` + `PlacementUnit::Normalized` or `Physical`), `margin_px`, `opacity`, `click_through`, `enabled`.
  2. **SourceRegionConfig**: Global `virtual_desktop_viewport`, per-monitor ROI crop (`per_monitor_crop`), `excluded_monitors`, `exclude_self_monitor`, `exclude_taskbar`.
- Profiles are keyed by `TopologyId` (`topo_<fnv1a64>`) computed from sorted `(MonitorId, bounds, rotation)` so different dock/monitor setups automatically switch layouts.

## Lifecycle State Machine

```text
Idle (Daemon only, ~2-3 MB)
  -> Show hotkey / Tray
Warming (spawn or wake Worker, enumerate monitors, init CapturePool + windows)
  -> Active (real-time preview; click-to-teleport optional)
       <-> Pinned (F3: persistent floating monitor)
       <-> Editing (F2: drag move, edge resize, Shift+drag ROI crop, wheel opacity, S sync, Enter save, Esc cancel)
  -> Hide (Esc / Toggle / Hold release)
Standby (destroy windows + release capture, trim working set, TTL countdown)
  -> TTL expires -> Worker exits -> Idle (~2-3 MB)
```

## Configuration (`%APPDATA%\FastView\config.toml` or portable `./config.toml`)

```toml
version = 1

[general]
autostart = true
memory_mode = "ephemeral_worker"
worker_idle_ttl_secs = 15
max_fps = 30
click_to_teleport = true

[hotkey]
trigger = "Win+G"
mode = "toggle"
edit_mode_key = "F2"
pin_toggle_key = "F3"

[default_window]
enabled = true
anchor = "Center"
margin_px = 24
opacity = 0.95
click_through = false

[default_window.rect]
type = "Normalized"
x = 0.25
y = 0.25
width = 0.5
height = 0.5

[default_source]
virtual_desktop_viewport = { x = 0.0, y = 0.0, width = 1.0, height = 1.0 }
excluded_monitors = []
exclude_self_monitor = false
exclude_taskbar = false

[style]
padding_px = 12.0
tile_gap_px = 8.0
corner_radius_px = 10.0
highlight_self_border = true
show_cursor_indicator = true
show_monitor_badge = true
```

## Interaction Shortcuts

- Global hotkey (default `Win+G`): Toggle or Hold preview across all connected monitors.
- `Esc`: Hide preview (or cancel in Edit Mode).
- `F2`: Enter Edit Mode.
- `F3`: Toggle Pin mode.
- Left-click tile (Active mode): Teleport cursor to corresponding desktop coordinate (hides preview unless pinned).
- Right-click window: Quick context menu.
- Edit Mode controls:
  - Drag interior: Move window (clamped to monitor bounds).
  - Drag 12px edges/corners: Resize window live.
  - `Shift` + Left-drag inside a tile: Set per-monitor ROI crop region.
  - Double-click a tile or press `R`: Reset ROI crop for hovered/selected tile.
  - Mouse wheel: Adjust opacity (`0.3..1.0`).
  - `S`: Sync current window's normalized rect to all monitors.
  - `Enter`: Commit edits to `config.toml` and exit Edit Mode.
