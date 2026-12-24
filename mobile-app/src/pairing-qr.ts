const FINGERPRINT_PATTERN = /^[0-9a-f]{64}$/;
// `tappad://<host>:<port>#token=<token>&fp=<sha256>`, or `https://<host>:<port>/#…` from Hosts released before the
// tappad link. `<host>` is a name, an IPv4 address, or a bracketed IPv6 address.
const LINK_PATTERN = /^(tappad:\/\/|https:\/\/)([^/?#@\s[\]]+|\[[0-9A-Fa-f:.]+\]):(\d{1,5})(\/?)(\?[^#]*)?#(.*)$/;

export type PairingLink = { host: string; port: number; token: string; fingerprint: string };
export type PairingLinkResult = ({ ok: true } & PairingLink) | { ok: false; error: string };
export type PairingQrResult =
  | { ok: true; token: string; fingerprint: string }
  | { ok: false; error: string };

export function normalizeHost(host: string) {
  return host.trim().toLowerCase().replace(/^\[/, '').replace(/\]$/, '').replace(/\.$/, '');
}

/**
 * Parses the pairing link a TapPad Host shows as its QR code and opens in the app. `fp` is the Host certificate
 * the app pins. The credentials sit in the fragment so no browser that opens an old https link sends them.
 */
export function parsePairingLink(data: string): PairingLinkResult {
  const text = data.trim();
  if (/^http:\/\//i.test(text)) {
    return { ok: false, error: 'This QR code is from an older TapPad Host. Update the Host to pair securely.' };
  }
  const match = LINK_PATTERN.exec(text);
  // The tappad link has no path; the older https link has exactly "/". Neither may carry a query.
  if (!match || match[5] !== undefined || (match[1] === 'https://') !== (match[4] === '/')) {
    return { ok: false, error: 'This QR code is not a local TapPad pairing link.' };
  }
  const [, , host, portText, , , fragment] = match;
  const port = Number(portText);
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    return { ok: false, error: 'This QR code is not a local TapPad pairing link.' };
  }

  const fields = new URLSearchParams(fragment);
  const entries = Array.from(fields.entries());
  const tokens = fields.getAll('token');
  const fingerprints = fields.getAll('fp');
  if (entries.length !== 2 || tokens.length !== 1 || fingerprints.length !== 1) {
    return { ok: false, error: 'This QR code has an invalid TapPad pairing payload.' };
  }

  const token = tokens[0];
  if (!/^[A-Za-z0-9_-]{1,256}$/.test(token)) {
    return { ok: false, error: 'This QR code contains an invalid TapPad pairing token.' };
  }
  const fingerprint = fingerprints[0];
  if (!FINGERPRINT_PATTERN.test(fingerprint)) {
    return { ok: false, error: 'This QR code contains an invalid TapPad certificate fingerprint.' };
  }

  return { ok: true, host: normalizeHost(host), port, token, fingerprint };
}

/** True when a parsed link names one of the selected Host's addresses and its port. */
export function linkMatchesHost(link: PairingLink, allowedHosts: readonly string[], expectedPort: number) {
  return link.port === expectedPort && allowedHosts.map(normalizeHost).includes(link.host);
}

export function parsePairingQrData(
  data: string,
  allowedHosts: readonly string[],
  expectedPort: number,
): PairingQrResult {
  const link = parsePairingLink(data);
  if (!link.ok) return link;
  if (link.port !== expectedPort) {
    return { ok: false, error: 'This QR code belongs to a different TapPad host port.' };
  }
  if (!linkMatchesHost(link, allowedHosts, expectedPort)) {
    return { ok: false, error: 'This QR code does not match the selected TapPad host.' };
  }
  return { ok: true, token: link.token, fingerprint: link.fingerprint };
}
