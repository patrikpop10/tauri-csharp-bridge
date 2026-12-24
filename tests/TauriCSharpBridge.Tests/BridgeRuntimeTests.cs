using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json.Nodes;
using Xunit;

[assembly: CollectionBehavior(DisableTestParallelization = true)]

namespace TauriCSharpBridge.Tests;

public class BridgeRuntimeTests
{
    private static string? _lastEventName;
    private static string? _lastEventPayload;

    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    private static unsafe void OnEmit(
        byte* eventName,
        int eventNameLength,
        byte* payload,
        int payloadLength)
    {
        _lastEventName = Encoding.UTF8.GetString(new ReadOnlySpan<byte>(eventName, eventNameLength));
        _lastEventPayload = Encoding.UTF8.GetString(new ReadOnlySpan<byte>(payload, payloadLength));
    }

    private static JsonObject ParseResponse(string json)
    {
        var response = JsonNode.Parse(json) as JsonObject;
        Assert.NotNull(response);
        return response!;
    }

    [Fact]
    public void RouteSuccess_ReturnsData()
    {
        BridgeRuntime.SetRouter(new BridgeRouter().On("math.add", p =>
        {
            var a = p?["a"]?.GetValue<int>() ?? 0;
            var b = p?["b"]?.GetValue<int>() ?? 0;
            return new JsonObject { ["sum"] = a + b };
        }));

        var response = ParseResponse(
            BridgeRuntime.ProcessRequest("""{"method":"math.add","params":{"a":2,"b":3}}"""));

        Assert.True(response["ok"]?.GetValue<bool>());
        Assert.Equal(5, response["data"]?["sum"]?.GetValue<int>());
    }

    [Fact]
    public void RouteEcho_WorksWithArrayParameters()
    {
        BridgeRuntime.SetRouter(new BridgeRouter().On("app.echo", p => p?.DeepClone()));

        var response = ParseResponse(
            BridgeRuntime.ProcessRequest("""{"method":"app.echo","params":[1,2,3]}"""));

        Assert.True(response["ok"]?.GetValue<bool>());
        Assert.Equal(3, response["data"]?.AsArray().Count);
    }

    [Fact]
    public void UnknownMethod_ReturnsErrorResponse()
    {
        BridgeRuntime.SetRouter(new BridgeRouter());

        var response = ParseResponse(BridgeRuntime.ProcessRequest("""{"method":"nope"}"""));

        Assert.False(response["ok"]?.GetValue<bool>());
        Assert.Contains("Unknown bridge method", response["error"]?.GetValue<string>());
    }

    [Fact]
    public void MalformedRequest_ReturnsErrorResponse()
    {
        var response = ParseResponse(BridgeRuntime.ProcessRequest("{not json"));

        Assert.False(response["ok"]?.GetValue<bool>());
        Assert.False(string.IsNullOrWhiteSpace(response["error"]?.GetValue<string>()));
    }

    [Fact]
    public void MissingMethod_ReturnsErrorResponse()
    {
        var response = ParseResponse(BridgeRuntime.ProcessRequest("""{"params":{}}"""));

        Assert.False(response["ok"]?.GetValue<bool>());
        Assert.Contains("method", response["error"]?.GetValue<string>());
    }

    [Fact]
    public void DuplicateHandlerRegistration_Throws()
    {
        var router = new BridgeRouter().On("x", _ => null);
        Assert.Throws<InvalidOperationException>(() => router.On("x", _ => null));
    }

    [Fact]
    public unsafe void Emit_InvokesRegisteredCallback()
    {
        BridgeRuntime.SetRouter(new BridgeRouter());
        delegate* unmanaged[Cdecl]<byte*, int, byte*, int, void> callback = &OnEmit;
        BridgeRuntime.SetEmitCallback((IntPtr)callback);
        try
        {
            BridgeRuntime.Emit("demo.tick", new JsonObject { ["count"] = 7 });

            Assert.Equal("demo.tick", _lastEventName);
            Assert.Equal("""{"count":7}""", _lastEventPayload);
        }
        finally
        {
            BridgeRuntime.SetEmitCallback(IntPtr.Zero);
        }
    }
}
