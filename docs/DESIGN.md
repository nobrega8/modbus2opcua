# Design and dependency decisions (Phase 0)

## MBMap

Upstream: `nobrega8/mbmap-library` (CC0-1.0). It ships **no Rust crate**, only
Python/TypeScript tooling, a prose spec (`SPEC.md`) and a JSON Schema
(`schema/mbmap-2.schema.json`). Maps are `*.mbmap.json`, format version `mbmap: 2`.

Decision: implement a small, spec-faithful reader in `src/mbmap/` (parse, validate
with the spec's error codes + JSON pointers, decode). The format is not altered or
extended. Gaps raised:

- No Rust API exists, so decoding rules (byte/word order, scale, offset) are
  re-implemented here from SPEC section 6 and covered by tests. They are isolated
  in one module so they can be swapped for a crate if one appears.
- The brief mentions `./maps/x.mbmap`; real files are `*.mbmap.json`. Any path works.
- Duplicate JSON keys (spec says invalid) are not detected by `serde_json`; not
  checked yet.
- Not supported in Phase 1 (registers skipped with a warning): `scale_factor`,
  `parts`, `identify`, `function_reads`, firmware-dependent registers.

## Dependencies

| Area | Choice | Notes |
|---|---|---|
| Modbus | `tokio-modbus` 0.17 | active, TCP + RTU |
| OPC UA | `async-opcua` 0.19 (MPL-2.0) | active, server + subscriptions |
| Config | serde + toml, clap, tracing, thiserror/anyhow | |

## Layering

`mbmap` (pure, no IO) -> `modbus` (transport, normalised values) -> `store`
(latest value + quality + timestamp) -> `opcua` (reads the store). Modbus code
never references OPC UA types.
