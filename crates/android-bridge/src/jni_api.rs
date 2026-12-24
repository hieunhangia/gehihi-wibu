use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Once, OnceLock};

use anyhow::{Result, bail};
use bytes::Bytes;
use jni::objects::{GlobalRef, JByteArray, JObject, JString, JValue};
use jni::sys::{JNI_FALSE, JNI_TRUE, jboolean, jstring};
use jni::{JNIEnv, JavaVM};

use crate::ports::HostBridge;
use crate::protocol::AndroidSessionConfig;
use crate::runtime::AndroidRuntime;

static RUNTIME: OnceLock<AndroidRuntime> = OnceLock::new();
static ANDROID_INIT: Once = Once::new();

struct JniHostBridge {
    vm: JavaVM,
    callback: GlobalRef,
}

impl HostBridge for JniHostBridge {
    fn invoke(&self, request_json: &str) -> Result<String> {
        let mut env = self
            .vm
            .attach_current_thread()
            .map_err(|e| anyhow::anyhow!("JNI attach_current_thread failed: {e}"))?;

        env.with_local_frame(16, |env| -> Result<String> {
            let j_req = env
                .new_string(request_json)
                .map_err(|e| anyhow::anyhow!("JNI new_string failed: {e}"))?;

            let call_res = env.call_method(
                self.callback.as_obj(),
                "dispatchHostRequest",
                "(Ljava/lang/String;)Ljava/lang/String;",
                &[JValue::Object(&j_req)],
            );

            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_clear();
                bail!("Java exception thrown in dispatchHostRequest");
            }

            let j_val =
                call_res.map_err(|e| anyhow::anyhow!("JNI dispatchHostRequest failed: {e}"))?;
            let obj = j_val
                .l()
                .map_err(|e| anyhow::anyhow!("JNI dispatchHostRequest returned non-object: {e}"))?;
            if obj.is_null() {
                bail!("dispatchHostRequest returned null");
            }

            let j_str = JString::from(obj);
            let rust_str = env
                .get_string(&j_str)
                .map_err(|e| anyhow::anyhow!("JNI get_string failed: {e}"))?;
            Ok(rust_str.into())
        })
    }

    fn emit_event(&self, event_json: &str) {
        let mut env = match self.vm.attach_current_thread() {
            Ok(env) => env,
            Err(err) => {
                tracing::warn!(error = %err, "JNI attach_current_thread failed in emit_event");
                return;
            }
        };

        let res: Result<()> = env.with_local_frame(16, |env| {
            let j_ev = env
                .new_string(event_json)
                .map_err(|e| anyhow::anyhow!("JNI new_string failed in emit_event: {e}"))?;

            if let Err(err) = env.call_method(
                self.callback.as_obj(),
                "onSessionEvent",
                "(Ljava/lang/String;)V",
                &[JValue::Object(&j_ev)],
            ) {
                tracing::warn!(error = %err, "JNI onSessionEvent call failed");
            }

            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_clear();
                tracing::warn!("Java exception thrown in onSessionEvent");
            }

            Ok(())
        });

        if let Err(err) = res {
            tracing::warn!(error = %err, "emit_event local frame failed");
        }
    }
}

fn result_to_jstring(env: &mut JNIEnv<'_>, res: Result<()>) -> jstring {
    match res {
        Ok(()) => match env.new_string("") {
            Ok(js) => js.into_raw(),
            Err(_) => std::ptr::null_mut(),
        },
        Err(err) => match env.new_string(format!("{err:#}")) {
            Ok(js) => js.into_raw(),
            Err(_) => std::ptr::null_mut(),
        },
    }
}

fn error_jstring(env: &mut JNIEnv<'_>, msg: &str) -> jstring {
    match env.new_string(msg) {
        Ok(js) => js.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

fn get_rust_string(env: &mut JNIEnv<'_>, s: &JString<'_>) -> Result<String> {
    let jstr = env
        .get_string(s)
        .map_err(|e| anyhow::anyhow!("JNI get_string failed: {e}"))?;
    Ok(jstr.into())
}

fn get_runtime() -> Result<&'static AndroidRuntime> {
    RUNTIME
        .get()
        .ok_or_else(|| anyhow::anyhow!("NativeBridge has not been initialized"))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_gehihiwibu_android_bridge_NativeBridge_nativeInit(
    env: JNIEnv<'_>,
    _class: JObject<'_>,
    app_context: JObject<'_>,
    host_callback: JObject<'_>,
) -> jboolean {
    let res = catch_unwind(AssertUnwindSafe(|| -> Result<()> {
        if RUNTIME.get().is_some() {
            return Ok(());
        }

        let vm = env
            .get_java_vm()
            .map_err(|e| anyhow::anyhow!("get_java_vm failed: {e}"))?;
        let callback = env
            .new_global_ref(host_callback)
            .map_err(|e| anyhow::anyhow!("new_global_ref(host_callback) failed: {e}"))?;
        let context_ref = env
            .new_global_ref(app_context)
            .map_err(|e| anyhow::anyhow!("new_global_ref(app_context) failed: {e}"))?;

        ANDROID_INIT.call_once(|| {
            let leaked = Box::new(context_ref);
            let ctx_ptr = leaked.as_raw().cast();
            Box::leak(leaked);
            unsafe {
                ndk_context::initialize_android_context(vm.get_java_vm_pointer().cast(), ctx_ptr);
            }

            let layer = tracing_android::layer("gehihi-wibu").ok();
            if let Some(android_layer) = layer {
                use tracing_subscriber::layer::SubscriberExt;
                use tracing_subscriber::util::SubscriberInitExt;
                let _ = tracing_subscriber::registry()
                    .with(android_layer)
                    .try_init();
            }
        });

        let host = Arc::new(JniHostBridge { vm, callback });
        let runtime = AndroidRuntime::new(host)?;
        let _ = RUNTIME.set(runtime);
        Ok(())
    }));

    match res {
        Ok(Ok(())) => JNI_TRUE,
        Ok(Err(err)) => {
            tracing::error!(error = %err, "nativeInit failed");
            JNI_FALSE
        }
        Err(_) => JNI_FALSE,
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_gehihiwibu_android_bridge_NativeBridge_nativeStartSession(
    mut env: JNIEnv<'_>,
    _class: JObject<'_>,
    config_json: JString<'_>,
) -> jstring {
    let res = catch_unwind(AssertUnwindSafe(|| -> Result<()> {
        let rt = get_runtime()?;
        let raw = get_rust_string(&mut env, &config_json)?;
        let cfg: AndroidSessionConfig =
            serde_json::from_str(&raw).map_err(|e| anyhow::anyhow!("invalid config JSON: {e}"))?;
        rt.start_session(cfg)
    }));

    match res {
        Ok(inner) => result_to_jstring(&mut env, inner),
        Err(_) => error_jstring(&mut env, "panic in nativeStartSession"),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_gehihiwibu_android_bridge_NativeBridge_nativeStopSession(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(rt) = RUNTIME.get() {
            rt.stop_session();
        }
    }));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_gehihiwibu_android_bridge_NativeBridge_nativeIsRunning(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
) -> jboolean {
    let res = catch_unwind(AssertUnwindSafe(|| {
        RUNTIME.get().is_some_and(AndroidRuntime::is_running)
    }));
    match res {
        Ok(true) => JNI_TRUE,
        _ => JNI_FALSE,
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_gehihiwibu_android_bridge_NativeBridge_nativeSetMicMuted(
    mut env: JNIEnv<'_>,
    _class: JObject<'_>,
    muted: jboolean,
) -> jstring {
    let res = catch_unwind(AssertUnwindSafe(|| -> Result<()> {
        let rt = get_runtime()?;
        rt.set_mic_muted(muted != JNI_FALSE)
    }));

    match res {
        Ok(inner) => result_to_jstring(&mut env, inner),
        Err(_) => error_jstring(&mut env, "panic in nativeSetMicMuted"),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_gehihiwibu_android_bridge_NativeBridge_nativeSetScreenActive(
    mut env: JNIEnv<'_>,
    _class: JObject<'_>,
    active: jboolean,
) -> jstring {
    let res = catch_unwind(AssertUnwindSafe(|| -> Result<()> {
        let rt = get_runtime()?;
        rt.set_screen_active(active != JNI_FALSE)
    }));

    match res {
        Ok(inner) => result_to_jstring(&mut env, inner),
        Err(_) => error_jstring(&mut env, "panic in nativeSetScreenActive"),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_gehihiwibu_android_bridge_NativeBridge_nativeSendVideoFrame(
    mut env: JNIEnv<'_>,
    _class: JObject<'_>,
    mime_type: JString<'_>,
    data: JByteArray<'_>,
) -> jboolean {
    let res = catch_unwind(AssertUnwindSafe(|| -> Result<bool> {
        let rt = get_runtime()?;
        let mime = get_rust_string(&mut env, &mime_type)?;
        let bytes = env
            .convert_byte_array(&data)
            .map_err(|e| anyhow::anyhow!("JNI convert_byte_array failed: {e}"))?;
        rt.send_video_frame(&mime, Bytes::from(bytes))
    }));

    match res {
        Ok(Ok(true)) => JNI_TRUE,
        _ => JNI_FALSE,
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_gehihiwibu_android_bridge_NativeBridge_nativeSendText(
    mut env: JNIEnv<'_>,
    _class: JObject<'_>,
    text: JString<'_>,
) -> jstring {
    let res = catch_unwind(AssertUnwindSafe(|| -> Result<()> {
        let rt = get_runtime()?;
        let text = get_rust_string(&mut env, &text)?;
        rt.send_text(text)
    }));

    match res {
        Ok(inner) => result_to_jstring(&mut env, inner),
        Err(_) => error_jstring(&mut env, "panic in nativeSendText"),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_gehihiwibu_android_bridge_NativeBridge_nativeCancelActiveTools(
    mut env: JNIEnv<'_>,
    _class: JObject<'_>,
) -> jstring {
    let res = catch_unwind(AssertUnwindSafe(|| -> Result<()> {
        let rt = get_runtime()?;
        rt.cancel_active_tools()
    }));

    match res {
        Ok(inner) => result_to_jstring(&mut env, inner),
        Err(_) => error_jstring(&mut env, "panic in nativeCancelActiveTools"),
    }
}
