using System.Text.Json.Nodes;
using TauriCSharpBridge;

namespace Sample.Backend;

public static class SampleHandlers
{
    private static readonly object TickerLock = new();
    private static Timer? _ticker;
    private static long _tickCount;

    public static BridgeRouter CreateRouter() =>
        new BridgeRouter()
            .On("sample.ping", static _ => new JsonObject
            {
                ["pong"] = true,
                ["timeUtc"] = DateTimeOffset.UtcNow.ToString("O"),
            })
            .On("sample.echo", static parameters => parameters?.DeepClone())
            .On("sample.ticker.start", static _ => SetTicker(true))
            .On("sample.ticker.stop", static _ => SetTicker(false));

    private static JsonNode SetTicker(bool running)
    {
        lock (TickerLock)
        {
            if (running && _ticker is null)
            {
                _ticker = new Timer(
                    static _ =>
                    {
                        var count = Interlocked.Increment(ref _tickCount);
                        BridgeRuntime.Emit("sample.tick", new JsonObject
                        {
                            ["count"] = count,
                            ["timeUtc"] = DateTimeOffset.UtcNow.ToString("O"),
                        });
                    },
                    state: null,
                    dueTime: TimeSpan.FromMilliseconds(250),
                    period: TimeSpan.FromMilliseconds(250));
            }
            else if (!running && _ticker is not null)
            {
                _ticker.Dispose();
                _ticker = null;
            }
        }

        return new JsonObject { ["running"] = running };
    }
}
