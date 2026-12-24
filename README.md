# tauri-csharp-bridge

Reusable **Tauri 2 ⇄ C#** bridge: host a C# backend **in-process** inside a Tauri app (no HTTP server,
no sidecar process) and call it from Vue/TypeScript/JS with typed JSON requests. C# can emit events back
to the webview through Tauri events.

Created as a standalone project (independent implementation; not derived from the separate
`TauriDotNetBridge` GitHub project). See [`docs/USAGE.md`](docs/USAGE.md) for the full integration guide,
contract reference, packaging and troubleshooting.

## What it is

Two small cooperating pieces:

| Path | What |
|---|---|
| `rust/` | Rust crate `tauri-csharp-bridge`: loads the .NET runtime via `hostfxr` (`netcorehost`/`nethost`), resolves the managed entry points, invokes handlers, forwards C# events |
| `dotnet/TauriCSharpBridge/` | C# library: `BridgeRouter` (method → handler map) and `BridgeRuntime` (JSON request/response envelope + emit callback) |
| `samples/Sample.Backend/` | Minimal C# backend showing the `[UnmanagedCallersOnly]` entry points and a few handlers |
| `tests/TauriCSharpBridge.Tests/` | xUnit tests for the C# runtime |
| `scripts/smoke.sh` | Builds the sample backend and runs a real hostfxr round-trip (request, echo, error, event) |

## Contract

Rust/Frontend → C#:

```json
{"method":"math.add","params":{"a":2,"b":3}}
```

C# → Rust/Frontend:

```json
{"ok":true,"data":{"sum":5}}
{"ok":false,"error":"Unknown bridge method 'x'."}
```

- Tauri command: `dotnet_invoke(method: String, params: Option<Value>) -> Result<Value, String>`
  (runs on a blocking thread pool so handlers stay off the webview thread).
- Events: C# calls `BridgeRuntime.Emit("event.name", jsonNode)`. Rust receives `(eventName, payloadJson)`
  through a callback and can forward it with `app.emit(...)`. Payload is JSON text.
- FFI entry points (on `[UnmanagedCallersOnly]` methods in your backend entry type):
  - `Invoke(byte* requestUtf8, int len, int* outLen) -> byte*` — JSON request/response; the returned
    buffer is allocated by C# and must be released by `Free`.
  - `Free(byte* ptr)` — frees buffers returned by `Invoke`.
  - `RegisterEmit(IntPtr callback)` — Rust registers an `extern "C"` callback
    `(const uint8_t* name, int nameLen, const uint8_t* payload, int payloadLen)`.
- No reflection, no DI container, no HTTP ports. Handlers are registered manually and built once on startup.

## Use in a Tauri + Vue project

### 1. Add the bridge

In your Tauri app:

- Rust (`src-tauri/Cargo.toml`):
  ```toml
  [dependencies]
  tauri-csharp-bridge = { path = "../tauri-csharp-bridge/rust" }
  serde_json = "1"
  ```
- C# backend project references `dotnet/TauriCSharpBridge/TauriCSharpBridge.csproj` and has runtime
  configuration files enabled so `hostfxr` can start the runtime:

  ```xml
  <PropertyGroup>
    <GenerateRuntimeConfigurationFiles>true</GenerateRuntimeConfigurationFiles>
    <!-- dev: writes beside the Tauri debug executable; release builds can stage as a Tauri resource -->
    <OutputPath>../../src-tauri/target/$(Configuration)/dotnet/</OutputPath>
    <AppendTargetFrameworkToOutputPath>false</AppendTargetFrameworkToOutputPath>
    <CopyLocalLockFileAssemblies>true</CopyLocalLockFileAssemblies>
  </PropertyGroup>
  ```

### 2. Write a backend entry type

```csharp
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json.Nodes;
using TauriCSharpBridge;

namespace MyGame.Backend;

public static unsafe class BridgeEntry
{
    private static readonly object InitLock = new();
    private static bool _initialized;

    [UnmanagedCallersOnly]
    public static byte* Invoke(byte* requestPtr, int requestLength, int* responseLength)
    {
        EnsureInitialized();
        var request = Encoding.UTF8.GetString(new ReadOnlySpan<byte>(requestPtr, requestLength));
        var bytes = Encoding.UTF8.GetBytes(BridgeRuntime.ProcessRequest(request));
        var ptr = (byte*)Marshal.AllocHGlobal(bytes.Length);
        if (bytes.Length > 0) Marshal.Copy(bytes, 0, (IntPtr)ptr, bytes.Length);
        *responseLength = bytes.Length;
        return ptr;
    }

    [UnmanagedCallersOnly] public static void Free(byte* ptr)
    {
        if (ptr != null) Marshal.FreeHGlobal((IntPtr)ptr);
    }

    [UnmanagedCallersOnly] public static void RegisterEmit(IntPtr callbackPtr)
    {
        EnsureInitialized();
        BridgeRuntime.SetEmitCallback(callbackPtr);
    }

    private static void EnsureInitialized()
    {
        if (_initialized) return;
        lock (InitLock)
        {
            if (_initialized) return;
            BridgeRuntime.SetRouter(new BridgeRouter()
                .On("app.ping", _ => new JsonObject { ["pong"] = true })
                .On("app.echo", p => p?.DeepClone()));
            _initialized = true;
        }
    }
}
```

See `samples/Sample.Backend/` for the full example, including a timer that emits events.

### 3. Initialize from Rust (`src-tauri/src/lib.rs`)

```rust
use tauri::{Emitter, Manager};
use tauri_csharp_bridge::{initialize, invoke, BridgeOptions};

const ASSEMBLY: &str = "MyGame.Backend";
const ENTRY: &str = "MyGame.Backend.BridgeEntry, MyGame.Backend";

#[tauri::command]
async fn dotnet_invoke(method: String, params: Option<serde_json::Value>)
    -> Result<serde_json::Value, String>
{
    tauri::async_runtime::spawn_blocking(move || invoke(&method, params))
        .await
        .map_err(|e| format!("bridge task failed: {e}"))?
}

pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![dotnet_invoke])
        .setup(|app| {
            let dotnet_dir = /* sibling target/<cfg>/dotnet, bundled resource/dotnet, or env override */;
            let handle = app.handle().clone();
            initialize(
                BridgeOptions::new(dotnet_dir, ASSEMBLY, ENTRY),
                move |event, payload_json| {
                    let value = serde_json::from_str::<serde_json::Value>(payload_json)
                        .unwrap_or_else(|_| serde_json::Value::String(payload_json.to_string()));
                    let _ = handle.emit(event, value);
                },
            )?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri app");
}
```

### 4. Vue / TypeScript

```ts
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export async function call<T>(method: string, params?: unknown): Promise<T> {
  return await invoke<T>("dotnet_invoke", { method, params: params ?? null });
}

export async function onEvent<T>(name: string, handler: (payload: T) => void) {
  return await listen<T>(name, (event) => handler(event.payload));
}

const pong = await call<{ pong: boolean }>("app.ping");
const unlisten = await onEvent<{ count: number }>("demo.tick", (p) => console.log(p));
```

## Rust API

```rust
pub struct BridgeOptions { pub dotnet_dir: PathBuf, pub assembly: String, pub entry_type: String }
pub fn initialize<F>(options: BridgeOptions, on_emit: F) -> Result<(), String>
where F: Fn(&str, &str) + Send + Sync + 'static;
pub fn invoke(method: &str, params: Option<serde_json::Value>) -> Result<serde_json::Value, String>;
pub fn is_initialized() -> bool;
```

- One bridge per process. `initialize` must run before `invoke` (e.g. in Tauri setup).
- `invoke` is thread-safe wrt the runtime; handlers themselves must be thread-safe.
- `on_emit` is called on the .NET thread that emitted the event; keep it non-blocking (Tauri `emit` fits).
- Requires the .NET runtime matching the backend's `runtimeconfig.json` to be installed on the machine
  (framework-dependent hosting via `hostfxr`; self-contained/bundled runtime support is not implemented yet).
- Tested on Linux; `netcorehost`/Tauri support other desktop OSes, but non-Linux host integration has not
  been verified yet.

## Build & test

```bash
dotnet build TauriCSharpBridge.slnx -c Debug
dotnet test tests/TauriCSharpBridge.Tests/TauriCSharpBridge.Tests.csproj
bash scripts/smoke.sh
```

The smoke test builds `samples/Sample.Backend` and runs a real hostfxr round-trip:
`sample.ping`, `sample.echo`, unknown-method error, and a `sample.tick` event from C# into Rust.
(The example's optional assembly/entry-type arguments exist for custom backend experiments; it expects
`sample.ping` / `sample.echo` / `sample.tick` handler names unless you adapt its calls.)

## Layout

```
rust/                         Rust host crate (`tauri-csharp-bridge`)
dotnet/TauriCSharpBridge/     C# bridge runtime library
samples/Sample.Backend/       Example C# backend (entry points + handlers + events)
tests/TauriCSharpBridge.Tests/ C# unit tests
scripts/smoke.sh              End-to-end hostfxr smoke test
```

## Status

v0.1.0 — initial reusable extraction from the GameBench M0 scaffold. API and packaging are intentionally small;
issues/ideas: binary payloads, async handler support with cancellation, bundled runtime, test backend fixture,
and NuGet/crates.io publishing metadata are future work.
