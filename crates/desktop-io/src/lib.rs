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
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, PROCESS_PER_MONITOR_DPI_AWARE,
                SetProcessDpiAwareness, SetProcessDpiAwarenessContext,
            };

            // SAFETY: Calling `SetProcessDpiAwarenessContext` once during startup with the
            // predefined Per-Monitor v2 context constant is safe and has no pointer arguments.
            let ok = unsafe {
                SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            };
            if ok == 0 {
                // SAFETY: Fallback for older Windows builds; safe to invoke once with the
                // predefined `PROCESS_PER_MONITOR_DPI_AWARE` enum value.
                let hr = unsafe { SetProcessDpiAwareness(PROCESS_PER_MONITOR_DPI_AWARE) };
                if hr < 0 {
                    tracing::debug!(
                        hresult = format_args!("{hr:#010X}"),
                        "SetProcessDpiAwareness fallback did not succeed (may already be set)"
                    );
                }
            }
        });
    }
}
