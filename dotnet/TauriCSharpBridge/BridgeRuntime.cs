using System.Text;
using System.Text.Json.Nodes;

namespace TauriCSharpBridge;

/// <summary>
/// Transport-agnostic bridge runtime. The app's <c>[UnmanagedCallersOnly]</c> entry points call
/// <see cref="ProcessRequest"/>, <see cref="SetEmitCallback"/> and <see cref="Emit"/>.
/// Request:  {"method":"...", "params": <optional JSON>}
/// Response: {"ok":true, "data": <JSON>} or {"ok":false, "error":"..."}
/// </summary>
public static class BridgeRuntime
{
    private static readonly object Sync = new();
    private static BridgeRouter? _router;
    private static IntPtr _emitCallback;

    public static void SetRouter(BridgeRouter router)
    {
        ArgumentNullException.ThrowIfNull(router);
        lock (Sync)
        {
            _router = router;
        }
    }

    public static void SetEmitCallback(IntPtr callbackPtr)
    {
        lock (Sync)
        {
            _emitCallback = callbackPtr;
        }
    }

    public static string ProcessRequest(string requestText)
    {
        try
        {
            JsonNode? parsed = JsonNode.Parse(requestText);
            if (parsed is not JsonObject request)
                throw new BridgeException("Bridge request must be a JSON object.");

            if (request["method"] is not JsonValue methodNode)
                throw new BridgeException("Bridge request requires a string 'method'.");

            string method;
            try
            {
                method = methodNode.GetValue<string>();
            }
            catch (Exception)
            {
                throw new BridgeException("Bridge request 'method' must be a string.");
            }

            if (string.IsNullOrWhiteSpace(method))
                throw new BridgeException("Bridge request 'method' must not be empty.");

            JsonNode? parameters = request["params"];
            BridgeRouter router = GetRouter();
            JsonNode? result = router.Invoke(method, parameters);

            var response = new JsonObject
            {
                ["ok"] = true,
                ["data"] = result?.DeepClone(),
            };
            return response.ToJsonString();
        }
        catch (Exception ex)
        {
            var response = new JsonObject
            {
                ["ok"] = false,
                ["error"] = ex.Message,
            };
            if (ex is not BridgeException && IsDebugEnabled())
                response["detail"] = ex.ToString();

            return response.ToJsonString();
        }
    }

    /// <summary>Emit an event to the Rust host (and from there to the webview).</summary>
    public static unsafe void Emit(string eventName, JsonNode? payload = null)
    {
        if (string.IsNullOrEmpty(eventName))
            return;

        IntPtr callbackPtr;
        lock (Sync)
        {
            callbackPtr = _emitCallback;
        }

        if (callbackPtr == IntPtr.Zero)
            return;

        var callback = (delegate* unmanaged[Cdecl]<byte*, int, byte*, int, void>)callbackPtr;
        byte[] nameBytes = Encoding.UTF8.GetBytes(eventName);
        byte[] payloadBytes = Encoding.UTF8.GetBytes(payload?.ToJsonString() ?? "null");

        fixed (byte* namePtr = nameBytes)
        fixed (byte* payloadPtr = payloadBytes)
        {
            callback(namePtr, nameBytes.Length, payloadPtr, payloadBytes.Length);
        }
    }

    public static string FormatFatalError(Exception exception) =>
        new JsonObject
        {
            ["ok"] = false,
            ["error"] = $"Bridge request failed: {exception.Message}",
            ["detail"] = IsDebugEnabled() ? exception.ToString() : null,
        }.ToJsonString();

    private static BridgeRouter GetRouter()
    {
        lock (Sync)
        {
            return _router ?? throw new BridgeException("Bridge router is not initialized.");
        }
    }

    private static bool IsDebugEnabled() =>
        Environment.GetEnvironmentVariable("TAURI_CSHARP_BRIDGE_DEBUG") is "1" or "true" or "yes";
}
