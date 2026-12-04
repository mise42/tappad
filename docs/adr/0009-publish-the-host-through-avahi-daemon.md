# ADR 0009: Publish the Host through avahi-daemon

## Status

Accepted

## Context

The Host advertises `_tappad._tcp` over mDNS so the native app can find it.
It used its own built-in responder (`mdns-sd`). Omarchy already runs
avahi-daemon, so the machine had two responders on UDP 5353, which made mDNS
unreliable for both. The Host's records also used a host name derived from the
OS host name, which differs from the `.local` name avahi-daemon publishes after
it resolves a name collision (for example `workstation-2.local`).

## Decision

- The Host registers its service with avahi-daemon over the system D-Bus API.
  The SRV record points at avahi-daemon's own `.local` host name, so the
  machine keeps a single mDNS responder.
- The Host registers again when avahi-daemon restarts or renames the host, and
  waits while avahi-daemon is stopped instead of starting a second responder.
- The built-in `mdns-sd` responder is kept only as a fallback for when
  avahi-daemon is unavailable when the Host starts.
- The `.local` pairing URL, which the QR code uses when no LAN address is
  available, names the host avahi-daemon actually publishes;
  `tappad-host pairing` asks avahi-daemon for it.
- Diagnostics report whether avahi-daemon or the built-in responder publishes
  the Host.

Implemented in 5762121 and 5414448.

## Consequences

- avahi-daemon is a runtime dependency of the TapPad Host on Omarchy, which
  installs and enables it by default. Packaging must declare it.
- Without avahi-daemon at startup, discovery still works through the fallback
  responder, with the conflict risk this ADR removes. If avahi-daemon stops
  after the Host has registered with it, the Host is not discoverable until
  avahi-daemon returns.
- The Host needs access to the system D-Bus.
