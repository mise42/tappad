# TapPad

Omarchy is the only desktop target. The headless Rust Host is in `host/`, the Quickshell plugin in `omarchy-plugin/`, and the native Expo app in `mobile-app/` (the primary phone client; `mobile/` is the Host-served browser fallback).

Before finishing, run `pnpm test`, `cargo test --locked --manifest-path host/Cargo.toml`, and `node scripts/check-host-log-redaction.mjs`. CI runs all three; they enforce the Host Contract and Desktop Action catalog, that no phone input or credential reaches logs or process arguments, the Shell Surface command set, and installed identifiers.

Rules the checks cannot judge:

- Host Contract changes are additive: add optional fields, capabilities, or action IDs, never change what an existing message or action means, and do not bump `HOST_CONTRACT_VERSION` for an addition (installed apps ignore a contract with another version).
- A phone feature that needs new Host behavior must be gated on something the Host advertises (a capability or a `ready` flag), because phones and Hosts update separately.
- Real-phone pairing, input, and Omarchy actions cannot be verified from here; say what you did not verify.

Issues live in GitHub Issues at `mise42/tappad`. Triage labels use the skill names, except `needs-info` is `question`.
