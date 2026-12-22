#[cfg(feature = "control")]
pub mod control;
#[cfg(feature = "cursor")]
pub mod cursor;
#[cfg(feature = "screen")]
pub mod screen;
#[cfg(any(feature = "screen", feature = "typing"))]
pub mod token_store;
#[cfg(feature = "typing")]
pub mod typing;

/// Initializes Per-Monitor DPI v2 awareness on Windows (idempotent).
///
/// On non-Windows platforms this is a no-op.
pub fn init_windows_dpi_awareness() {
    #[cfg(all(target_os = "windows", any(feature = "cursor", feature = "typing")))]
    {
        static INIT: std::sync::Once = std::sync::Once::new();
        INIT.call_once(|| {
            use windows_sys::Win32::UI::HiDpi::{
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
            };

            // SAFETY: Calling `SetProcessDpiAwarenessContext` once during startup with the
            // predefined Per-Monitor v2 context constant is safe and has no pointer arguments.
            let ok = unsafe {
                SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            };
            if ok == 0 {
                tracing::debug!(
                    "SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2) returned 0 (may already be set)"
                );
            }
        });
    }
}
