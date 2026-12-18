# modbus-opcua

Standalone Rust gateway that exposes Modbus devices as an OPC UA server, using
[MBMap](https://github.com/nobrega8/mbmap-library) register maps (format v2).

**Status: early development (Phase 1).** Modbus TCP, read-only, one polling interval per device.
Modbus RTU, writes and OPC UA security are not implemented yet.

```
modbus-opcua check --config examples/gateway.toml   # validate config and maps
modbus-opcua --config examples/gateway.toml         # run
```

OPC UA currently offers only an unsecured endpoint, so it must be enabled explicitly with
`allow_insecure_none = true` (development only). See [docs/DESIGN.md](docs/DESIGN.md).
