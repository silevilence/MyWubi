//! Android native module; protocol rules remain in core_engine.
pub use core_engine::ffi::PROTOCOL_VERSION;
mod shortcut_clock;
static PERSONAL_CAPTURE: std::sync::OnceLock<personal_input::capture_endpoint::Endpoint> =
    std::sync::OnceLock::new();
static PERSONAL_PREDICTOR: std::sync::OnceLock<Option<personal_input::predictor::Predictor>> =
    std::sync::OnceLock::new();
static SAMPLE_PREDICTOR: std::sync::OnceLock<Option<personal_input::predictor::Predictor>> =
    std::sync::OnceLock::new();
static PERSONAL_LEARNING: std::sync::OnceLock<Option<personal_input::background::Worker>> =
    std::sync::OnceLock::new();

#[no_mangle]
pub extern "system" fn Java_org_mywubi_NativeBridge_personalRuntime(
    env: JNIEnv,
    _class: JClass,
    request: JByteArray,
) -> jbyteArray {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if env.get_array_length(&request).ok()? > 65536 {
            return None;
        }
        let bytes = env.convert_byte_array(&request).ok()?;
        let request: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        let predictor = if request["preview"].as_bool() == Some(true) {
            &SAMPLE_PREDICTOR
        } else {
            &PERSONAL_PREDICTOR
        };
        let mut timing = None;
        let value = match request["op"].as_str()? {
            "Warm" => {
                let store = personal_input::store::Store::beside_config(std::path::Path::new(
                    request["config"].as_str()?,
                ))
                .ok()?;
                serde_json::json!(personal_input::predictor::warm(store.root).is_ok())
            }
            "Learning" => {
                let worker = PERSONAL_LEARNING
                    .get_or_init(|| personal_input::background::Worker::new().ok())
                    .as_ref()?;
                worker.update(
                    std::path::PathBuf::from(request["config"].as_str()?),
                    request["allowed"].as_bool()?,
                    request["busy"].as_bool()?,
                );
                serde_json::to_value(worker.status()).ok()?
            }
            "Submit" => {
                let worker = predictor
                    .get_or_init(|| personal_input::predictor::Predictor::new().ok())
                    .as_ref()?;
                worker.submit_filtered(
                    std::path::PathBuf::from(request["root"].as_str()?),
                    serde_json::from_value(request["request"].clone()).ok()?,
                    request["right"].as_str().map(str::to_owned),
                    request["minimum"].as_u64().unwrap_or_default().min(100) as u8,
                );
                serde_json::Value::Null
            }
            "Poll" => {
                let worker = predictor
                    .get_or_init(|| personal_input::predictor::Predictor::new().ok())
                    .as_ref()?;
                let done = worker.take_timed(serde_json::from_value(request["key"].clone()).ok()?);
                serde_json::to_value(done.map(|d| {
                    timing = Some(d.timing);
                    d.result
                }))
                .ok()?
            }
            "Invalidate" => {
                if let Some(Some(worker)) = predictor.get() {
                    worker.invalidate();
                }
                serde_json::Value::Null
            }
            _ => return None,
        };
        let version = predictor
            .get()
            .and_then(|p| p.as_ref())
            .and_then(|p| p.version());
        env.byte_array_from_slice(
            &serde_json::to_vec(
                &serde_json::json!({"ok":true,"value":value,"model_version":version,"timing":timing}),
            )
            .ok()?,
        )
        .ok()
        .map(|a| a.into_raw())
    }));
    result.ok().flatten().unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_org_mywubi_NativeBridge_personalManage(
    env: JNIEnv,
    _class: JClass,
    request: JByteArray,
) -> jbyteArray {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if env.get_array_length(&request).ok()? > 65536 {
            return None;
        }
        let bytes = env.convert_byte_array(&request).ok()?;
        env.byte_array_from_slice(&personal_input::api::exchange(&bytes))
            .ok()
            .map(|a| a.into_raw())
    }));
    result.ok().flatten().unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_org_mywubi_NativeBridge_personalCapture(
    env: JNIEnv,
    _class: JClass,
    request: JByteArray,
) -> jbyteArray {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if env.get_array_length(&request).ok()? > 65536 {
            return None;
        }
        let bytes = env.convert_byte_array(&request).ok()?;
        let reply = PERSONAL_CAPTURE
            .get_or_init(Default::default)
            .exchange(&bytes);
        env.byte_array_from_slice(&reply).ok().map(|a| a.into_raw())
    }));
    result.ok().flatten().unwrap_or(std::ptr::null_mut())
}
static INFERENCE: std::sync::OnceLock<model_input::service::Endpoint> = std::sync::OnceLock::new();
static DOWNLOADS: std::sync::OnceLock<model_input::download_manager::DownloadManager> =
    std::sync::OnceLock::new();

use jni::{
    objects::{JByteArray, JClass, JString},
    sys::{jbyteArray, jint},
    JNIEnv,
};

#[no_mangle]
pub extern "system" fn Java_org_mywubi_NativeBridge_modelDownloads(
    mut env: JNIEnv,
    _class: JClass,
    request: JByteArray,
) -> jbyteArray {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if env.get_array_length(&request).ok()? > 65536 {
            return None;
        }
        let bytes = env.convert_byte_array(&request).ok()?;
        let reply = DOWNLOADS.get_or_init(Default::default).exchange(&bytes);
        env.byte_array_from_slice(&reply).ok().map(|a| a.into_raw())
    }));
    match result {
        Ok(Some(array)) => array,
        _ => {
            if !env.exception_check().unwrap_or(true) {
                let _ = env.throw_new(
                    "java/lang/IllegalArgumentException",
                    "download control failed",
                );
            }
            std::ptr::null_mut()
        }
    }
}

/// Called on a background thread with the app-selected, verified runtime path.
#[no_mangle]
pub extern "system" fn Java_org_mywubi_NativeBridge_probeOnnx(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
    platform: JString,
) -> jni::sys::jboolean {
    #[cfg(feature = "onnx")]
    return std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let path: String = env.get_string(&path).ok()?.into();
        model_input::onnx::initialize_runtime(std::path::Path::new(&path)).ok()?;
        model_input::android_npu::activate_platform(env.get_string(&platform).ok()?.into());
        Some(())
    }))
    .ok()
    .flatten()
    .is_some() as _;
    #[cfg(not(feature = "onnx"))]
    {
        let _ = (&mut env, path, platform);
        0
    }
}

#[cfg(target_os = "android")]
mod nnapi;

#[no_mangle]
pub extern "system" fn Java_org_mywubi_NativeBridge_configureHexagon(
    mut env: JNIEnv,
    _: JClass,
    lib: JString,
    dsp: JString,
    identity: JString,
) {
    #[cfg(all(target_os = "android", target_arch = "aarch64", feature = "llama"))]
    if let (Ok(lib), Ok(dsp), Ok(identity)) = (
        env.get_string(&lib),
        env.get_string(&dsp),
        env.get_string(&identity),
    ) {
        model_input::hexagon::configure(lib.into(), dsp.into(), identity.into());
    }
    #[cfg(not(all(target_os = "android", target_arch = "aarch64", feature = "llama")))]
    let _ = (&mut env, lib, dsp, identity);
}

#[cfg(all(target_os = "android", target_arch = "aarch64", feature = "llama"))]
#[no_mangle]
/// # Safety
/// Called only by the pinned APK helper with a live ggml registry and profiling counter.
pub unsafe extern "C" fn mywubi_hexagon_worker(
    reg: *mut std::ffi::c_void,
    count: extern "C" fn() -> u64,
) -> i32 {
    i32::from(unsafe { model_input::hexagon::serve(reg, count) }.is_err())
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_mywubi_NativeBridge_nnapiDevices(
    env: JNIEnv,
    _: JClass,
) -> jni::sys::jstring {
    let report = match nnapi::devices() {
        Ok(devices) => serde_json::json!({"devices":devices}),
        Err(error) => serde_json::json!({"error":error}),
    };
    env.new_string(report.to_string())
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_org_mywubi_NativeBridge_hasNnapiProvider(
    _: JNIEnv,
    _: JClass,
) -> jni::sys::jboolean {
    #[cfg(feature = "onnx")]
    return model_input::onnx::has_nnapi_provider() as _;
    #[cfg(not(feature = "onnx"))]
    0
}

/// A translated Android process may run a different ABI from the device's preferred ABI.
#[no_mangle]
pub extern "system" fn Java_org_mywubi_NativeBridge_runtimeAbi(
    env: JNIEnv,
    _class: JClass,
) -> jni::sys::jstring {
    let abi = match std::env::consts::ARCH {
        "aarch64" => "arm64-v8a",
        arch => arch,
    };
    env.new_string(abi)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// Protocol is carried in byte arrays: standard UTF-8, never JNI Modified UTF-8.
#[no_mangle]
pub extern "system" fn Java_org_mywubi_NativeBridge_version(_env: JNIEnv, _class: JClass) -> jint {
    PROTOCOL_VERSION as jint
}

/// Separate short-lived registry lock; native inference never holds the core lock.
#[no_mangle]
pub extern "system" fn Java_org_mywubi_NativeBridge_inference(
    mut env: JNIEnv,
    _class: JClass,
    request: JByteArray,
) -> jbyteArray {
    inference_exchange(&mut env, request, &INFERENCE)
}

#[no_mangle]
pub extern "system" fn Java_org_mywubi_NativeBridge_previewInference(
    mut env: JNIEnv,
    _class: JClass,
    request: JByteArray,
) -> jbyteArray {
    static PREVIEW: std::sync::OnceLock<model_input::service::Endpoint> =
        std::sync::OnceLock::new();
    inference_exchange(&mut env, request, &PREVIEW)
}

fn inference_exchange(
    env: &mut JNIEnv,
    request: JByteArray,
    endpoint: &std::sync::OnceLock<model_input::service::Endpoint>,
) -> jbyteArray {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if env.get_array_length(&request).ok()? > 65536 {
            return None;
        }
        let bytes = env.convert_byte_array(&request).ok()?;
        let response = endpoint.get_or_init(Default::default).exchange(&bytes);
        env.byte_array_from_slice(&response)
            .ok()
            .map(|a| a.into_raw())
    }));
    match result {
        Ok(Some(array)) => array,
        _ => {
            if !env.exception_check().unwrap_or(true) {
                let _ = env.throw_new(
                    "java/lang/IllegalArgumentException",
                    "inference transport failed",
                );
            }
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_org_mywubi_NativeBridge_modelPackages(
    mut env: JNIEnv,
    _class: JClass,
    request: JByteArray,
) -> jbyteArray {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if env.get_array_length(&request).ok()? > 64 * 1024 {
            return None;
        }
        let bytes = env.convert_byte_array(&request).ok()?;
        env.byte_array_from_slice(&model_input::catalog::exchange(&bytes))
            .ok()
            .map(|a| a.into_raw())
    }));
    match result {
        Ok(Some(array)) => array,
        _ => {
            if !env.exception_check().unwrap_or(true) {
                let _ = env.throw_new(
                    "java/lang/IllegalArgumentException",
                    "model catalog transport failed",
                );
            }
            std::ptr::null_mut()
        }
    }
}

/// JNI owns local references; returned arrays are copied into JVM memory.
#[no_mangle]
pub extern "system" fn Java_org_mywubi_NativeBridge_exchange(
    mut env: JNIEnv,
    _class: JClass,
    request: JByteArray,
) -> jbyteArray {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let len = env.get_array_length(&request).map_err(|e| e.to_string())?;
        if len as usize > core_engine::ffi::MAX_REQUEST {
            return Err("request too large".to_owned());
        }
        let bytes = env
            .convert_byte_array(&request)
            .map_err(|e| e.to_string())?;
        let clock = std::sync::Arc::new(shortcut_clock::AndroidClock(
            env.get_java_vm().map_err(|e| e.to_string())?,
        ));
        env.byte_array_from_slice(&core_engine::ffi::call_with_clock(&bytes, clock))
            .map(|a| a.into_raw())
            .map_err(|e| e.to_string())
    }));
    match result {
        Ok(Ok(array)) => array,
        _ => {
            // Preserve a pending JVM exception (including OOM), never replace it.
            if !env.exception_check().unwrap_or(true) {
                let _ = env.throw_new(
                    "java/lang/IllegalArgumentException",
                    "native protocol transport failed",
                );
            }
            std::ptr::null_mut()
        }
    }
}

/// Explicit samples run independently of the live IME endpoint and input registry.
#[no_mangle]
pub extern "system" fn Java_org_mywubi_NativeBridge_modelTrial(
    mut env: JNIEnv,
    _class: JClass,
    request: JByteArray,
) -> jbyteArray {
    trial_exchange(&mut env, request, model_input::trial::exchange)
}

#[no_mangle]
pub extern "system" fn Java_org_mywubi_NativeBridge_npuTrial(
    mut env: JNIEnv,
    _: JClass,
    request: JByteArray,
) -> jbyteArray {
    #[cfg(feature = "onnx")]
    return trial_exchange(&mut env, request, model_input::android_npu::exchange);
    #[cfg(not(feature = "onnx"))]
    return trial_exchange(&mut env, request, |_| {
        br#"{"ok":false,"error":"NNAPI_ADAPTER_MISSING"}"#.to_vec()
    });
}

fn trial_exchange(env: &mut JNIEnv, request: JByteArray, run: fn(&[u8]) -> Vec<u8>) -> jbyteArray {
    static TRIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if env.get_array_length(&request).ok()? > 65536 {
            return None;
        }
        let bytes = env.convert_byte_array(&request).ok()?;
        let reply = match TRIAL.try_lock() {
            Ok(_guard) => run(&bytes),
            Err(_) => br#"{"ok":false,"error":"Another trial is running"}"#.to_vec(),
        };
        env.byte_array_from_slice(&reply).ok().map(|a| a.into_raw())
    }));
    match result {
        Ok(Some(array)) => array,
        _ => {
            if !env.exception_check().unwrap_or(true) {
                let _ = env.throw_new(
                    "java/lang/IllegalArgumentException",
                    "model trial transport failed",
                );
            }
            std::ptr::null_mut()
        }
    }
}
#[no_mangle]
pub extern "system" fn Java_org_mywubi_NativeBridge_modelGuide(
    env: JNIEnv,
    _class: JClass,
) -> jni::sys::jstring {
    env.new_string(model_input::trial::GUIDE)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}
