pub mod autostart;
pub mod dpi;
pub mod error;
pub mod hotkey;
pub mod input;
pub mod ipc;
pub mod memory;
pub mod monitors;
pub mod paths;
pub mod single_instance;
pub mod tray;

pub use autostart::{is_autostart_enabled, reconcile_autostart_path, set_autostart};
pub use dpi::enable_per_monitor_dpi_v2;
pub use error::{from_wide_nul, to_wide_null, PlatformError};
pub use hotkey::{is_hotkey_held, register_hotkey, unregister_hotkey};
pub use input::{attach_parent_console, get_cursor_pos, set_cursor_pos};
pub use ipc::{connect_client_pair, PipeHandle, PipeServerPair};
pub use memory::{current_process_memory, trim_working_set, ProcessMemory};
pub use monitors::enumerate_monitors;
pub use paths::{open_file_in_shell, resolve_config_path};
pub use single_instance::SingleInstanceGuard;
pub use tray::{
    TrayIcon, CMD_AUTOSTART, CMD_EDIT, CMD_EXIT, CMD_OPEN_CONFIG, CMD_PIN, CMD_RELOAD_CONFIG,
    CMD_RESET_LAYOUT, CMD_TOGGLE,
};
