use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use live_session::{
    SessionEvent, SessionHandle, StartSessionOptions, ToolRegistry, spawn_session,
    validate_video_frame_bytes,
};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use voice_audio::engine::CaptureEvent;
use voice_audio::{AudioEvent, VoiceAudioEngine};

use crate::device_control::DeviceControlTool;
use crate::ports::{HostBridge, build_platform_ports};
use crate::protocol::{AndroidSessionConfig, BridgeEvent};

const AUDIO_CHANNEL_CAPACITY: usize = 64;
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

fn emit_bridge_event(host: &Arc<dyn HostBridge>, event: &BridgeEvent) {
    match serde_json::to_string(event) {
        Ok(json) => host.emit_event(&json),
        Err(err) => tracing::warn!(error = %err, "Failed to serialize BridgeEvent"),
    }
}

async fn stop_audio_engine(audio: &Arc<Mutex<Option<VoiceAudioEngine>>>) {
    let engine = audio.lock().ok().and_then(|mut guard| guard.take());
    if let Some(engine) = engine {
        let _ = tokio::task::spawn_blocking(move || engine.stop()).await;
    }
}

struct ActiveSession {
    session_gen: u64,
    handle: SessionHandle,
    audio: Arc<Mutex<Option<VoiceAudioEngine>>>,
    audio_capture_task: Option<JoinHandle<()>>,
    audio_event_task: Option<JoinHandle<()>>,
    pump_task: JoinHandle<()>,
    session_task: JoinHandle<()>,
}

pub struct AndroidRuntime {
    rt: Runtime,
    host: Arc<dyn HostBridge>,
    active: Arc<Mutex<Option<ActiveSession>>>,
    next_gen: AtomicU64,
}

impl AndroidRuntime {
    pub fn new(host: Arc<dyn HostBridge>) -> Result<Self> {
        install_rustls_provider();
        let rt = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("android-bridge")
            .enable_all()
            .build()
            .context("failed to build Tokio runtime for AndroidRuntime")?;

        Ok(Self {
            rt,
            host,
            active: Arc::new(Mutex::new(None)),
            next_gen: AtomicU64::new(1),
        })
    }

    pub fn start_session(&self, config: AndroidSessionConfig) -> Result<()> {
        let gemini_cfg = config.to_gemini_config()?;
        let tools_cfg = config.to_common_tools_config()?;
        let audio_cfg = config.to_audio_engine_config()?;
        let guard_config = config.to_session_guard_config()?;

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

        let opts = StartSessionOptions {
            voice_override: None,
            initial_screen_active: config.initial_screen_active,
            greet_on_connect: config.greet_on_connect,
            guard_config,
            tool_policy: None,
            platform_context: Some(live_session::platform_context_for_android().to_string()),
        };

        let _rt_guard = self.rt.enter();

        let (audio_arc, capture_rx, audio_event_rx) = if config.enable_audio {
            let (capture_tx, capture_rx) = mpsc::channel::<CaptureEvent>(AUDIO_CHANNEL_CAPACITY);
            let (audio_event_tx, audio_event_rx) =
                mpsc::channel::<AudioEvent>(AUDIO_CHANNEL_CAPACITY);
            let engine = VoiceAudioEngine::start(audio_cfg, capture_tx, audio_event_tx)?;
            (
                Arc::new(Mutex::new(Some(engine))),
                Some(capture_rx),
                Some(audio_event_rx),
            )
        } else {
            (Arc::new(Mutex::new(None)), None, None)
        };

        let (handle, mut event_rx, session_task) = spawn_session(gemini_cfg, tools, opts);

        let audio_capture_task = capture_rx.map(|mut rx| {
            let cap_handle = handle.clone();
            self.rt.spawn(async move {
                while let Some(ev) = rx.recv().await {
                    match ev {
                        CaptureEvent::Chunk(pcm) => {
                            let _ = cap_handle.try_send_audio_pcm(pcm);
                        }
                        CaptureEvent::StreamEnded => {
                            if cap_handle.send_audio_stream_end().await.is_err() {
                                break;
                            }
                        }
                    }
                }
            })
        });

        let audio_event_task = audio_event_rx.map(|mut rx| {
            let ev_host = Arc::clone(&self.host);
            self.rt.spawn(async move {
                while let Some(ev) = rx.recv().await {
                    match ev {
                        AudioEvent::PlaybackStateChanged(playing) => {
                            emit_bridge_event(&ev_host, &BridgeEvent::PlaybackState { playing });
                        }
                        AudioEvent::BargeInStateChanged(active) => {
                            emit_bridge_event(&ev_host, &BridgeEvent::BargeIn { active });
                        }
                        AudioEvent::Error(message) => {
                            emit_bridge_event(&ev_host, &BridgeEvent::Error { message });
                        }
                        AudioEvent::PlaybackReferenceChunk { .. } => {}
                    }
                }
            })
        });

        let session_gen = self.next_gen.fetch_add(1, Ordering::Relaxed);
        let pump_host = Arc::clone(&self.host);
        let pump_audio = Arc::clone(&audio_arc);
        let pump_active = Arc::clone(&self.active);

        let pump_task = self.rt.spawn(async move {
            let mut emitted_stopped = false;
            while let Some(event) = event_rx.recv().await {
                match &event {
                    SessionEvent::AudioOutput { pcm_data, .. } => {
                        if let Ok(guard) = pump_audio.lock()
                            && let Some(engine) = guard.as_ref()
                        {
                            engine.enqueue_pcm24k(pcm_data);
                        }
                    }
                    SessionEvent::Interrupted => {
                        if let Ok(guard) = pump_audio.lock()
                            && let Some(engine) = guard.as_ref()
                        {
                            engine.interrupt_playback();
                        }
                    }
                    SessionEvent::TurnComplete => {
                        if let Ok(guard) = pump_audio.lock()
                            && let Some(engine) = guard.as_ref()
                        {
                            engine.flush_playback_fx();
                        }
                    }
                    SessionEvent::Stopped => {
                        emitted_stopped = true;
                    }
                    _ => {}
                }

                if let Some(bridge_ev) = BridgeEvent::from_session_event(event) {
                    emit_bridge_event(&pump_host, &bridge_ev);
                }

                if emitted_stopped {
                    break;
                }
            }

            if !emitted_stopped {
                emit_bridge_event(&pump_host, &BridgeEvent::Stopped);
            }

            stop_audio_engine(&pump_audio).await;

            if let Ok(mut guard) = pump_active.lock()
                && guard.as_ref().is_some_and(|s| s.session_gen == session_gen)
            {
                let finished = guard.take();
                if let Some(s) = finished {
                    if let Some(t) = s.audio_capture_task {
                        t.abort();
                    }
                    if let Some(t) = s.audio_event_task {
                        t.abort();
                    }
                }
            }
        });

        *active_guard = Some(ActiveSession {
            session_gen,
            handle,
            audio: audio_arc,
            audio_capture_task,
            audio_event_task,
            pump_task,
            session_task,
        });

        Ok(())
    }

    pub fn stop_session(&self) {
        let taken = self.active.lock().ok().and_then(|mut guard| guard.take());
        let Some(mut session) = taken else {
            return;
        };

        session.handle.request_stop();

        if let Some(t) = session.audio_capture_task.take() {
            t.abort();
        }
        if let Some(t) = session.audio_event_task.take() {
            t.abort();
        }

        let engine = session.audio.lock().ok().and_then(|mut guard| guard.take());

        if tokio::runtime::Handle::try_current().is_err() {
            self.rt.block_on(async move {
                let audio_stop = async move {
                    if let Some(engine) = engine {
                        let _ = tokio::task::spawn_blocking(move || engine.stop()).await;
                    }
                };
                let _ = tokio::time::timeout(STOP_TIMEOUT, async {
                    tokio::join!(audio_stop, &mut session.session_task, &mut session.pump_task)
                })
                .await;
                session.session_task.abort();
                session.pump_task.abort();
            });
        } else {
            session.session_task.abort();
            session.pump_task.abort();
            if let Some(engine) = engine {
                drop(self.rt.spawn_blocking(move || engine.stop()));
            }
        }
    }

    pub fn is_running(&self) -> bool {
        self.active.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    pub fn set_mic_muted(&self, muted: bool) -> Result<()> {
        let audio = {
            let guard = self
                .active
                .lock()
                .map_err(|_| anyhow::anyhow!("AndroidRuntime state lock poisoned"))?;
            let Some(session) = guard.as_ref() else {
                bail!("No active session");
            };
            Arc::clone(&session.audio)
        };

        let guard = audio
            .lock()
            .map_err(|_| anyhow::anyhow!("Audio engine lock poisoned"))?;
        let Some(engine) = guard.as_ref() else {
            bail!("Audio engine is not active");
        };
        engine.set_mic_muted(muted);
        Ok(())
    }

    pub fn set_screen_active(&self, active: bool) -> Result<()> {
        let handle = self.active_handle()?;
        self.rt.block_on(handle.send_screen_state(active))
    }

    pub fn send_video_frame(&self, mime_type: &str, data: Bytes) -> Result<bool> {
        let normalized =
            validate_video_frame_bytes(mime_type, &data).map_err(|e| anyhow::anyhow!(e))?;
        let handle = self.active_handle()?;
        Ok(handle.try_send_video_frame(normalized, data))
    }

    pub fn send_text(&self, text: String) -> Result<()> {
        let handle = self.active_handle()?;
        self.rt.block_on(handle.send_text(text))
    }

    pub fn cancel_active_tools(&self) -> Result<()> {
        let handle = self.active_handle()?;
        self.rt.block_on(handle.cancel_active_tools())
    }

    fn active_handle(&self) -> Result<SessionHandle> {
        let guard = self
            .active
            .lock()
            .map_err(|_| anyhow::anyhow!("AndroidRuntime state lock poisoned"))?;
        guard
            .as_ref()
            .map(|s| s.handle.clone())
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
    use std::sync::atomic::{AtomicBool, Ordering};

    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use tokio::net::TcpListener;
    use tokio::sync::Notify;
    use tokio_tungstenite::accept_async;
    use tokio_tungstenite::tungstenite::Message;

    use super::*;
    use crate::protocol::HostRequest;

    struct RecordingHost {
        requests: Mutex<Vec<HostRequest>>,
        events: Mutex<Vec<BridgeEvent>>,
        ready_notify: Notify,
        stopped_notify: Notify,
    }

    impl RecordingHost {
        fn new() -> Self {
            Self {
                requests: Mutex::new(Vec::new()),
                events: Mutex::new(Vec::new()),
                ready_notify: Notify::new(),
                stopped_notify: Notify::new(),
            }
        }

        fn events(&self) -> Vec<BridgeEvent> {
            self.events.lock().unwrap().clone()
        }

        fn requests(&self) -> Vec<HostRequest> {
            self.requests.lock().unwrap().clone()
        }
    }

    impl HostBridge for RecordingHost {
        fn invoke(&self, request_json: &str) -> Result<String> {
            let req: HostRequest = serde_json::from_str(request_json)?;
            self.requests.lock().unwrap().push(req.clone());
            let resp = match req {
                HostRequest::DeviceOpenSettings { .. } => json!({ "ok": true, "data": {} }),
                HostRequest::GetSystemStatus => json!({
                    "ok": true,
                    "data": {
                        "os": "android",
                        "desktop": null,
                        "brightness": { "percent": 60, "backend": "android" },
                        "volume": { "percent": 45, "muted": false, "backend": "android" },
                        "battery": { "percent": 85, "status": "Discharging" },
                        "connectivity": null
                    }
                }),
                _ => json!({ "ok": true, "data": {} }),
            };
            Ok(resp.to_string())
        }

        fn emit_event(&self, event_json: &str) {
            if let Ok(ev) = serde_json::from_str::<BridgeEvent>(event_json) {
                if matches!(ev, BridgeEvent::Ready { .. }) {
                    self.ready_notify.notify_waiters();
                } else if matches!(ev, BridgeEvent::Stopped) {
                    self.stopped_notify.notify_waiters();
                }
                self.events.lock().unwrap().push(ev);
            }
        }
    }

    async fn spawn_mock_gemini_server(
        listener: TcpListener,
        expect_tools_and_io: bool,
    ) -> (
        Arc<AtomicBool>,
        Arc<AtomicBool>,
        Arc<Mutex<Option<String>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let saw_text = Arc::new(AtomicBool::new(false));
        let saw_video = Arc::new(AtomicBool::new(false));
        let setup_instruction = Arc::new(Mutex::new(None));
        let saw_text_c = Arc::clone(&saw_text);
        let saw_video_c = Arc::clone(&saw_video);
        let setup_instruction_c = Arc::clone(&setup_instruction);

        let task = tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let Ok(ws_stream) = accept_async(stream).await else {
                return;
            };
            let (mut write, mut read) = ws_stream.split();

            // Receive setup
            if let Some(Ok(setup_frame)) = read.next().await
                && let Ok(text) = setup_frame.to_text()
                && let Ok(val) = serde_json::from_str::<Value>(text)
                && let Some(instr) = val
                    .pointer("/setup/systemInstruction/parts/0/text")
                    .and_then(Value::as_str)
            {
                *setup_instruction_c.lock().unwrap() = Some(instr.to_string());
            }

            // Send setupComplete
            let _ = write
                .send(Message::text(json!({ "setupComplete": {} }).to_string()))
                .await;

            if expect_tools_and_io {
                // Trigger two tool calls: device_control.open_settings & system_control.get_status
                let _ = write
                    .send(Message::text(
                        json!({
                            "toolCall": {
                                "functionCalls": [
                                    {
                                        "id": "call-settings",
                                        "name": "device_control",
                                        "args": { "action": "open_settings", "settings_target": "wifi" }
                                    },
                                    {
                                        "id": "call-status",
                                        "name": "system_control",
                                        "args": { "action": "get_status" }
                                    }
                                ]
                            }
                        })
                        .to_string(),
                    ))
                    .await;

                let mut seen_tool_responses = 0usize;
                while let Some(Ok(frame)) = read.next().await {
                    let Ok(text) = frame.to_text() else {
                        continue;
                    };
                    let Ok(val) = serde_json::from_str::<Value>(text) else {
                        continue;
                    };
                    if let Some(arr) = val
                        .pointer("/toolResponse/functionResponses")
                        .and_then(Value::as_array)
                    {
                        seen_tool_responses += arr.len();
                    }
                    if val.pointer("/realtimeInput/text").and_then(Value::as_str)
                        == Some("hello from android")
                    {
                        saw_text_c.store(true, Ordering::Release);
                    }
                    if val
                        .pointer("/realtimeInput/video/mimeType")
                        .and_then(Value::as_str)
                        == Some("image/jpeg")
                    {
                        saw_video_c.store(true, Ordering::Release);
                    }
                    if seen_tool_responses >= 2
                        && saw_text_c.load(Ordering::Acquire)
                        && saw_video_c.load(Ordering::Acquire)
                    {
                        break;
                    }
                }
            } else {
                // Wait briefly for close
                let _ = read.next().await;
            }
        });

        (saw_text, saw_video, setup_instruction, task)
    }

    fn make_config(ws_url: String) -> AndroidSessionConfig {
        serde_json::from_value(json!({
            "gemini_api_key": "test-key",
            "gemini_ws_url": ws_url,
            "greet_on_connect": false,
            "enable_audio": false,
            "enable_session_resumption": false
        }))
        .unwrap()
    }

    #[test]
    fn runtime_end_to_end_tools_io_stop_and_restart() {
        let host = Arc::new(RecordingHost::new());
        let rt = AndroidRuntime::new(Arc::clone(&host) as Arc<dyn HostBridge>).unwrap();

        assert!(!rt.is_running());
        rt.stop_session(); // safe no-op when idle
        assert!(rt.send_text("nope".to_string()).is_err());
        assert!(rt.set_mic_muted(true).is_err());
        assert!(rt.set_screen_active(false).is_err());
        assert!(rt.cancel_active_tools().is_err());

        // Bind mock server #1
        let listener1 = rt.rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let addr1 = listener1.local_addr().unwrap();
        let (saw_text, saw_video, setup_instruction, server1) =
            rt.rt.block_on(spawn_mock_gemini_server(listener1, true));

        rt.start_session(make_config(format!("ws://{addr1}")))
            .unwrap();
        assert!(rt.is_running());
        // Double start rejected
        assert!(
            rt.start_session(make_config(format!("ws://{addr1}")))
                .is_err()
        );
        // Mic mute fails clearly when audio disabled
        assert!(rt.set_mic_muted(true).is_err());

        // Wait for Ready event
        rt.rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), host.ready_notify.notified())
                .await
                .expect("timed out waiting for Ready event");
        });

        // Invalid video frame rejected cleanly
        assert!(
            rt.send_video_frame("image/gif", Bytes::from_static(b"bad"))
                .is_err()
        );

        rt.send_text("hello from android".to_string()).unwrap();
        assert!(
            rt.send_video_frame("image/jpeg", Bytes::from_static(b"fake-jpg"))
                .unwrap()
        );

        rt.rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), server1)
                .await
                .expect("server1 timed out")
                .unwrap();
        });

        assert!(saw_text.load(Ordering::Acquire));
        assert!(saw_video.load(Ordering::Acquire));
        let captured_instruction = setup_instruction
            .lock()
            .unwrap()
            .clone()
            .expect("setup frame should include systemInstruction");
        assert!(
            captured_instruction.contains(live_session::ANDROID_PLATFORM_CONTEXT),
            "expected Android platform context in setup systemInstruction"
        );

        let reqs = host.requests();
        assert!(reqs.iter().any(|r| {
            matches!(
                r,
                HostRequest::DeviceOpenSettings { target } if target == "wifi"
            )
        }));
        assert!(reqs.iter().any(|r| matches!(r, HostRequest::GetSystemStatus)));

        rt.stop_session();
        assert!(!rt.is_running());

        let events = host.events();
        assert!(events.iter().any(|e| matches!(e, BridgeEvent::Ready { .. })));
        assert!(events.iter().any(|e| matches!(e, BridgeEvent::Stopped)));

        // Restart works cleanly
        let listener2 = rt.rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let (_t2, _v2, _si2, server2) = rt.rt.block_on(spawn_mock_gemini_server(listener2, false));

        rt.start_session(make_config(format!("ws://{addr2}")))
            .unwrap();
        assert!(rt.is_running());
        rt.stop_session();
        assert!(!rt.is_running());
        let _ = rt.rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(3), server2).await
        });
    }
}
