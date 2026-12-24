using System.Text.Json.Nodes;

namespace TauriCSharpBridge;

public delegate JsonNode? BridgeHandler(JsonNode? parameters);

public sealed class BridgeException(string message) : Exception(message);

/// <summary>
/// Simple thread-safe-by-construction registry mapping method names to handlers.
/// Built once at startup and only read afterwards.
/// </summary>
public sealed class BridgeRouter
{
    private readonly Dictionary<string, BridgeHandler> _handlers = new(StringComparer.Ordinal);

    public BridgeRouter On(string method, BridgeHandler handler)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(method);
        ArgumentNullException.ThrowIfNull(handler);

        if (!_handlers.TryAdd(method, handler))
            throw new InvalidOperationException($"Bridge method '{method}' is already registered.");

        return this;
    }

    public JsonNode? Invoke(string method, JsonNode? parameters)
    {
        if (!_handlers.TryGetValue(method, out BridgeHandler? handler))
            throw new BridgeException($"Unknown bridge method '{method}'.");

        return handler(parameters);
    }
}
