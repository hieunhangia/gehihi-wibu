use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use live_session::{
    PlatformPromptProfile, StartSessionOptions, ToolRegistry, validate_video_frame_bytes,
};
use session_runtime::{LiveVoiceSession, LiveVoiceSessionEvent, LiveVoiceSessionOptions};
use tokio::runtime::{Builder, Runtime};
use tokio::task::JoinHandle;

use crate::device_control::DeviceControlTool;
use crate::ffi::{
    AndroidBridgeEvent, AndroidHostCallback, AndroidSessionConfig, AndroidUiStatus, BridgeError,
};
use crate::ports::build_platform_ports;

const STOP_TIMEOUT: Duration = Duration::from_millis(1500);

static RUSTLS_INIT: Once = Once::new();

fn install_rustls_provider() {
    RUSTLS_INIT.call_once(|| {
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
    });
}

struct ActiveSession {
    session_gen: u64,
    session: Option<LiveVoiceSession>,
    forward_task: JoinHandle<()>,
}

#[derive(uniffi::Object)]
pub struct AndroidRuntime {
    rt: Runtime,
    host: Arc<dyn AndroidHostCallback>,
    active: Arc<Mutex<Option<ActiveSession>>>,
    next_gen: AtomicU64,
}

#[uniffi::export]
impl AndroidRuntime {
    #[uniffi::constructor]
    pub fn new(host: Box<dyn AndroidHostCallback>) -> Result<Arc<Self>, BridgeError> {
        Self::from_arc(Arc::from(host)).map_err(Into::into)
    }

    pub fn start_session(&self, config: AndroidSessionConfig) -> Result<(), BridgeError> {
        self.start_session_inner(config).map_err(Into::into)
    }

    pub fn stop_session(&self) {
        let taken = self.active.lock().ok().and_then(|mut guard| guard.take());
        let Some(mut active) = taken else {
            return;
        };

        let session = active.session.take();
        if let Some(s) = &session {
            s.request_stop();
        }

        if tokio::runtime::Handle::try_current().is_err() {
            self.rt.block_on(async move {
                if let Some(s) = session {
                    s.stop(STOP_TIMEOUT).await;
                }
                let _ = tokio::time::timeout(STOP_TIMEOUT, &mut active.forward_task).await;
                active.forward_task.abort();
            });
        } else {
            active.forward_task.abort();
            if let Some(s) = session {
                drop(self.rt.spawn(async move { s.stop(STOP_TIMEOUT).await }));
            }
            self.host.on_event(AndroidBridgeEvent::Stopped);
        }
    }

    pub fn is_running(&self) -> bool {
        self.active.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    pub fn set_mic_muted(&self, muted: bool) -> Result<(), BridgeError> {
        let ui = {
            let guard = self
                .active
                .lock()
                .map_err(|_| BridgeError::new("AndroidRuntime state lock poisoned"))?;
            let Some(active) = guard.as_ref() else {
                return Err(BridgeError::new("No active session"));
            };
            let Some(session) = active.session.as_ref() else {
                return Err(BridgeError::new("Session is stopping"));
            };
            AndroidUiStatus::from(session.set_mic_muted(muted).map_err(BridgeError::from)?)
        };
        self.host.on_event(AndroidBridgeEvent::UiStateChanged { ui });
        Ok(())
    }

    pub fn set_screen_active(&self, active: bool) -> Result<(), BridgeError> {
        let handle = self.active_handle().map_err(BridgeError::from)?;
        self.rt
            .block_on(handle.send_screen_state(active))
            .map_err(BridgeError::from)?;
        let ui = {
            let guard = self
                .active
                .lock()
                .map_err(|_| BridgeError::new("AndroidRuntime state lock poisoned"))?;
            let Some(active_session) = guard.as_ref() else {
                return Err(BridgeError::new("No active session"));
            };
            let Some(session) = active_session.session.as_ref() else {
                return Err(BridgeError::new("Session is stopping"));
            };
            AndroidUiStatus::from(session.set_screen_active_state(active))
        };
        self.host.on_event(AndroidBridgeEvent::UiStateChanged { ui });
        Ok(())
    }

    pub fn send_video_frame(&self, mime_type: String, data: Vec<u8>) -> Result<bool, BridgeError> {
        let bytes = Bytes::from(data);
        let normalized = validate_video_frame_bytes(&mime_type, &bytes)
            .map_err(BridgeError::new)?;
        let handle = self.active_handle().map_err(BridgeError::from)?;
        Ok(handle.try_send_video_frame(normalized, bytes))
    }

    pub fn send_text(&self, text: String) -> Result<(), BridgeError> {
        let handle = self.active_handle().map_err(BridgeError::from)?;
        self.rt.block_on(handle.send_text(text)).map_err(Into::into)
    }

    pub fn cancel_active_tools(&self) -> Result<(), BridgeError> {
        let handle = self.active_handle().map_err(BridgeError::from)?;
        self.rt
            .block_on(handle.cancel_active_tools())
            .map_err(Into::into)
    }
}

impl AndroidRuntime {
    pub fn from_arc(host: Arc<dyn AndroidHostCallback>) -> Result<Arc<Self>> {
        install_rustls_provider();
        let rt = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("android-bridge")
            .enable_all()
            .build()
            .context("failed to build Tokio runtime for AndroidRuntime")?;

        Ok(Arc::new(Self {
            rt,
            host,
            active: Arc::new(Mutex::new(None)),
            next_gen: AtomicU64::new(1),
        }))
    }

    fn start_session_inner(&self, config: AndroidSessionConfig) -> Result<()> {
        let core_cfg = config.to_core_config();
        let gemini_cfg = core_cfg.to_gemini_config()?;
        let tools_cfg = core_cfg.to_common_tools_config()?;
        let audio_cfg = core_cfg.to_audio_engine_config()?;
        let guard_config = core_cfg.to_session_guard_config()?;

        let mut active_guard = self
            .active
            .lock()
            .map_err(|_| anyhow::anyhow!("AndroidRuntime state lock poisoned"))?;
        if active_guard.is_some() {
            bail!("Session is already running");
        }

        let android_ports = build_platform_ports(Arc::clone(&self.host), config.enable_local_vlm);
        let mut registry = ToolRegistry::new();
        let input_lock = Arc::new(tokio::sync::Mutex::new(()));
        agent_tools::register_common_tools(
            &mut registry,
            Arc::clone(&input_lock),
            &tools_cfg,
            &android_ports.common,
        )?;
        if config.enabled_tools.device_control {
            let mut tool =
                DeviceControlTool::with_exec_lock(android_ports.device_control, input_lock);
            if let Some(snapshot) = android_ports.common.snapshot.clone() {
                tool = tool.with_snapshot(snapshot);
            }
            registry.register(tool)?;
        }
        tracing::info!(tools = ?registry.names(), "Registered Android agent tools");
        let tools = Arc::new(registry);

        let _rt_guard = self.rt.enter();
        let (session, mut event_rx) = LiveVoiceSession::start(LiveVoiceSessionOptions {
            gemini: gemini_cfg,
            audio: audio_cfg,
            enable_audio: config.enable_audio,
            initial_mic_muted: false,
            // Future 3D Avatar on Android: flip to `true` to drive LipSyncAnalyzer.
            emit_playback_reference: false,
            session_options: StartSessionOptions {
                voice_override: None,
                initial_screen_active: config.initial_screen_active,
                greet_on_connect: config.greet_on_connect,
                guard_config,
                tool_policy: None,
                prompt_profile: Some(PlatformPromptProfile::android()),
            },
            tools,
        })?;

        let session_gen = self.next_gen.fetch_add(1, Ordering::Relaxed);
        let fwd_host = Arc::clone(&self.host);
        let fwd_active = Arc::clone(&self.active);

        let forward_task = self.rt.spawn(async move {
            let mut emitted_stopped = false;
            while let Some(event) = event_rx.recv().await {
                match event {
                    LiveVoiceSessionEvent::Ready {
                        model,
                        voice,
                        web_search_enabled,
                    } => fwd_host.on_event(AndroidBridgeEvent::Ready {
                        model,
                        voice,
                        web_search_enabled,
                    }),
                    LiveVoiceSessionEvent::UiStateChanged(snap) => {
                        fwd_host.on_event(AndroidBridgeEvent::UiStateChanged {
                            ui: AndroidUiStatus::from(snap),
                        });
                    }
                    LiveVoiceSessionEvent::ToolError { tool, message } => {
                        fwd_host.on_event(AndroidBridgeEvent::ToolError { tool, message });
                    }
                    LiveVoiceSessionEvent::GoAway { time_left } => {
                        fwd_host.on_event(AndroidBridgeEvent::GoAway { time_left });
                    }
                    LiveVoiceSessionEvent::AudioError(message)
                    | LiveVoiceSessionEvent::Error(message) => {
                        fwd_host.on_event(AndroidBridgeEvent::Error { message });
                    }
                    LiveVoiceSessionEvent::Stopped => {
                        emitted_stopped = true;
                        fwd_host.on_event(AndroidBridgeEvent::Stopped);
                        break;
                    }
                    LiveVoiceSessionEvent::Activity(_)
                    | LiveVoiceSessionEvent::PlaybackChanged(_)
                    | LiveVoiceSessionEvent::BargeInChanged(_)
                    | LiveVoiceSessionEvent::PlaybackReferenceChunk { .. }
                    | LiveVoiceSessionEvent::Interrupted
                    | LiveVoiceSessionEvent::TurnComplete => {}
                }
            }

            if !emitted_stopped {
                fwd_host.on_event(AndroidBridgeEvent::Stopped);
            }

            if let Ok(mut guard) = fwd_active.lock()
                && guard.as_ref().is_some_and(|s| s.session_gen == session_gen)
            {
                let _ = guard.take();
            }
        });

        *active_guard = Some(ActiveSession {
            session_gen,
            session: Some(session),
            forward_task,
        });

        Ok(())
    }

    fn active_handle(&self) -> Result<live_session::SessionHandle> {
        let guard = self
            .active
            .lock()
            .map_err(|_| anyhow::anyhow!("AndroidRuntime state lock poisoned"))?;
        guard
            .as_ref()
            .and_then(|s| s.session.as_ref())
            .map(|s| s.session_handle())
            .ok_or_else(|| anyhow::anyhow!("No active session"))
    }
}

impl Drop for AndroidRuntime {
    fn drop(&mut self) {
        self.stop_session();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;
    use tokio_tungstenite::tungstenite::Message;

    use super::*;
    use crate::ffi::*;

    struct RecordingHost {
        events: Mutex<Vec<AndroidBridgeEvent>>,
        ready_tx: tokio::sync::watch::Sender<bool>,
        stopped_tx: tokio::sync::watch::Sender<bool>,
    }

    impl RecordingHost {
        fn new() -> Self {
            let (ready_tx, _) = tokio::sync::watch::channel(false);
            let (stopped_tx, _) = tokio::sync::watch::channel(false);
            Self {
                events: Mutex::new(Vec::new()),
                ready_tx,
                stopped_tx,
            }
        }
        fn events(&self) -> Vec<AndroidBridgeEvent> {
            self.events.lock().unwrap().clone()
        }
    }

    impl AndroidHostCallback for RecordingHost {
        fn tap(&self, _x: f64, _y: f64, _button: String, _double_click: bool) -> Result<(), BridgeError> { Ok(()) }
        fn scroll(&self, _x: Option<f64>, _y: Option<f64>, _direction: String, _ticks: u32) -> Result<(), BridgeError> { Ok(()) }
        fn drag(&self, _fx: f64, _fy: f64, _tx: f64, _ty: f64) -> Result<(), BridgeError> { Ok(()) }
        fn capture_snapshot(&self, _max_dim: u32, _q: u8) -> Result<AndroidSnapshotData, BridgeError> {
            Err(BridgeError::new("unused"))
        }
        fn ground_screen(&self, _t: String, _c: Option<String>, _m: String, _b: Vec<u8>, _w: u32, _h: u32) -> Result<AndroidGroundingResult, BridgeError> {
            Ok(AndroidGroundingResult { found: false, x: None, y: None, raw_response: None })
        }
        fn type_text(&self, _text: String) -> Result<(), BridgeError> { Ok(()) }
        fn clipboard_get(&self) -> Result<Option<String>, BridgeError> { Ok(None) }
        fn clipboard_set(&self, _text: String) -> Result<(), BridgeError> { Ok(()) }
        fn clipboard_clear(&self) -> Result<(), BridgeError> { Ok(()) }
        fn get_brightness(&self) -> Result<AndroidBrightnessInfo, BridgeError> {
            Ok(AndroidBrightnessInfo { percent: 50, backend: "android".to_string() })
        }
        fn set_brightness(&self, percent: u8) -> Result<AndroidBrightnessInfo, BridgeError> {
            Ok(AndroidBrightnessInfo { percent, backend: "android".to_string() })
        }
        fn get_volume(&self) -> Result<AndroidVolumeInfo, BridgeError> {
            Ok(AndroidVolumeInfo { percent: 40, muted: false, backend: "android".to_string() })
        }
        fn set_volume(&self, percent: u8) -> Result<AndroidVolumeInfo, BridgeError> {
            Ok(AndroidVolumeInfo { percent, muted: false, backend: "android".to_string() })
        }
        fn set_mute(&self, muted: Option<bool>) -> Result<AndroidVolumeInfo, BridgeError> {
            Ok(AndroidVolumeInfo { percent: 40, muted: muted.unwrap_or(true), backend: "android".to_string() })
        }
        fn media_action(&self, _action: String) -> Result<(), BridgeError> { Ok(()) }
        fn get_system_status(&self) -> Result<AndroidSystemStatus, BridgeError> {
            Ok(AndroidSystemStatus {
                os: "android".to_string(),
                desktop: None,
                brightness: None,
                volume: None,
                battery: None,
                connectivity: None,
            })
        }
        fn device_navigate(&self, _action: String) -> Result<(), BridgeError> { Ok(()) }
        fn device_open_app(&self, query: String) -> Result<AndroidLaunchedAppInfo, BridgeError> {
            Ok(AndroidLaunchedAppInfo { package_name: "com.example".to_string(), label: query })
        }
        fn device_list_apps(&self, _filter: Option<String>, _limit: u32) -> Result<Vec<AndroidInstalledAppInfo>, BridgeError> { Ok(vec![]) }
        fn device_open_settings(&self, _target: String) -> Result<(), BridgeError> { Ok(()) }
        fn device_inspect_ui(&self, _query: Option<String>, _max_nodes: u32) -> Result<AndroidUiTreeSnapshot, BridgeError> {
            Ok(AndroidUiTreeSnapshot { snapshot_id: 1, package_name: None, window_count: 1, total_nodes: 0, truncated: false, nodes: vec![] })
        }
        fn device_click_node(&self, _sid: Option<u64>, node_id: Option<u32>, _q: Option<String>, _lc: bool) -> Result<AndroidClickNodeResult, BridgeError> {
            Ok(AndroidClickNodeResult { method: "accessibility".to_string(), node_id, label: None, center_x: 0.5, center_y: 0.5 })
        }
        fn on_event(&self, event: AndroidBridgeEvent) {
            match &event {
                AndroidBridgeEvent::Ready { .. } => {
                    let _ = self.ready_tx.send(true);
                }
                AndroidBridgeEvent::Stopped => {
                    let _ = self.stopped_tx.send(true);
                }
                _ => {}
            }
            self.events.lock().unwrap().push(event);
        }
    }

    #[tokio::test]
    async fn runtime_emits_ready_ui_state_and_android_prompt_without_desktop_contradictions() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let saw_android_prompt = Arc::new(AtomicBool::new(false));
        let saw_prompt_c = Arc::clone(&saw_android_prompt);

        let server = tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else { return };
            let Ok(ws) = accept_async(stream).await else { return };
            let (mut write, mut read) = ws.split();
            if let Some(Ok(msg)) = read.next().await
                && let Ok(text) = msg.to_text()
                && let Ok(val) = serde_json::from_str::<Value>(text)
                && let Some(instr) = val.pointer("/setup/systemInstruction/parts/0/text").and_then(Value::as_str)
            {
                let ok = instr.contains("Android")
                    && instr.contains("inspect_ui")
                    && !instr.contains("máy tính")
                    && !instr.contains("press_hotkey");
                saw_prompt_c.store(ok, Ordering::SeqCst);
            }
            let _ = write.send(Message::text(json!({ "setupComplete": {} }).to_string())).await;
            let _ = read.next().await;
        });

        let host = Arc::new(RecordingHost::new());
        let rt = AndroidRuntime::from_arc(Arc::clone(&host) as Arc<dyn AndroidHostCallback>).unwrap();
        let cfg = AndroidSessionConfig {
            gemini_api_key: "test-key".to_string(),
            gemini_ws_url: Some(format!("ws://{addr}")),
            enable_audio: false,
            greet_on_connect: false,
            ..AndroidSessionConfig::default()
        };
        let mut ready_rx = host.ready_tx.subscribe();
        let mut stopped_rx = host.stopped_tx.subscribe();
        rt.start_session(cfg).unwrap();
        tokio::time::timeout(Duration::from_secs(5), ready_rx.wait_for(|v| *v))
            .await
            .unwrap()
            .unwrap();
        assert!(rt.is_running());
        assert!(saw_android_prompt.load(Ordering::SeqCst));
        assert!(rt.set_mic_muted(true).is_err());

        let rt_for_screen = Arc::clone(&rt);
        tokio::task::spawn_blocking(move || rt_for_screen.set_screen_active(false))
            .await
            .unwrap()
            .unwrap();
        let events_after_screen_off = host.events();
        assert!(events_after_screen_off.iter().any(|e| matches!(
            e,
            AndroidBridgeEvent::UiStateChanged { ui }
                if !ui.screen_active && ui.status_text == "Đang nghe bạn nói..."
        )));

        rt.stop_session();
        tokio::time::timeout(Duration::from_secs(5), stopped_rx.wait_for(|v| *v))
            .await
            .unwrap()
            .unwrap();
        assert!(!rt.is_running());
        assert!(host.events().iter().any(|e| matches!(e, AndroidBridgeEvent::Ready { .. })));
        assert!(host.events().iter().any(|e| matches!(e, AndroidBridgeEvent::UiStateChanged { .. })));
        assert!(host.events().iter().any(|e| matches!(e, AndroidBridgeEvent::Stopped)));
        server.abort();
        let _ = tokio::task::spawn_blocking(move || drop(rt)).await;
    }
}
