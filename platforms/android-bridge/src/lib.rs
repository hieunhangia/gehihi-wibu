pub mod device_control;
pub mod ffi;
pub mod ports;
pub mod runtime;

#[cfg(target_os = "android")]
pub mod jni_init;

uniffi::setup_scaffolding!();

pub use ffi::{
    AndroidBatteryInfo, AndroidBridgeEvent, AndroidBrightnessInfo, AndroidClickNodeResult,
    AndroidConnectivityInfo, AndroidGroundingResult, AndroidHostCallback, AndroidInstalledAppInfo,
    AndroidLaunchedAppInfo, AndroidSessionConfig, AndroidSnapshotData, AndroidSystemStatus,
    AndroidToolsEnableConfig, AndroidUiBounds, AndroidUiNodeInfo, AndroidUiStatus,
    AndroidUiTreeSnapshot, AndroidVoiceFxConfig, AndroidVolumeInfo, BridgeError,
};
pub use runtime::AndroidRuntime;
