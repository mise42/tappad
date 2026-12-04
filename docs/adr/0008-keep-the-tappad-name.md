# ADR 0008: Keep the TapPad name

## Status

Accepted. Supersedes [ADR 0005](0005-rename-tappad-to-omapad.md).

## Context

ADR 0005 planned to rename the public product from TapPad to OmaPad and later
move every installed identifier to `omapad`. The rename never started: the
README, project site, Quickshell plugin, Host binary, systemd unit, mDNS
service, configuration directory, release archive, and native app all still
say TapPad.

The name clearance research in `docs/research/omapad-name-clearance.md`
(2026-09-04) found `omapad` already used by at least three public Omarchy
projects, one of them an Omarchy input daemon with its own systemd service and
Quickshell plugin. The rename would also need a coordinated identifier cutover
and an installer migration for existing installations.

## Decision

Keep **TapPad** as the public product name and as the installed identity.
Do not rename to OmaPad.

The installed identifiers stay as they are: the `tappad-host` binary,
`tappad-host.service`, the `io.miselabs.tappad` Omarchy plugin id,
`_tappad._tcp.local.`, `~/.config/tappad`, the `TapPad-Omarchy-*` release
archives, and the `com.miselabs.tappad.mobile` app identifiers.

## Consequences

- No identifier migration, legacy-install detection, or dual naming is needed.
  The OmaPad migration plan is withdrawn and its document removed.
- Existing installations and pairings remain valid.
- The Omarchy-native posture is expressed in the description and docs, not the
  name. TapPad still must not imply official Omarchy or Omacom Foundation status.
- ADR 0005 and the name clearance research remain as historical records.
