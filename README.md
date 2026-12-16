# Ferrite

**Tune a software-defined radio from your browser.** Watch the waterfall, listen to a broadcast, transcribe speech locally or decode digital signals. Connect an AI assistant over MCP to operate the same receiver and inspect the results.

[Try a recording](#decode-a-recording) · [Connect a radio](#listen-live) · [Listening ledger](analysis/README.md) · [Mode coverage](analysis/modes.md) · [Ranked fixes](analysis/README.md#ranked-fixes) · [Decoder coverage](docs/reference.md#modes--test-maturity)

![Ferrite tuned to 106.5 MHz in San Jose with the AI panel showing three FM station IDs](docs/images/field/fm.png)

*San Jose, California · Three 12-second listens, three RDS IDs. [See the prompts, replies and receiver settings](docs/field-notes.md#three-fm-stations).*

## What can you hear?

| Start with | Look for | Example from San Jose |
|---|---|---|
| CW (Morse) | Contest exchanges and beacon IDs | [Three recordings and decoded text](analysis/hf-hunt-2026-12-13/README.md) |
| FM broadcast | Station IDs and changing RadioText | [Three stations on a discone](docs/field-notes.md#three-fm-stations) |
| Weather radio | Live speech transcription | [Wind speeds from 162.400 MHz](docs/field-notes.md#weather-radio) |
| FT8 and FT4 | Timed messages, signal reports and grid squares | [20 m and 40 m side by side](docs/field-notes.md#two-amateur-bands) |
| ADS-B and APRS | Aircraft positions and packet frames | [Multi-mode survey and data](analysis/san-jose-signals-2026-12-13/README.md) |
| Weather fax | A chart drawn one line at a time | [Point Reyes recording](docs/field-notes.md#survey-files) |

A Rust daemon serves the browser and talks to the SDR through SoapySDR. Ferrite runs DSP blocks on the host and in the browser using WebAssembly. The [reference](docs/reference.md) lists hardware, presets, decoder tests and command-line tools.

## Build and run

From a source checkout on Linux, follow the [build prerequisites](docs/06-build.md#prerequisites). For an installed package, see [deployment](docs/07-deploy.md).

```bash
pnpm install
./build.sh
source soapysdr/env.sh
FERRITE_STATIC_ROOT="$PWD/web/build" ./target/release/ferrited \
  --bind 127.0.0.1:12001 --flowgraph flowgraphs/wbfm.json
```

Open [Ferrite on localhost](http://127.0.0.1:12001). Leave the daemon running. This starts with a synthetic source and needs no radio or AI account.

## Decode a recording

In a second terminal at the repository root, fetch the FT8 recording with Git LFS and ask the daemon to replay it at 20× speed.

```bash
git lfs pull --include="tests/modes/ft8-ft8/fixture.wav"
curl -fsS http://127.0.0.1:12001/api/decode \
  -H 'Content-Type: application/json' \
  -d '{"path":"tests/modes/ft8-ft8/fixture.wav","preset":"ft8-ft8","speed":20}' \
  | jq '.decodes.by_kind'
```

We got `{"ft8": 8}` across three slots. The [fixture test](tests/modes/ft8-ft8/expect.json) expects at least six. If the file cannot be opened, check that the daemon started in the repository root and that Git LFS downloaded the WAV on that host.

### Choosing a recording format

The HTTP decoder reads stereo PCM16 IQ WAV (left I, right Q) or raw
`.cf32`. Keep the JSON sidecar alongside the recording. For example,
`fixture.wav` and `fixture.json` share a stem. Include `center_freq_hz`
and `sample_rate_hz`. FT8, FT4 and WSPR also need the UTC time of the
first sample in `start_unix_ms`.

For demodulated FT8 or FT4 audio, use the standalone CLI with a mono
12 kHz PCM16 WAV beginning on a slot boundary. It reads consecutive
15 s or 7.5 s slots from the start of the file. No daemon or sidecar is
required.

```bash
cargo build -p ferrite-blocks --features ft8 --bin decode-ft8-wav
target/debug/decode-ft8-wav ft8-audio.wav
target/debug/decode-ft8-wav --ft4 ft4-audio.wav
```

## Listen live

1. Open **Source** and select your [device](docs/reference.md#hardware) and antenna.
2. Open **RX**, choose **FM Broadcast** and enter a local station frequency in the orange readout. Start reception.
3. Click the waterfall to fine-tune, double-click to recenter or scroll to zoom.
4. On a speech broadcast, switch **Audio** to **Transcribe**. Check names and numbers against the audio.

## Give your AI a radio

Keep the standalone daemon running. Connect OpenCode, Claude Code, Codex or another assistant that supports local [Model Context Protocol (MCP)](docs/02-protocol.md#client-setup) servers. From the repository root, use `realpath target/release/ferrite-ctl` to find the executable.

| Client setting | Value |
|---|---|
| Server name | `ferrite` |
| Transport | stdio |
| Command | Absolute path to `ferrite-ctl` |
| Arguments | `--connect`, `http://127.0.0.1:12001`, `mcp` |

[Client setup examples](docs/02-protocol.md#client-setup) · [Agent skill](.agents/skills/ferrite/SKILL.md) · [HTTP API](docs/02-protocol.md)

Start with a read-only check in your assistant.

> Use Ferrite to report the current receiver status and available presets. Leave the radio unchanged.

After selecting a radio, try a local frequency.

> Listen to 88.5 MHz in WBFM for 12 seconds. Show fresh RDS text and the PI code. Tell me which parts of the station ID you inferred.

### In the browser

The optional [AI panel](tools/ferrite-ai/README.md) has built-in adapters for Claude Code and Codex. To use it, stop the standalone daemon, sign in to your chosen CLI, run `./run.sh` and open [AI → Explorer](http://localhost:12000). Select the provider in the panel. External MCP clients can run independently of the panel.

![Ferrite comparing FT8 listens from two antennas](docs/images/field/ft8.png)

Explorer can retune the shared receiver. Chat provides a tool-free conversation. Connected tabs share panel history. Prompts, station context and tool results can reach your selected provider.

**Network access**
The development script exposes the UI and receiver API on all interfaces. Keep these services on a trusted network. The standalone command above binds HTTP to loopback.

## Autonomous discovery

[Run a local survey](tools/discovery/README.md) to compare sampled
occupancy across six amateur bands. The worker records SQLite history,
ranks narrow HF signals and tries matching decoders on the same IQ.
It releases the receiver between rounds.

## Listening ledger

[Browse all sessions](analysis/README.md) · [See ranked fixes](analysis/README.md#ranked-fixes) · [Add a session](analysis/README.md#add-a-session)

### Share a listening report

What did your antenna pick up? Include the UTC window, broad region, antenna, frequency, preset, gain and what the decoder actually returned. A failed lock with settings is useful too. Remove device serials, precise locations and private traffic. See [Contributing](CONTRIBUTING.md).

## Documentation

- [San Jose field notes](docs/field-notes.md)
- [Features, modes, hardware and CLI](docs/reference.md)
- [00 — Context and goals](docs/00-context.md)
- [01 — Architecture](docs/01-architecture.md)
- [02 — Control API & WS frame format](docs/02-protocol.md)
- [03 — Block system](docs/03-blocks.md)
- [04 — Flowgraph JSON schema](docs/04-flowgraphs.md)
- [05 — Testing strategy](docs/05-testing.md)
- [06 — Build & dev setup](docs/06-build.md)
- [07 — Deployment](docs/07-deploy.md)
- [08 — Roadmap](docs/08-roadmap.md)
- [09 — Decision log](docs/09-decisions.md)
- [10 — Commit-level history](docs/10-commits.md)
- [11 — BrowSDR-inspired follow-ups](docs/11-browsdr-inspired-plan.md)
- [12 — Shipped vs. planned](docs/12-shipped-vs-planned.md)
- [13 — AI notes migration](docs/13-ai-notes-migration.md)
- [14 — Catalog variants, bandplan hard-refs, config validator](docs/14-fldigi-catalog-variants.md)
- [Decoder roadmap](docs/decoder-roadmap/README.md) — phased decoder plan
- [CONTRIBUTING.md](CONTRIBUTING.md)

## License

See [LICENSE](LICENSE) and the [Cargo workspace](Cargo.toml) for GPL-3.0-or-later. Vendored components retain their [upstream licenses](docs/reference.md#vendored-libraries).
