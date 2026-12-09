#!/bin/bash
set -euo pipefail

# Run from the project root on macOS with both Rust Apple targets installed.
bun run build --target universal-apple-darwin --bundles app --ci -- --locked

app='src-tauri/target/universal-apple-darwin/release/bundle/macos/Poppy Harness.app'
asset='Poppy-Harness-macOS-universal.zip'
out='src-tauri/target/release-assets'
mkdir -p "$out"
lipo -verify_arch arm64 x86_64 "$app/Contents/MacOS/poppy-harness"
codesign --force --sign - --timestamp=none "$app"
codesign --verify --strict --deep "$app"
ditto -c -k --keepParent "$app" "$out/$asset"
(cd "$out" && shasum -a 256 "$asset" > "$asset.sha256")
