/* Android 11+ wireless debugging pairing.
   AOSP `packages/modules/adb/docs/dev/adb_wifi.md`: the host shows a QR whose
   payload is

     WIFI:T:ADB;S:<instance>;P:<password>;;

   The device camera sees `T:ADB` and starts a pairing server under that exact
   mDNS instance name; the host resolves it through `adb mdns services` and then
   runs `adb pair <ip:port> <password>`. `;` separates the tokens, so it can
   never appear inside either value. Both secrets are 10 characters. */

export const PAIRING_SERVICE = '_adb-tls-pairing._tcp';
export const CONNECT_SERVICE = '_adb-tls-connect._tcp';

/* Ambiguous glyphs (l/I/1 and O/0) are left out: the password can be read off
   the screen and typed as a fallback, and neither value may contain `;`. */
const CHARSET = 'abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789';

/** `length` characters from the pairing alphabet. `bytes` is injectable so the
 *  generator can be tested without touching the platform RNG. */
export function randomToken(length: number, bytes?: Uint8Array): string {
  const source = bytes && bytes.length >= length ? bytes : crypto.getRandomValues(new Uint8Array(length));
  let out = '';
  for (let i = 0; i < length; i += 1) out += CHARSET[source[i] % CHARSET.length];
  return out;
}

/** The instance name the QR asks the device to advertise (`studio-` + 10). */
export function pairingInstance(bytes?: Uint8Array): string {
  return `studio-${randomToken(10, bytes)}`;
}

/** The 10-character shared secret used both in the QR and by `adb pair`. */
export function pairingPassword(bytes?: Uint8Array): string {
  return randomToken(10, bytes);
}

/** The exact string the QR code has to encode. */
export function pairingPayload(instance: string, password: string): string {
  return `WIFI:T:ADB;S:${instance};P:${password};;`;
}

/** What the user should type on the device when using the pairing-code flow
 *  instead of the camera: `adb pair <ip:port> <code>`. */
export function pairingCommand(address: string, code: string): string {
  return `adb pair ${address} ${code}`;
}
