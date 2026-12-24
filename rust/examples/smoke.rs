use std::env;
use std::sync::{mpsc, Mutex};
use std::time::Duration;

use serde_json::json;
use tauri_csharp_bridge::{initialize, invoke, BridgeOptions};

fn main() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let dotnet_dir = args
        .next()
        .ok_or_else(|| "usage: smoke <dotnet-dir> [assembly] [entry-type]".to_string())?;
    let assembly = args
        .next()
        .unwrap_or_else(|| "Sample.Backend".to_string());
    let entry_type = args
        .next()
        .unwrap_or_else(|| "Sample.Backend.BridgeEntry, Sample.Backend".to_string());

    let (tx, rx) = mpsc::channel::<(String, String)>();
    let tx = Mutex::new(tx);

    initialize(
        BridgeOptions::new(dotnet_dir, assembly, entry_type),
        move |name, payload| {
            let _ = tx.lock().unwrap().send((name.to_string(), payload.to_string()));
        },
    )?;

    let ping = invoke("sample.ping", None)?;
    println!("sample.ping -> {ping}");
    assert_eq!(ping.get("pong").and_then(|v| v.as_bool()), Some(true));

    let echo = invoke("sample.echo", Some(json!({ "hello": "from rust", "n": 42 })))?;
    println!("sample.echo -> {echo}");
    assert_eq!(echo["hello"], "from rust");
    assert_eq!(echo["n"], 42);

    let missing = invoke("does.not.exist", None);
    assert!(missing.is_err(), "unknown method must return an error");
    println!("unknown method -> {}", missing.unwrap_err());

    invoke("sample.ticker.start", None)?;
    let (event, payload) = rx
        .recv_timeout(Duration::from_secs(3))
        .map_err(|e| format!("no event received from C# backend: {e}"))?;
    assert_eq!(event, "sample.tick");
    println!("event sample.tick -> {payload}");

    invoke("sample.ticker.stop", None)?;

    println!("SMOKE OK");
    Ok(())
}
