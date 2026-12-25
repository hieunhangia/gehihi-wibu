//! Minimal JNI entry point exclusively for initializing `ndk_context` (required by `cpal`/Oboe)
//! and Android logcat tracing. All application calls go through typed UniFFI bindings.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Once;

use jni::JNIEnv;
use jni::objects::JObject;
use jni::sys::{JNI_FALSE, JNI_TRUE, jboolean};

static ANDROID_INIT: Once = Once::new();

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_gehihiservant_android_bridge_NativeBridge_nativeInitAndroidContext(
    env: JNIEnv<'_>,
    _class: JObject<'_>,
    app_context: JObject<'_>,
) -> jboolean {
    let res = catch_unwind(AssertUnwindSafe(|| -> anyhow::Result<()> {
        let vm = env
            .get_java_vm()
            .map_err(|e| anyhow::anyhow!("get_java_vm failed: {e}"))?;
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

            if rustls::crypto::CryptoProvider::get_default().is_none() {
                #[allow(deprecated)]
                let _ = rustls::crypto::ring::default_provider().install_default();
            }

            if let Ok(layer) = tracing_android::layer("gehihi-servant") {
                use tracing_subscriber::layer::SubscriberExt;
                use tracing_subscriber::util::SubscriberInitExt;
                let _ = tracing_subscriber::registry().with(layer).try_init();
            }
        });

        Ok(())
    }));

    match res {
        Ok(Ok(())) => JNI_TRUE,
        _ => JNI_FALSE,
    }
}
