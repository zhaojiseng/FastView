use fastview_capture::CapturePool;
use fastview_core::{
    compute_overlay_plans, compute_topology_id, parse_hotkey, read_frame, write_frame, AppConfig,
    DaemonCommand, OverlayState, TriggerMode, WorkerEvent,
};
use fastview_platform::{
    connect_client_pair, enable_per_monitor_dpi_v2, enumerate_monitors, get_cursor_pos,
    is_hotkey_held, set_cursor_pos, to_wide_null, trim_working_set, PipeHandle,
};
use fastview_render::{DirectCompRenderer, OverlayAction};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, PeekMessageW,
    PostMessageW, RegisterClassExW, TranslateMessage, MSG, PM_REMOVE, WINDOW_EX_STYLE,
    WNDCLASSEXW, WS_POPUP,
};

const WM_APP_CMD: u32 = 0x8000 + 10;

unsafe extern "system" fn worker_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn create_worker_window() -> Result<HWND, String> {
    let class = to_wide_null("FastViewWorkerMsgClass");
    let title = to_wide_null("FastView Worker");
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(worker_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            hinst,
            None,
        )
        .map_err(|e| format!("worker CreateWindowExW failed: {e}"))
    }
}

fn send_event(writer: &mut PipeHandle, ev: &WorkerEvent) {
    let _ = write_frame(writer, ev);
}

struct WorkerState {
    config: AppConfig,
    edit_config: Option<AppConfig>,
    pre_edit_state: OverlayState,
    state: OverlayState,
    trigger_mode: TriggerMode,
    monitors: Vec<fastview_core::MonitorInfo>,
    renderer: Option<DirectCompRenderer>,
    capture: Option<CapturePool>,
    last_cursor: Option<(i32, i32)>,
    force_redraw: bool,
    should_exit: bool,
    writer: PipeHandle,
}

impl WorkerState {
    fn ensure_graphics(&mut self) -> Result<(), String> {
        self.monitors = enumerate_monitors().map_err(|e| e.to_string())?;
        if self.monitors.is_empty() {
            return Err("no active monitors detected".into());
        }
        let primary_luid = self
            .monitors
            .iter()
            .find(|m| m.is_primary)
            .map(|m| m.adapter_luid)
            .unwrap_or(0);

        if self.renderer.is_none() {
            self.renderer = Some(DirectCompRenderer::new(primary_luid)?);
        }
        if self.capture.is_none() {
            let r = self.renderer.as_ref().unwrap();
            let pool = CapturePool::new(r.device(), r.context(), r.adapter_luid(), &self.monitors)
                .map_err(|e| e.to_string())?;
            self.capture = Some(pool);
        }
        Ok(())
    }

    fn active_config(&self) -> &AppConfig {
        self.edit_config.as_ref().unwrap_or(&self.config)
    }

    fn sync_scene(&mut self) -> Result<(), String> {
        let mode = self.state;
        let plans = compute_overlay_plans(&self.monitors, self.active_config());
        let style = self.active_config().style.clone();
        if let Some(r) = self.renderer.as_mut() {
            r.sync_plans(&plans, &style, mode)?;
        }
        self.force_redraw = true;
        Ok(())
    }

    fn set_state(&mut self, next: OverlayState) {
        if self.state != next {
            self.state = next;
            send_event(&mut self.writer, &WorkerEvent::StateChanged(next));
        }
    }

    fn show(&mut self, mode: TriggerMode, cfg: AppConfig) {
        self.config = cfg;
        self.edit_config = None;
        self.trigger_mode = mode;

        if let Err(e) = self.ensure_graphics() {
            send_event(&mut self.writer, &WorkerEvent::FatalError(e));
            return;
        }
        let next = if self.state == OverlayState::Pinned {
            OverlayState::Pinned
        } else {
            OverlayState::Active
        };
        self.set_state(next);
        if let Err(e) = self.sync_scene() {
            send_event(&mut self.writer, &WorkerEvent::FatalError(e));
        }
    }

    fn hide(&mut self) {
        self.edit_config = None;
        if let Some(r) = self.renderer.as_mut() {
            r.destroy_windows();
        }
        if let Some(c) = self.capture.as_mut() {
            c.release();
        }
        self.capture = None;
        self.last_cursor = None;
        self.force_redraw = false;
        self.set_state(OverlayState::Standby);
        trim_working_set();
    }

    fn enter_edit_mode(&mut self) {
        if matches!(self.state, OverlayState::Idle | OverlayState::Standby) {
            let cfg = self.config.clone();
            self.show(TriggerMode::Toggle, cfg);
        }
        if self.state == OverlayState::Editing {
            return;
        }
        self.pre_edit_state = self.state;
        self.edit_config = Some(self.config.clone());
        self.set_state(OverlayState::Editing);
        if let Err(e) = self.sync_scene() {
            send_event(&mut self.writer, &WorkerEvent::FatalError(e));
        }
    }

    fn toggle_pin(&mut self) {
        match self.state {
            OverlayState::Active => {
                self.set_state(OverlayState::Pinned);
                let _ = self.sync_scene();
            }
            OverlayState::Pinned => {
                self.set_state(OverlayState::Active);
                let _ = self.sync_scene();
            }
            OverlayState::Idle | OverlayState::Standby => {
                let cfg = self.config.clone();
                self.show(TriggerMode::Toggle, cfg);
                self.set_state(OverlayState::Pinned);
                let _ = self.sync_scene();
            }
            OverlayState::Editing => {}
        }
    }

    fn handle_command(&mut self, cmd: DaemonCommand) {
        match cmd {
            DaemonCommand::Show { mode, config } => self.show(mode, *config),
            DaemonCommand::Hide => self.hide(),
            DaemonCommand::EnterEditMode => self.enter_edit_mode(),
            DaemonCommand::TogglePin => self.toggle_pin(),
            DaemonCommand::ReloadConfig(cfg) => {
                self.config = *cfg;
                if matches!(
                    self.state,
                    OverlayState::Active | OverlayState::Pinned | OverlayState::Editing
                ) {
                    let _ = self.sync_scene();
                }
            }
            DaemonCommand::TopologyChanged => {
                if matches!(
                    self.state,
                    OverlayState::Active | OverlayState::Pinned | OverlayState::Editing
                ) {
                    if let Some(c) = self.capture.as_mut() {
                        c.release();
                    }
                    self.capture = None;
                    if let Err(e) = self.ensure_graphics().and_then(|()| self.sync_scene()) {
                        send_event(&mut self.writer, &WorkerEvent::FatalError(e));
                    }
                }
            }
            DaemonCommand::Shutdown => {
                self.hide();
                self.renderer = None;
                self.should_exit = true;
            }
        }
    }

    fn process_overlay_actions(&mut self) {
        let actions = match self.renderer.as_ref() {
            Some(r) => r.drain_actions(),
            None => return,
        };
        if actions.is_empty() {
            return;
        }
        let topo = compute_topology_id(&self.monitors);
        let mon_ids: Vec<_> = self.monitors.iter().map(|m| m.id.clone()).collect();

        for action in actions {
            match action {
                OverlayAction::Hide => self.hide(),
                OverlayAction::EnterEditMode => self.enter_edit_mode(),
                OverlayAction::TogglePin => self.toggle_pin(),
                OverlayAction::TeleportCursor { x, y } => {
                    if self.config.general.click_to_teleport {
                        set_cursor_pos(x, y);
                        if self.state != OverlayState::Pinned {
                            self.hide();
                            return;
                        }
                    }
                }
                OverlayAction::ResetTopology => {
                    self.config.reset_topology_placements(&topo);
                    if let Some(ec) = self.edit_config.as_mut() {
                        ec.reset_topology_placements(&topo);
                    }
                    send_event(
                        &mut self.writer,
                        &WorkerEvent::ConfigUpdated(Box::new(self.config.clone())),
                    );
                    let _ = self.sync_scene();
                }
                OverlayAction::PreviewWindowRect {
                    host_monitor,
                    norm_rect,
                    opacity,
                } => {
                    if let Some(ec) = self.edit_config.as_mut() {
                        ec.update_window_rect(
                            &topo,
                            &mon_ids,
                            norm_rect,
                            opacity,
                            false,
                            &host_monitor,
                        );
                        let plans = compute_overlay_plans(&self.monitors, ec);
                        if let Some(r) = self.renderer.as_mut() {
                            let _ = r.update_tiles_only(&plans);
                        }
                    }
                    self.force_redraw = true;
                }
                OverlayAction::SyncWindowRectAll {
                    host_monitor,
                    norm_rect,
                    opacity,
                } => {
                    if let Some(ec) = self.edit_config.as_mut() {
                        ec.update_window_rect(
                            &topo,
                            &mon_ids,
                            norm_rect,
                            opacity,
                            true,
                            &host_monitor,
                        );
                        let _ = self.sync_scene();
                    }
                }
                OverlayAction::SetMonitorCrop { monitor_id, crop } => {
                    if let Some(ec) = self.edit_config.as_mut() {
                        ec.update_monitor_crop(&topo, &monitor_id, crop);
                        let _ = self.sync_scene();
                    }
                }
                OverlayAction::ResetMonitorCrop { monitor_id } => {
                    if let Some(ec) = self.edit_config.as_mut() {
                        ec.reset_monitor_crop(&topo, &monitor_id);
                        let _ = self.sync_scene();
                    }
                }
                OverlayAction::CommitEdit => {
                    if let Some(ec) = self.edit_config.take() {
                        self.config = ec;
                        send_event(
                            &mut self.writer,
                            &WorkerEvent::ConfigUpdated(Box::new(self.config.clone())),
                        );
                    }
                    let back = if self.pre_edit_state == OverlayState::Pinned {
                        OverlayState::Pinned
                    } else {
                        OverlayState::Active
                    };
                    self.set_state(back);
                    let _ = self.sync_scene();
                }
                OverlayAction::CancelEdit => {
                    self.edit_config = None;
                    let back = if self.pre_edit_state == OverlayState::Pinned {
                        OverlayState::Pinned
                    } else {
                        OverlayState::Active
                    };
                    self.set_state(back);
                    let _ = self.sync_scene();
                }
            }
        }
    }

    fn is_visible(&self) -> bool {
        matches!(
            self.state,
            OverlayState::Active | OverlayState::Pinned | OverlayState::Editing
        )
    }
}

pub fn run_worker(pipe_name: &str) -> i32 {
    enable_per_monitor_dpi_v2();

    let (mut reader, mut writer) = match connect_client_pair(pipe_name, 5000) {
        Ok(pair) => pair,
        Err(_) => return 1,
    };

    let hwnd = match create_worker_window() {
        Ok(h) => h,
        Err(e) => {
            send_event(&mut writer, &WorkerEvent::FatalError(e));
            return 1;
        }
    };

    let queue: Arc<Mutex<VecDeque<DaemonCommand>>> = Arc::new(Mutex::new(VecDeque::new()));
    let queue_bg = queue.clone();
    let hwnd_val = hwnd.0 as isize;
    std::thread::spawn(move || {
        loop {
            match read_frame::<_, DaemonCommand>(&mut reader) {
                Ok(cmd) => {
                    let is_shutdown = matches!(cmd, DaemonCommand::Shutdown);
                    queue_bg.lock().unwrap().push_back(cmd);
                    unsafe {
                        let _ = PostMessageW(HWND(hwnd_val as *mut _), WM_APP_CMD, WPARAM(0), LPARAM(0));
                    }
                    if is_shutdown {
                        break;
                    }
                }
                Err(_) => {
                    queue_bg.lock().unwrap().push_back(DaemonCommand::Shutdown);
                    unsafe {
                        let _ = PostMessageW(HWND(hwnd_val as *mut _), WM_APP_CMD, WPARAM(0), LPARAM(0));
                    }
                    break;
                }
            }
        }
    });

    send_event(&mut writer, &WorkerEvent::Ready);

    let mut state = WorkerState {
        config: AppConfig::default(),
        edit_config: None,
        pre_edit_state: OverlayState::Active,
        state: OverlayState::Standby,
        trigger_mode: TriggerMode::Toggle,
        monitors: Vec::new(),
        renderer: None,
        capture: None,
        last_cursor: None,
        force_redraw: false,
        should_exit: false,
        writer,
    };

    let mut msg = MSG::default();
    while !state.should_exit {
        // Drain IPC commands.
        loop {
            let cmd = queue.lock().unwrap().pop_front();
            match cmd {
                Some(c) => state.handle_command(c),
                None => break,
            }
        }
        if state.should_exit {
            break;
        }

        if !state.is_visible() {
            // Standby: block with 0% CPU until next message/command.
            unsafe {
                let res = GetMessageW(&mut msg, None, 0, 0).0;
                if res <= 0 {
                    break;
                }
                if msg.message != WM_APP_CMD {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            continue;
        }

        // Active / Pinned / Editing loop paced by max_fps.
        let frame_start = Instant::now();
        let fps = state.config.general.max_fps.clamp(5, 120);
        let frame_budget = Duration::from_micros(1_000_000 / u64::from(fps));

        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message != WM_APP_CMD {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }

        // Hold-mode auto-hide when trigger hotkey is released.
        if state.trigger_mode == TriggerMode::Hold && state.state == OverlayState::Active {
            if let Ok(spec) = parse_hotkey(&state.config.hotkey.trigger) {
                if !is_hotkey_held(&spec) {
                    state.hide();
                    continue;
                }
            }
        }

        state.process_overlay_actions();
        if !state.is_visible() {
            continue;
        }

        let mut frames_updated = false;
        if let Some(cap) = state.capture.as_mut() {
            let wait_ms = (frame_budget.as_millis() as u32).clamp(4, 16);
            if let Ok(u) = cap.poll_frames(wait_ms) {
                frames_updated = u;
            }
        }

        let cursor = get_cursor_pos();
        let cursor_changed = cursor != state.last_cursor;
        if cursor_changed {
            state.last_cursor = cursor;
        }

        let win_dirty = state
            .renderer
            .as_mut()
            .map(|r| r.take_any_window_dirty())
            .unwrap_or(false);

        if state.force_redraw || frames_updated || cursor_changed || win_dirty {
            if let (Some(r), Some(c)) = (state.renderer.as_mut(), state.capture.as_ref()) {
                let _ = r.render_all(c.frames(), cursor);
            }
            state.force_redraw = false;
        }

        let elapsed = frame_start.elapsed();
        if elapsed < frame_budget {
            let remain = frame_budget - elapsed;
            std::thread::sleep(remain.min(Duration::from_millis(16)));
        }
    }

    unsafe {
        let _ = DestroyWindow(hwnd);
    }
    0
}
