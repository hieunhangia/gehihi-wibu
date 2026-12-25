//! Native Windows platform adapter (Win32 SendInput, Clipboard, xcap, WMI/WASAPI, DPI, cursor).

pub mod dpi;
pub mod input;
pub mod screen;

#[cfg(target_os = "windows")]
pub mod control;
#[cfg(target_os = "windows")]
pub mod cursor;
#[cfg(target_os = "windows")]
pub mod system;

pub use dpi::init_windows_dpi_awareness;

#[cfg(target_os = "windows")]
use std::sync::Arc;

#[cfg(target_os = "windows")]
use platform_desktop_common::control::DesktopControlPorts;
#[cfg(target_os = "windows")]
use platform_ports::{
    ClipboardPort, KeyboardPort, PointerPort, ScreenSnapshotPort, SystemControlPort, TextTyper,
};

#[cfg(target_os = "windows")]
pub use control::{WindowsPointer, WindowsSnapshot};
#[cfg(target_os = "windows")]
pub use cursor::{PlatformPointerProbe, start_native_poller};
#[cfg(target_os = "windows")]
pub use input::{WindowsClipboard, WindowsKeyboard, WindowsTyper};
#[cfg(target_os = "windows")]
pub use screen::WindowsCaptureHandle;
#[cfg(target_os = "windows")]
pub use system::WindowsSystemControl;

#[cfg(target_os = "windows")]
pub fn create_control_ports() -> DesktopControlPorts {
    let clipboard = Arc::new(WindowsClipboard);
    let keyboard = Arc::new(WindowsKeyboard);
    let typer = Arc::new(WindowsTyper::new());
    let pointer = Arc::new(WindowsPointer);
    let snapshot = Arc::new(WindowsSnapshot);
    DesktopControlPorts {
        typer: typer as Arc<dyn TextTyper>,
        keyboard: keyboard as Arc<dyn KeyboardPort>,
        clipboard: clipboard as Arc<dyn ClipboardPort>,
        pointer: pointer as Arc<dyn PointerPort>,
        snapshot: snapshot as Arc<dyn ScreenSnapshotPort>,
    }
}

#[cfg(target_os = "windows")]
pub fn create_system_control() -> Arc<dyn SystemControlPort> {
    Arc::new(WindowsSystemControl)
}
