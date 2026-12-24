//! In-process C# backend bridge for Tauri.
//!
//! The Rust side loads `hostfxr` (via `nethost`), initializes the .NET runtime from a
//! `*.runtimeconfig.json`, loads the managed backend assembly, and resolves three
//! `[UnmanagedCallersOnly]` entry points (`Invoke`, `Free`, `RegisterEmit`).
//!
//! No TCP/HTTP server is involved: requests are serialized JSON strings passed through
//! a C function pointer and events are pushed back through a single callback.

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::OnceLock;

use netcorehost::hostfxr::AssemblyDelegateLoader;
use netcorehost::pdcstring::PdCString;
use netcorehost::{nethost, pdcstr};
use serde_json::{json, Value};

type InvokeFn = extern "system" fn(*const u8, i32, *mut i32) -> *mut u8;
type FreeFn = extern "system" fn(*mut u8);
type RegisterEmitFn = extern "system" fn(*const c_void);
type EmitCallbackFn = extern "C" fn(*const u8, i32, *const u8, i32);

#[derive(Clone, Copy)]
struct HostApi {
    invoke: InvokeFn,
    free: FreeFn,
    register_emit: RegisterEmitFn,
}

static API: OnceLock<HostApi> = OnceLock::new();
static LOADER: OnceLock<AssemblyDelegateLoader> = OnceLock::new();
static EMIT_CALLBACK: OnceLock<Box<dyn Fn(&str, &str) + Send + Sync>> = OnceLock::new();

/// Configuration for loading the managed backend.
#[derive(Debug, Clone)]
pub struct BridgeOptions {
    /// Directory containing `<assembly>.dll`, `<assembly>.runtimeconfig.json` and deps.
    pub dotnet_dir: PathBuf,
    /// Assembly file stem, e.g. `GameBench.Backend`.
    pub assembly: String,
    /// Assembly-qualified type name holding the entry points,
    /// e.g. `GameBench.Backend.BridgeEntry, GameBench.Backend`.
    pub entry_type: String,
}

impl BridgeOptions {
    pub fn new(
        dotnet_dir: impl Into<PathBuf>,
        assembly: impl Into<String>,
        entry_type: impl Into<String>,
    ) -> Self {
        Self {
            dotnet_dir: dotnet_dir.into(),
            assembly: assembly.into(),
            entry_type: entry_type.into(),
        }
    }
}

/// Creates the in-process .NET bridge. Must be called once before [`invoke`].
///
/// `on_emit` receives events emitted by C# (`BridgeRuntime.Emit`) as `(event_name, payload_json)`.
pub fn initialize<F>(options: BridgeOptions, on_emit: F) -> Result<(), String>
where
    F: Fn(&str, &str) + Send + Sync + 'static,
{
    if API.get().is_some() {
        return Err("tauri-csharp-bridge is already initialized".to_string());
    }

    let runtime_config_path = options
        .dotnet_dir
        .join(format!("{}.runtimeconfig.json", options.assembly));
    let assembly_path = options.dotnet_dir.join(format!("{}.dll", options.assembly));

    if !runtime_config_path.is_file() {
        return Err(format!(
            "managed runtime config not found: {}",
            runtime_config_path.display()
        ));
    }
    if !assembly_path.is_file() {
        return Err(format!(
            "managed assembly not found: {}",
            assembly_path.display()
        ));
    }

    let config_str = runtime_config_path
        .to_str()
        .ok_or_else(|| format!("non-UTF-8 runtime config path: {}", runtime_config_path.display()))?;
    let assembly_str = assembly_path
        .to_str()
        .ok_or_else(|| format!("non-UTF-8 assembly path: {}", assembly_path.display()))?;

    let config_pdc = PdCString::try_from(config_str)
        .map_err(|e| format!("invalid runtime config path: {e}"))?;
    let assembly_pdc = PdCString::try_from(assembly_str)
        .map_err(|e| format!("invalid assembly path: {e}"))?;
    let type_pdc = PdCString::try_from(options.entry_type.as_str())
        .map_err(|e| format!("invalid entry type name: {e}"))?;

    let hostfxr = nethost::load_hostfxr().map_err(|e| format!("failed to load hostfxr: {e}"))?;
    let context = hostfxr
        .initialize_for_runtime_config(&config_pdc)
        .map_err(|e| format!("failed to initialize .NET runtime: {e}"))?;
    let loader = context
        .get_delegate_loader_for_assembly(assembly_pdc)
        .map_err(|e| format!("failed to load managed assembly: {e}"))?;

    let invoke = *loader
        .get_function_with_unmanaged_callers_only::<fn(*const u8, i32, *mut i32) -> *mut u8>(
            &type_pdc,
            pdcstr!("Invoke"),
        )
        .map_err(|e| format!("failed to bind managed method Invoke: {e}"))?;

    let free = *loader
        .get_function_with_unmanaged_callers_only::<fn(*mut u8)>(&type_pdc, pdcstr!("Free"))
        .map_err(|e| format!("failed to bind managed method Free: {e}"))?;

    let register_emit = *loader
        .get_function_with_unmanaged_callers_only::<fn(*const c_void)>(
            &type_pdc,
            pdcstr!("RegisterEmit"),
        )
        .map_err(|e| format!("failed to bind managed method RegisterEmit: {e}"))?;

    let api = HostApi {
        invoke,
        free,
        register_emit,
    };

    let _ = LOADER.set(loader);
    if API.set(api).is_err() {
        return Err("tauri-csharp-bridge is already initialized".to_string());
    }

    EMIT_CALLBACK
        .set(Box::new(on_emit))
        .map_err(|_| "emit callback is already registered".to_string())?;

    let callback: EmitCallbackFn = emit_trampoline;
    (api.register_emit)(callback as *const c_void);

    Ok(())
}

/// Whether [`initialize`] has completed successfully.
pub fn is_initialized() -> bool {
    API.get().is_some()
}

/// Calls a registered C# handler and returns its `data` JSON value.
///
/// Request: `{"method": method, "params": params}`; response: `{"ok": true, "data": ...}`
/// or `{"ok": false, "error": "..."}`. On error the C# error string is returned.
pub fn invoke(method: &str, params: Option<Value>) -> Result<Value, String> {
    let api = API
        .get()
        .ok_or_else(|| "tauri-csharp-bridge is not initialized".to_string())?;

    let request = match params {
        Some(params) => json!({ "method": method, "params": params }),
        None => json!({ "method": method }),
    };
    let request_text = serde_json::to_string(&request)
        .map_err(|e| format!("failed to serialize bridge request: {e}"))?;

    let mut response_len: i32 = 0;
    let response_ptr = (api.invoke)(
        request_text.as_ptr(),
        request_text.len() as i32,
        &mut response_len,
    );

    if response_ptr.is_null() {
        return Err("bridge returned a null response pointer".to_string());
    }

    let response_bytes = unsafe {
        std::slice::from_raw_parts(response_ptr as *const u8, response_len.max(0) as usize)
    };
    let response_text = String::from_utf8(response_bytes.to_vec())
        .map_err(|e| format!("bridge response was not valid UTF-8: {e}"))?;
    (api.free)(response_ptr);

    let response: Value = serde_json::from_str(&response_text)
        .map_err(|e| format!("bridge returned invalid JSON: {e}: {response_text}"))?;

    let ok = response
        .get("ok")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if ok {
        Ok(response.get("data").cloned().unwrap_or(Value::Null))
    } else {
        let error = response
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("bridge call failed")
            .to_string();
        Err(error)
    }
}

extern "C" fn emit_trampoline(
    name_ptr: *const u8,
    name_len: i32,
    payload_ptr: *const u8,
    payload_len: i32,
) {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if name_ptr.is_null() || name_len < 0 {
            return;
        }
        let name_bytes = unsafe { std::slice::from_raw_parts(name_ptr, name_len as usize) };
        let name = String::from_utf8_lossy(name_bytes);

        let payload = if payload_ptr.is_null() || payload_len < 0 {
            String::new()
        } else {
            let payload_bytes =
                unsafe { std::slice::from_raw_parts(payload_ptr, payload_len as usize) };
            String::from_utf8_lossy(payload_bytes).into_owned()
        };

        if let Some(callback) = EMIT_CALLBACK.get() {
            callback(name.as_ref(), &payload);
        }
    }));
    // Never unwind across an extern "C" boundary.
    let _ = result;
}
