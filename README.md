# Poppy Harness

A Tauri desktop chat client for testing Personal Agent Protocol 1.x discovery, signed-out conversations, and MCP tools. DeepSeek acts as the personal agent. The protocol log shows its requests, HTTP statuses, company events, and tool results.

## Download for macOS

Download the latest universal app for Apple Silicon or Intel, then extract it in the current directory.

```sh
curl -fL --retry 3 -o Poppy-Harness-macOS-universal.zip https://github.com/rickfast/poppy-harness/releases/latest/download/Poppy-Harness-macOS-universal.zip
ditto -x -k Poppy-Harness-macOS-universal.zip .
```

Move **Poppy Harness.app** to Applications and open it. Releases use an ad-hoc signature and are distributed without Apple notarization. A SHA-256 checksum accompanies each archive. [GitHub Releases](https://github.com/rickfast/poppy-harness/releases)

Open **Model → Edit**, enter the model name and OpenAI-compatible API base URL, and add an API key if the endpoint requires one. Click **Save**. The next message uses those settings. macOS Keychain stores keys entered through the UI.

## Run from source

From the project directory, run the following with Rust, Bun, and the Tauri platform build dependencies installed.

```sh
bun install
bun run dev
```

An existing `.env` prefills `MODEL` and `MODEL_BASE_URL`. The app uses `MODEL_API_KEY` or `DEEPSEEK_API_KEY` for that endpoint when present. For a Finder launch, the app can also read `~/Library/Application Support/dev.poppy.harness/.env`. Saved UI settings take precedence. Build the macOS application with `bun run build`.

Enter a company origin, a direct manifest URL, or paste a discovery document. Click **Connect** and send a message. **Protocol log** and **View manifest** let you inspect the exchange. **+ New** starts a separate chat and Poppy session. The app remembers the last connection settings. Transcripts and request logs live in memory until the app closes.

Chat messages support Markdown, including headings, nested lists, tables, and fenced code blocks. Web links open in your default browser. While the agent works, its current step appears below your message.

## Try the local company

```sh
bun run fixture
```

Connect to the loopback URL it prints. Ask “What is the current test receipt?” to exercise the company conversation, or “Use the MCP server to get the receipt” to test tool discovery and invocation. The fixture checks both JWT signatures, the audience, method and URL. It returns a fresh receipt each time the server starts. Node is required for the fixture and its tests.

## Signing identity

The native signer follows the delegation and session JWT formats in poppy-cli at revision `2d24efd`. Each chat has its own session ID and delegated P-256 key. Each request gets a fresh signature. The company audience comes from protected resource and issuer discovery. Signing keys and session headers stay in the native backend. [poppy-cli](https://github.com/eg-sandbox/poppy-cli/tree/2d24efd)

- With one installed CLI profile, the harness uses its issuer and private JWK automatically. It supports EC P-256 and RSA operator keys. With several profiles, the app uses its local test identity unless `POPPY_PROFILE` selects a profile. It honors the CLI’s `POPPY_HOME` directory.
- With the local identity, the app creates a local test identity and writes its public `agent.json` and `jwks.json` in the app data directory. The included fixture trusts that JWKS. Set `POPPY_FIXTURE_JWKS` to a public key set when running the fixture with a CLI profile.
- For a remote company that verifies client identity, use an accepted CLI profile, or set `POPPY_CLIENT_ID` to an HTTPS metadata URL you control and host the generated public documents there. Keep `install.key` private.

This version exercises signed-out conversations and MCP Streamable HTTP (2025-06-18 and 2025-11-25). Account sign-in, ITS token exchange, OpenAPI execution, and browser automation are outside this version. Manifests advertising those surfaces can still be inspected in chat. [Poppy 1.0 specification](https://personalagentprotocol.org/docs/1.0/spec)

## Verify

```sh
bun run test
cargo test --manifest-path src-tauri/Cargo.toml live_model_round_trip -- --ignored
```

The first command tests Markdown rendering, local discovery, and signed transports. The second uses the configured model and checks that its response contains the receipt returned by a real fixture event.

## Publish a macOS release

Set the app version in `package.json`, `src-tauri/Cargo.toml`, and `src-tauri/tauri.conf.json`, update the lockfiles, and push a matching `vX.Y.Z` tag. The macOS workflow runs the local tests, builds both architectures, verifies the universal binary and signature, and publishes the app archive and checksum to GitHub Releases. You can also run the workflow manually from the Actions tab for an existing version tag.
