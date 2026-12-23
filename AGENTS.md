# Working on Ferrite

- Start with the [prerequisites](docs/06-build.md#prerequisites). From the
  root, run `pnpm install --frozen-lockfile`, `./build.sh`, then
  `source soapysdr/env.sh` in shells running native tests. The
  [README demo](README.md#build-and-run) starts on a synthetic source.
- Keep device access in the daemon. DSP in `blocks/` and scheduling in
  `runtime/` can run natively and in the browser. After changing either,
  rebuild with `pnpm --filter @ferrite/web wasm:build` before testing in
  Vite. A native rebuild leaves the browser on the old code.
- Use [local checks](CONTRIBUTING.md#local-checks) to select tests.
  For DSP, exercise short buffers and release builds. For decoder work,
  [replay a recording](README.md#decode-a-recording) and verify the
  expected records. Report skipped fixtures separately from passes.
- Use synthetic input or replay unless live reception is in scope.
  Check existing activity before retuning a shared receiver. Keep private
  traffic, device identifiers and local configuration out of fixtures
  and reports. Follow the [sample provenance rules](samples/README.md).
- Keep session mirroring off by default. For an authorized AI panel test,
  use [synthetic messages](tools/ferrite-ai/README.md#mirroring-a-coding-session)
  with the CLI or MCP tool. The panel can persist shared content.
