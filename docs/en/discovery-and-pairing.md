# Discovery and pairing

*Español: [../descubrimiento-y-emparejamiento.md](../descubrimiento-y-emparejamiento.md)*

How a Worker finds the Master on the network and pairs with a short code, without typing IPs or configuring anything. How to use it: [README](../../README.en.md) and [quickstart](quickstart.md). This document explains how it works inside.

```
Master:  fusion master start
Master:  fusion master pair       → "Code: 482-913 (valid 10 min, one use)"
Worker:  fusion worker join       → finds the Master, asks for the code and is paired
Worker (later): fusion worker join   → connects by itself, even if the IP changed
```

Principles:
- mDNS on every suitable interface.
- Direct Ethernet cable without DHCP, through link-local IPv6.
- The Master's identity does not depend on its IP.
- Short one-time code, with expiry and a limit on tries.
- Workers already authorised reconnect by themselves.
- **Discovering never authorises.**

## 1. The Master's identity

- The Master has its own CA (self-signed, 10 years), kept in its data folder.
- Its TLS certificate always carries the fixed name **`fusion-master`**, plus `--advertise-host` (if given) and all its local non-loopback IPs.
- Workers connect with the name `fusion-master`. Security does not depend on the name: only a certificate signed by **its** CA, which the Worker already stored, is valid. Two clusters using the same name is not a problem.
- Each Worker's certificate (`CN = node_id`, client authentication only) lasts 1 year and is renewed by itself: with 4 months left the Worker asks for another, with a new key, over the connection it already has, uses it once and only then replaces the old one. Jobs go on. A revoked Worker cannot renew.

## 2. mDNS announcement and search

**Master:**
- Announces `_fusion._tcp.local.` on every active interface except loopback. The SRV points to `<instance>.local.`, not to the machine name, so two machines with the same name do not mix addresses.
- Listens on `[::]` by default (IPv4 and IPv6 at once): a direct cable without DHCP only has `fe80::` addresses. If forced to `0.0.0.0`, it announces no IPv6.
- Instance name: `<machine>-<first 4 hex of the CA fingerprint>`.
- SRV: node port (50052).
- TXT: `v=1`, `ca=<first 16 hex of the CA fingerprint>`, `pair=<code pairing port>` and `approve=<TLS pairing port>`. Only ports that are really open are announced.
- Options: `--no-mdns`, and `--mdns-interface <name>` (repeatable) to limit it, for example to leave out `docker0`.

**Worker:**
- Searches for about 3 s (up to 9 if none answers) and groups addresses by instance, CA and port (two announcements with the same name and a different CA are not mixed).
- Remembers the addresses that worked. Tries each address for at most 4 s, and at most 8 addresses per announcement, so a fake announcement cannot block reconnection.
- Order: Ethernet before Wi-Fi; within each interface, IPv4, then global IPv6 and last link-local IPv6.
- `fusion worker discover` lists the visible Masters.

**Direct cable without DHCP:** Linux gives an `fe80::/64` address to every active Ethernet interface even without a router, so mDNS and the connection work without configuring IPs. Typed by hand, an `fe80::` address needs its interface (`fusion worker join fe80::1%enp0s25`).

## 3. Code pairing (SPAKE2)

A 6-digit code cannot be used as a key directly: whoever watches one exchange would brute-force it in milliseconds. So Fusion uses **SPAKE2** (RustCrypto's `spake2` crate, the same scheme as Magic Wormhole). Each connection lets an attacker try **one** code, and none can be tried offline.

**`fusion master pair [--ttl 10m] [--require-approval]`:**
- Makes a 6-digit code with a secure random generator and stores it with its expiry (10 min by default), 3 tries and a single use.
- There is **only one active code**: making another cancels the previous one.
- Waits and shows the result ("thinkpad-t410 joined" or "code expired").

**Protocol** (`CodePairingService`, port 50054, no TLS: SPAKE2 gives all the security):

1. Worker → Master: name and its SPAKE2 message.
2. Master: checks there is a valid code with tries left, **takes one try before answering**, and sends its SPAKE2 message, the CA and a MAC of the CA.
3. Worker: if the MAC does not match, "wrong code or Master not authentic" and it stops. If it matches, the CA is authenticated without comparing fingerprints. It sends its certificate request (CSR) with its MAC.
4. Master: checks the MAC and the CSR, marks the code **used**, signs the certificate and returns it. With `--require-approval`, it stays pending until `fusion master approve`.

**Limits:**
- 3 sessions per code; then the code is cancelled.
- One pairing session per second on the whole Master, and 10 s at most per session.
- An attacker has 3 chances in 1,000,000 before burning the code, and then needs the operator to make another.

**Old flow:** `fusion worker join <ip> --fingerprint <fingerprint>` with `fusion master pending|approve|reject` is still available. Requests are limited to 1 per second and 32 pending.

## 4. Reconnection

- `fusion worker join` with no arguments:
  - **With a stored identity:** uses the stored CA. Searches by mDNS for the instance whose `ca=` matches, with the last good address as a fallback. TLS with the stored CA discards fake announcements.
  - **Without an identity:** searches for Masters. If there is one, asks for the code; if there are several, lists them to choose with `--master <instance>`.
- On every retry it searches for the Master again, so it keeps working if the Master changes IP or interface. It first tries the address it was given and the last 5 where it found it, then mDNS; so a laptop that loses its cable goes on over Wi-Fi if it ever reached the Master that way.
- `fusion worker install` keeps the Worker as a user service that starts by itself.

## 5. Revocation

- `fusion master revoke <node>`: the node is refused on every connection, its job channel is closed and its unfinished jobs are cancelled.
- `fusion master forget <node>`: deletes a revoked node's records, except the pieces of batches it did; its identity stays blocked.

## 6. Commands

| Command | What it does |
| --- | --- |
| `fusion master start` | `--advertise-host` optional; `--no-mdns`, `--mdns-interface`, `--pairing-code-bind` |
| `fusion master pair` | Makes a code and waits |
| `fusion master revoke <node>` / `forget <node>` | Expels a node / deletes its records |
| `fusion worker join` | No arguments: searches, asks for the code or reconnects. `--code` for non-interactive use; `--master <ip\|instance>` to choose |
| `fusion worker discover` | Lists the visible Masters |

## 7. Risks and limits

| Risk | What happens | What to do |
| --- | --- | --- |
| A firewall blocks UDP 5353 (mDNS) or ports 50052/50054 | No discovery | `--master <ip>`; the Worker also tries the last good address. `fusion worker discover` and `fusion doctor` diagnose it |
| Avahi already listens on 5353 | — | `mdns-sd` uses `SO_REUSEPORT` and lives alongside Avahi |
| NetworkManager turns the cable off when DHCP fails | No `fe80::` on a direct cable | Check with `ip -6 addr`; if so, set `ipv6.method link-local` on that connection |
| Several interfaces (Ethernet + Wi-Fi, docker, VPN) | It may use the wrong interface | Preference order and `--mdns-interface` |
| Fake mDNS announcements | A Worker tries to connect to an impostor | TLS with the stored CA refuses it; while pairing, the impostor only gets one try |
| The code is stored in clear in the Master's database | Whoever reads the database can pair while the code lasts | The database is in the Master's private folder, which already holds the CA key. Short life and one use |
| A Worker is off (or without its Master, or with a Master from before renewals) for the last 4 months of its certificate | It ends: the Master refuses it and the Worker says so | Pair it again as a new Worker |
