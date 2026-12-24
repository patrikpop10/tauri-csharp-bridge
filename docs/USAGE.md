# Using tauri-csharp-bridge

A practical guide to using and integrating the bridge. For the high-level overview see [`../README.md`](../README.md).

## 1. Requirements

- A Tauri 2 desktop app (this repo was built against `tauri 2.10.3` / `tauri-build 2.5.6`; `rust/Cargo.lock`
  pins known-good versions compatible with rustc 1.94).
- .NET SDK/runtime **11** for building/running the backend (`Microsoft.NETCore.App 11.x` installed at runtime).
- Rust toolchain for the host side (`netcorehost` + `nethost` load `hostfxr` from the installed .NET runtime).
- Optional: Node/npm if you use the Vue integration example (the bridge itself has no JS package).

## 2. Try the bridge in this repo

```bash
cd tauri-csharp-bridge
dotnet build TauriCSharpBridge.slnx -c Debug
dotnet test tests/TauriCSharpBridge.Tests/TauriCSharpBridge.Tests.csproj -c Debug
bash scripts/smoke.sh
```

`smoke.sh` builds `samples/Sample.Backend` into `samples/Sample.Backend/bin/Debug/dotnet/`, loads it in-process
through `hostfxr`, and checks request/response (`sample.ping`, `sample.echo`), the error path, and a C#→Rust event.
You can also run the example directly:

```bash
cargo run --manifest-path rust/Cargo.toml --example smoke -- \
  "$PWD/samples/Sample.Backend/bin/Debug/dotnet"
```

## 3. Add it to an existing Tauri + Vue app

Assume your app root has `src-tauri/` (Rust), `src-dotnet/` (C# backend), and `src/` (Vue). Keep this repo as a
sibling checkout (e.g. `../tauri-csharp-bridge`) or reference it by git URL later.

### Step 1 — Reference the bridge in Rust

`src-tauri/Cargo.toml`:

```toml
[dependencies]
tauri = { version = "2", features = [] }
serde_json = "1"
tauri-csharp-bridge = { path = "../tauri-csharp-bridge/rust" }
```

For a hosted repo you can replace the path with `{ git = "https://github.com/<you>/tauri-csharp-bridge" }`.

### Step 2 — Reference the C# runtime from your backend

Your backend is a normal .NET class library with three extra properties and a project reference:

```xml
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <TargetFramework>net11.0</TargetFramework>
    <AllowUnsafeBlocks>true</AllowUnsafeBlocks>
    <Nullable>enable</Nullable>
    <ImplicitUsings>enable</ImplicitUsings>

    <GenerateRuntimeConfigurationFiles>true</GenerateRuntimeConfigurationFiles>
    <OutputPath>../../src-tauri/target/$(Configuration)/dotnet/</OutputPath>
    <AppendTargetFrameworkToOutputPath>false</AppendTargetFrameworkToOutputPath>
    <CopyLocalLockFileAssemblies>true</CopyLocalLockFileAssemblies>
  </PropertyGroup>

  <ItemGroup>
    <ProjectReference Include="../../../tauri-csharp-bridge/dotnet/TauriCSharpBridge/TauriCSharpBridge.csproj" />
  </ItemGroup>
</Project>
```

- `GenerateRuntimeConfigurationFiles` produces `<Assembly>.runtimeconfig.json` next to the DLL; `hostfxr` needs it.
- `OutputPath` places the backend beside Tauri's dev binary (`src-tauri/target/debug/dotnet/` or `release/`).
- `CopyLocalLockFileAssemblies` ensures `TauriCSharpBridge.dll` and other dependencies land in that folder.
- For Release packaging, also copy the output into a Tauri resource folder (see §5).

### Step 3 — Add the backend entry type

Copy [`../samples/Sample.Backend/BridgeEntry.cs`](../samples/Sample.Backend/BridgeEntry.cs) into your backend and
change the namespace, assemble-qualified entry type, and router registration. The entry type must expose:

```csharp
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json.Nodes;
using TauriCSharpBridge;

namespace MyApp.Backend;

public static unsafe class BridgeEntry
{
    private static readonly object InitLock = new();
    private static bool _initialized;

    [UnmanagedCallersOnly]
    public static byte* Invoke(byte* requestPtr, int requestLength, int* responseLength)
    {
        EnsureInitialized();
        try
        {
            var request = Encoding.UTF8.GetString(new ReadOnlySpan<byte>(requestPtr, requestLength));
            var response = BridgeRuntime.ProcessRequest(request);
            return Allocate(response, responseLength);
        }
        catch (Exception ex)
        {
            return Allocate(BridgeRuntime.FormatFatalError(ex), responseLength);
        }
    }

    [UnmanagedCallersOnly]
    public static void Free(byte* ptr)
    {
        if (ptr != null) Marshal.FreeHGlobal((IntPtr)ptr);
    }

    [UnmanagedCallersOnly]
    public static void RegisterEmit(IntPtr callbackPtr)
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
                .On("app.echo", parameters => parameters?.DeepClone()));
            _initialized = true;
        }
    }

    private static byte* Allocate(string text, int* responseLength)
    {
        var bytes = Encoding.UTF8.GetBytes(text);
        var ptr = (byte*)Marshal.AllocHGlobal(bytes.Length);
        if (bytes.Length > 0) Marshal.Copy(bytes, 0, (IntPtr)ptr, bytes.Length);
        *responseLength = bytes.Length;
        return ptr;
    }
}
```

All three methods must be **static** and marked **`[UnmanagedCallersOnly]`**. `Invoke` must return a buffer that
`Free` can release (the provided helper uses `Marshal.AllocHGlobal` / `Marshal.FreeHGlobal`).

### Step 4 — Initialize in Rust

`src-tauri/src/lib.rs` sketch:

```rust
use tauri::{Emitter, Manager};
use tauri_csharp_bridge::{initialize, invoke, BridgeOptions};

const ASSEMBLY: &str = "MyApp.Backend";
const ENTRY: &str = "MyApp.Backend.BridgeEntry, MyApp.Backend";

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
            let dotnet_dir = resolve_dotnet_dir(app)?; // see §5
            let handle = app.handle().clone();
            initialize(
                BridgeOptions::new(dotnet_dir, ASSEMBLY, ENTRY),
                move |event_name, payload_json| {
                    let payload = serde_json::from_str::<serde_json::Value>(payload_json)
                        .unwrap_or_else(|_| serde_json::Value::String(payload_json.to_string()));
                    let _ = handle.emit(event_name, payload);
                },
            )?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri app");
}

fn resolve_dotnet_dir(app: &tauri::App) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    // 1. optional env override
    // 2. exe_dir/dotnet (Tauri dev target/debug/dotnet or release next to executable)
    // 3. app.path().resource_dir()?.join("dotnet") for bundled resources
    // return the first folder containing <ASSEMBLY>.dll + <ASSEMBLY>.runtimeconfig.json
}
```

`initialize` must run once before the first `invoke`; calling it twice returns an error. `invoke` is safe to call
from multiple Rust threads; make your handlers thread-safe. Keep the emit callback non-blocking — `app.emit` is a
good fit.

### Step 5 — Vue / TypeScript helper

`src/lib/bridge.ts`:

```ts
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export async function call<T>(method: string, params?: unknown): Promise<T> {
  return await invoke<T>("dotnet_invoke", { method, params: params ?? null });
}

export async function onEvent<T>(name: string, handler: (payload: T) => void) {
  return await listen<T>(name, (event) => handler(event.payload));
}
```

Example usage:

```ts
const info = await call<{ dotnetVersion: string }>("app.info");
const pong = await call<{ pong: boolean }>("app.ping");

const unlisten = await onEvent<{ count: number }>("demo.tick", (p) => {
  console.log("tick", p.count);
});
await call("demo.startTicker");
// later: await call("demo.stopTicker"); unlisten();
```

Tauri `capabilities/default.json` needs `core:default` permission (already standard in Tauri 2 templates) so
`invoke` and event listeners work.

## 4. Contract reference

### Request / response

- Request JSON (built by `tauri_csharp_bridge::invoke`):
  ```json
  {"method":"app.echo","params":{"hello":"world"}}
  ```
  Omit `params` (or pass JSON `null`) when there are none.
- Success:
  ```json
  {"ok":true,"data":{"hello":"world"}}
  ```
- Error (unknown method, malformed request, handler exception):
  ```json
  {"ok":false,"error":"Unknown bridge method 'x'."}
  ```
- Rust `invoke(method, params) -> Result<serde_json::Value, String>` unwraps this envelope: `Ok(data)` or
  `Err(error)`. The Tauri command mode returns that `Result`.
- `TAURI_CSHARP_BRIDGE_DEBUG=1` (or `true`/`yes`) adds a `detail` stack trace to error responses for unexpected
  exceptions (the runtime library reads this env var).

### Events

- C#: `BridgeRuntime.Emit(string eventName, JsonNode? payload = null)` serializes the payload and calls the Rust
  callback synchronously. If no callback is registered, it is a no-op.
- Rust callback: `extern "C" fn(*const u8, i32, *const u8, i32)` — name and payload are UTF-8 byte slices; copy them
  before returning. The bridge's trampoline catches panics across the FFI boundary.
- Forward to the webview with `app.emit(eventName, parsedJson)`; listen with `listen(eventName, ...)`.
- Event names are arbitrary strings; JSON payloads should be objects for typed frontend helpers.

### Entry points and ownership

- Rust binds these methods from `BridgeOptions.entry_type`:
  `Invoke(byte*, int, int*) -> byte*`, `Free(byte*)`, `RegisterEmit(IntPtr)`.
- C# allocates the response buffer; Rust copies it and then calls `Free`. Do not return managed pointers or a
  `GCHandle`-pinned buffer unless you also provide a matching free implementation.
- Request bytes come from Rust-owned UTF-8 strings and are only valid for the duration of the call.
- Exceptions escaping the entry point are caught and turned into error JSON by the backend entry pattern; the
  bridge's Rust trampoline also catches panics so they never unwind into managed code.

### Threading

- `invoke` can be called concurrently from multiple Rust threads; .NET handles the calls on its thread pool /
  caller threads. Handlers must synchronize their own state.
- Tauri's `dotnet_invoke` command uses `spawn_blocking`, so long C# handlers do not block the main webview thread.
- Emitting from a .NET timer/background thread is supported; keep the callback fast and thread-safe.

## 5. Path resolution and packaging

During development Tauri's executable lives in `src-tauri/target/debug/`, so build the backend to
`src-tauri/target/debug/dotnet/` (`OutputPath` in the backend csproj). Rust resolves the folder as:

1. `GAMEBENCH_DOTNET_DIR`-style env override (choose your own app-specific name);
2. `<directory of current executable>/dotnet/`;
3. Tauri `resource_dir()/dotnet/` for bundled builds.

For release bundles, stage the backend output as a Tauri resource, for example in `src-tauri/tauri.conf.json`:

```json
{
  "bundle": {
    "resources": {
      "./resources/dotnet/*": "dotnet/"
    }
  }
}
```

and copy the Release build output there from your backend csproj (or a script) before `tauri build`. The
`GameBench` sibling repo shows a working example of this staging target.

**Runtime dependency:** the bridge is framework-dependent: `hostfxr` boots the machine's installed .NET runtime
using the backend's `*.runtimeconfig.json`. The target machine must have the matching runtime installed. Bundling
a self-contained runtime is not implemented yet.

## 6. Troubleshooting

| Symptom | Likely cause / fix |
|---|---|
| `failed to load hostfxr` | .NET runtime not installed or `DOTNET_ROOT`/`PATH` not visible to the app; check `dotnet --list-runtimes` |
| `managed runtime config not found` / `managed assembly not found` | Wrong `dotnet_dir`, or `GenerateRuntimeConfigurationFiles` / `OutputPath` missing |
| `failed to bind managed method Invoke` | Entry type string doesn't match `<Namespace>.<Class>, <Assembly>` or method isn't `[UnmanagedCallersOnly]`/static with the exact signature |
| `bridge is already initialized` | `initialize` called twice; keep it in Tauri `setup` once |
| `bridge is not initialized` | Calling `invoke` before `initialize` succeeds |
| `Unknown bridge method` | Handler not registered in your router, or backend wasn't rebuilt into the loaded folder |
| Runtime framework error at startup | `.NET 11` runtime missing; install matching version or change `TargetFramework`/runtimeconfig to an installed runtime |
| Events not arriving in Vue | `RegisterEmit` didn't run (setup failed), event name mismatch, or Vue lacks `core:default` capability |

Run `bash scripts/smoke.sh` first: if it passes, the bridge/runtime plumbing works and the problem is in the app
integration (paths, entry type, handlers, or permissions).

## 7. Security and limitations

- No network listener is opened; requests stay inside the Tauri process. Still treat C# handlers as a trusted
  local API — do not expose arbitrary shell/file operations without your own validation.
- One bridge per process (`initialize` once). No hot-reload of backend DLLs yet — restart the app.
- JSON-only messages (no binary payloads yet); every call is a single synchronous request/response plus
  fire-and-forget events. Cancellation, streaming responses, and async handler result-awaits are roadmap items.
- Tested on Linux; other desktop OSes are expected to work through `netcorehost` + Tauri but are not yet verified.
- Framework-dependent hosting only (requires installed .NET runtime).
