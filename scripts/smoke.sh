#!/usr/bin/env bash
# End-to-end smoke test: build the sample C# backend, load it via hostfxr from Rust,
# call handlers (request/response + error) and receive a C# -> Rust event.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
dotnet build "$root/samples/Sample.Backend/Sample.Backend.csproj" -c Debug
cargo run --manifest-path "$root/rust/Cargo.toml" --example smoke -- \
  "$root/samples/Sample.Backend/bin/Debug/dotnet"
