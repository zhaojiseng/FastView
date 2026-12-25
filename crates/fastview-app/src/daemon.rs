use fastview_core::{
    compute_topology_id, parse_hotkey, read_frame, write_frame, AppConfig, DaemonCommand,
    MemoryMode, OverlayState, WorkerEvent,
};
use fastview_platform::{
    enable_per_monitor_dpi_v2, enumerate_monitors, is_autostart_enabled, open_file_in_shell,
    reconcile_autostart_path, register_hotkey, resolve_config_path, set_autostart, to_wide_null,
    trim_working_set, unregister_hotkey, PipeHandle, PipeServerPair, SingleInstanceGuard, TrayIcon,
    CMD_AUTOSTART, CMD_EDIT, CMD_EXIT, CMD_OPEN_CONFIG, CMD_PIN, CMD_RELOAD_CONFIG,
    CMD_RESET_LAYOUT, CMD_TOGGLE,
};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    CreateProcessW, GetCurrentProcessId, CREATE_NO_WINDOW, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, GetWindowLongPtrW, KillTimer,
    PostMessageW, PostQuitMessage, RegisterClassExW, SetTimer, SetWindowLongPtrW, ShowWindow,
    TranslateMessage, GWLP_USERDATA, MSG, SW_HIDE, WINDOW_EX_STYLE, WM_DISPLAYCHANGE, WM_HOTKEY,
    WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, WS_POPUP,
};

const HOTKEY_ID_TRIGGER: i32 = 1;
const HOTKEY_ID_EDIT: i32 = 2;
const HOTKEY_ID_PIN: i32 = 3;

const WM_APP_TRAY: u32 = 0x8000 + 1;
const WM_APP_WORKER_EVENT: u32 = 0x8000 + 2;
const TIMER_IDLE_TTL: usize = 100;

static PIPE_SEQ: AtomicU64 = AtomicU64::new(1);

struct WorkerHandle {
    writer: Arc<Mutex<Option<PipeHandle>>>,
    events: Arc<Mutex<VecDeque<WorkerEvent>>>,
    process_handle: isize,
    ready: bool,
    pending: Vec<DaemonCommand>,
}

impl WorkerHandle {
    fn send(&mut self, cmd: DaemonCommand) {
        if !self.ready {
            self.pending.push(cmd);
            return;
        }
        let mut guard = self.writer.lock().unwrap();
        if let Some(w) = guard.as_mut() {
            let _ = write_frame(w, &cmd);
        }
    }

    fn flush_pending(&mut self) {
        let cmds: Vec<_> = self.pending.drain(..).collect();
        let mut guard = self.writer.lock().unwrap();
        if let Some(w) = guard.as_mut() {
            for cmd in cmds {
                let _ = write_frame(w, &cmd);
            }
        }
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        unsafe {
            if self.process_handle != 0 {
                let _ = CloseHandle(windows::Win32::Foundation::HANDLE(
                    self.process_handle as *mut _,
                ));
            }
        }
    }
}

struct DaemonContext {
    hwnd: HWND,
    exe_path: PathBuf,
    config_path: PathBuf,
    config: AppConfig,
    tray: Option<TrayIcon>,
    worker: Option<WorkerHandle>,
    overlay_state: OverlayState,
}

impl DaemonContext {
    fn register_hotkeys(&self) {
        unregister_hotkey(self.hwnd, HOTKEY_ID_TRIGGER);
        unregister_hotkey(self.hwnd, HOTKEY_ID_EDIT);
        unregister_hotkey(self.hwnd, HOTKEY_ID_PIN);
        if let Ok(spec) = parse_hotkey(&self.config.hotkey.trigger) {
            let _ = register_hotkey(self.hwnd, HOTKEY_ID_TRIGGER, &spec);
        }
        if let Ok(spec) = parse_hotkey(&self.config.hotkey.edit_mode_key) {
            let _ = register_hotkey(self.hwnd, HOTKEY_ID_EDIT, &spec);
        }
        if let Ok(spec) = parse_hotkey(&self.config.hotkey.pin_toggle_key) {
            let _ = register_hotkey(self.hwnd, HOTKEY_ID_PIN, &spec);
        }
    }

    fn ensure_worker(&mut self) {
        if self.worker.is_some() {
            return;
        }
        let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = unsafe { GetCurrentProcessId() };
        let pipe_name = format!("FastView.{pid}.{seq}");

        let pair = match PipeServerPair::create(&pipe_name) {
            Ok(p) => p,
            Err(_) => return,
        };

        let mut cmdline = to_wide_null(&format!(
            "\"{}\" --worker --pipe {}",
            self.exe_path.display(),
            pipe_name
        ));
        let mut si = STARTUPINFOW::default();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut pi = PROCESS_INFORMATION::default();
        let spawned = unsafe {
            CreateProcessW(
                PCWSTR::null(),
                PWSTR(cmdline.as_mut_ptr()),
                None,
                None,
                false,
                CREATE_NO_WINDOW,
                None,
                PCWSTR::null(),
                &si,
                &mut pi,
            )
        };
        if spawned.is_err() {
            return;
        }
        unsafe {
            let _ = CloseHandle(pi.hThread);
        }

        let writer_slot: Arc<Mutex<Option<PipeHandle>>> = Arc::new(Mutex::new(None));
        let events: Arc<Mutex<VecDeque<WorkerEvent>>> = Arc::new(Mutex::new(VecDeque::new()));

        let writer_bg = writer_slot.clone();
        let events_bg = events.clone();
        let hwnd_val = self.hwnd.0 as isize;

        std::thread::spawn(move || {
            let Ok((writer, mut reader)) = pair.accept() else {
                return;
            };
            *writer_bg.lock().unwrap() = Some(writer);
            loop {
                match read_frame::<_, WorkerEvent>(&mut reader) {
                    Ok(ev) => {
                        events_bg.lock().unwrap().push_back(ev);
                        unsafe {
                            let _ = PostMessageW(
                                HWND(hwnd_val as *mut _),
                                WM_APP_WORKER_EVENT,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                    Err(_) => {
                        break;
                    }
                }
            }
            events_bg
                .lock()
                .unwrap()
                .push_back(WorkerEvent::StateChanged(OverlayState::Idle));
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_val as *mut _),
                    WM_APP_WORKER_EVENT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });

        self.worker = Some(WorkerHandle {
            writer: writer_slot,
            events,
            process_handle: pi.hProcess.0 as isize,
            ready: false,
            pending: Vec::new(),
        });
    }

    fn toggle_preview(&mut self) {
        if matches!(
            self.overlay_state,
            OverlayState::Active | OverlayState::Pinned | OverlayState::Editing
        ) {
            self.send_to_worker(DaemonCommand::Hide);
        } else {
            self.kill_ttl_timer();
            let cmd = DaemonCommand::Show {
                mode: self.config.hotkey.mode,
                config: Box::new(self.config.clone()),
            };
            self.send_to_worker(cmd);
        }
    }

    fn send_to_worker(&mut self, cmd: DaemonCommand) {
        let need_spawn = !matches!(cmd, DaemonCommand::Hide | DaemonCommand::Shutdown);
        if self.worker.is_none() && need_spawn {
            self.ensure_worker();
        }
        if let Some(w) = self.worker.as_mut() {
            w.send(cmd);
        }
    }

    fn schedule_ttl_timer(&self) {
        if self.config.general.memory_mode != MemoryMode::EphemeralWorker {
            return;
        }
        let secs = self.config.general.worker_idle_ttl_secs.max(1);
        let ms = (secs.saturating_mul(1000)).min(u32::MAX as u64) as u32;
        unsafe {
            let _ = SetTimer(self.hwnd, TIMER_IDLE_TTL, ms, None);
        }
    }

    fn kill_ttl_timer(&self) {
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_IDLE_TTL);
        }
    }

    fn shutdown_worker(&mut self) {
        self.kill_ttl_timer();
        if let Some(w) = self.worker.take() {
            if w.ready {
                if let Some(pipe) = w.writer.lock().unwrap().as_mut() {
                    let _ = write_frame(pipe, &DaemonCommand::Shutdown);
                }
            }
        }
        self.overlay_state = OverlayState::Idle;
        trim_working_set();
    }

    fn drain_worker_events(&mut self) {
        let drained: Vec<WorkerEvent> = match self.worker.as_ref() {
            Some(w) => w.events.lock().unwrap().drain(..).collect(),
            None => return,
        };
        for ev in drained {
            match ev {
                WorkerEvent::Ready => {
                    if let Some(w) = self.worker.as_mut() {
                        w.ready = true;
                        w.flush_pending();
                    }
                }
                WorkerEvent::StateChanged(next) => {
                    self.overlay_state = next;
                    match next {
                        OverlayState::Idle => {
                            self.kill_ttl_timer();
                            self.worker = None;
                            trim_working_set();
                        }
                        OverlayState::Standby => {
                            self.schedule_ttl_timer();
                        }
                        OverlayState::Active | OverlayState::Pinned | OverlayState::Editing => {
                            self.kill_ttl_timer();
                        }
                    }
                }
                WorkerEvent::ConfigUpdated(cfg) => {
                    self.config = *cfg;
                    let _ = self.config.save_atomic(&self.config_path);
                    self.register_hotkeys();
                }
                WorkerEvent::FatalError(_msg) => {
                    self.shutdown_worker();
                }
            }
        }
    }

    fn handle_tray_menu(&mut self) {
        let Some(tray) = &self.tray else {
            return;
        };
        let is_vis = matches!(
            self.overlay_state,
            OverlayState::Active | OverlayState::Pinned | OverlayState::Editing
        );
        let is_pin = self.overlay_state == OverlayState::Pinned;
        let auto = is_autostart_enabled();
        match tray.show_context_menu(is_vis, is_pin, auto) {
            CMD_TOGGLE => self.toggle_preview(),
            CMD_EDIT => {
                self.kill_ttl_timer();
                self.send_to_worker(DaemonCommand::EnterEditMode);
            }
            CMD_PIN => {
                self.kill_ttl_timer();
                self.send_to_worker(DaemonCommand::TogglePin);
            }
            CMD_RESET_LAYOUT => {
                if let Ok(monitors) = enumerate_monitors() {
                    let topo = compute_topology_id(&monitors);
                    self.config.reset_topology_placements(&topo);
                    let _ = self.config.save_atomic(&self.config_path);
                    if self.worker.is_some() {
                        let cfg = Box::new(self.config.clone());
                        self.send_to_worker(DaemonCommand::ReloadConfig(cfg));
                    }
                }
            }
            CMD_AUTOSTART => {
                let target = !auto;
                if set_autostart(target, &self.exe_path).is_ok() {
                    self.config.general.autostart = target;
                    let _ = self.config.save_atomic(&self.config_path);
                }
            }
            CMD_OPEN_CONFIG => {
                if !self.config_path.exists() {
                    let _ = self.config.save_atomic(&self.config_path);
                }
                open_file_in_shell(&self.config_path);
            }
            CMD_RELOAD_CONFIG => {
                if let Ok(cfg) = AppConfig::load_or_create_default(&self.config_path) {
                    self.config = cfg.clone();
                    self.register_hotkeys();
                    if self.worker.is_some() {
                        self.send_to_worker(DaemonCommand::ReloadConfig(Box::new(cfg)));
                    }
                }
            }
            CMD_EXIT => {
                self.shutdown_worker();
                unsafe {
                    PostQuitMessage(0);
                }
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn daemon_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DaemonContext;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let ctx = &mut *ptr;

    match msg {
        WM_HOTKEY => {
            match wparam.0 as i32 {
                HOTKEY_ID_TRIGGER => ctx.toggle_preview(),
                HOTKEY_ID_EDIT => {
                    if matches!(
                        ctx.overlay_state,
                        OverlayState::Active | OverlayState::Pinned
                    ) {
                        ctx.send_to_worker(DaemonCommand::EnterEditMode);
                    }
                }
                HOTKEY_ID_PIN => {
                    if matches!(
                        ctx.overlay_state,
                        OverlayState::Active | OverlayState::Pinned
                    ) {
                        ctx.send_to_worker(DaemonCommand::TogglePin);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_APP_TRAY => {
            let ev = lparam.0 as u32;
            if ev == WM_LBUTTONUP {
                ctx.toggle_preview();
            } else if ev == WM_RBUTTONUP {
                ctx.handle_tray_menu();
            }
            LRESULT(0)
        }
        WM_APP_WORKER_EVENT => {
            ctx.drain_worker_events();
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            if ctx.worker.is_some() {
                ctx.send_to_worker(DaemonCommand::TopologyChanged);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_IDLE_TTL && ctx.overlay_state == OverlayState::Standby {
                ctx.shutdown_worker();
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn run_daemon() -> i32 {
    enable_per_monitor_dpi_v2();

    let _guard = match SingleInstanceGuard::acquire(r"Local\FastView.Daemon.SingleInstance") {
        Ok(Some(g)) => g,
        _ => return 0,
    };

    let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("fastview.exe"));
    let config_path = resolve_config_path();
    let config = AppConfig::load_or_create_default(&config_path).unwrap_or_default();
    let _ = reconcile_autostart_path(&exe_path);

    let class = to_wide_null("FastViewDaemonWindowClass");
    let title = to_wide_null("FastView");
    let hwnd = unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(daemon_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
        // Invisible top-level WS_POPUP (NOT HWND_MESSAGE) so we receive WM_DISPLAYCHANGE.
        match CreateWindowExW(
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
        ) {
            Ok(h) => h,
            Err(_) => return 1,
        }
    };

    let tray = TrayIcon::create(hwnd, 1, WM_APP_TRAY, "FastView - 多屏实时布局预览").ok();

    let mut ctx = Box::new(DaemonContext {
        hwnd,
        exe_path,
        config_path,
        config,
        tray,
        worker: None,
        overlay_state: OverlayState::Idle,
    });
    ctx.register_hotkeys();

    unsafe {
        SetWindowLongPtrW(
            hwnd,
            GWLP_USERDATA,
            (&mut *ctx as *mut DaemonContext) as isize,
        );
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    trim_working_set();

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        unregister_hotkey(hwnd, HOTKEY_ID_TRIGGER);
        unregister_hotkey(hwnd, HOTKEY_ID_EDIT);
        unregister_hotkey(hwnd, HOTKEY_ID_PIN);
        ctx.shutdown_worker();
        ctx.tray = None;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
    }
    0
}
