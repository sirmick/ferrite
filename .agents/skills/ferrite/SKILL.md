---
name: ferrite
description: Use Ferrite's API to replay an SDR fixture, check public broadcast reception, compare amateur radio decodes, or document a reproducible listening session with UTC evidence.
---

# Ferrite

Use Ferrite MCP tools when provided, otherwise use the daemon HTTP API. Leave hardware access to Ferrite. For example sessions read [field notes](../../../docs/field-notes.md).

1. Use the supplied base URL or check `http://127.0.0.1:12001` for the development daemon. Standalone defaults to port 8088. Inspect `GET /api/state` and `GET /api/source` first. Check existing activity and record the starting configuration before any change. Keep serials and unrelated history out of reports.
2. For a hardware-free check, run the [README replay](../../../README.md#decode-a-recording). The path resolves on the daemon host. Check decoded records and the fixture's expect.json. Label replay separately from live reception.
3. For live work, respect other listeners and the requested scope. If retuning would disrupt existing work outside that scope, ask first. Check `GET /api/presets` for the exact preset. Use the site's actual antenna mapping and gain. Begin with a bounded listen on a public broadcast or amateur band.
4. Use `listen` or POST JSON to `/api/listen` with `freq_hz`, `preset` and `secs`. For example, on an appropriate local FM channel use `{"freq_hz":88500000,"preset":"wbfm","secs":12}`. Allow enough HTTP time for tuning and listening. Serialize retunes. On conflict inspect current activity before retrying. Avoid calling the AI prompt endpoint from inside a panel turn.
5. Count only fresh records in each window. Check health and completed slots before interpreting zero decodes. For FT8 allow at least 35 seconds and report actual slots. Distinguish RDS PI and text from inferred callsigns. Treat speech recognition as an approximate quote. Omit private traffic and identifiers.
6. Log UTC, live or replay, frequency, antenna, gain, preset, duration, evidence and uncertainty. Report misses too. Honor the requested final state, otherwise restore prior settings and stop a pipeline you started for a temporary survey. Verify and report the resulting state.
