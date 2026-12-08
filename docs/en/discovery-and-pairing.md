# Zero-configuration discovery and pairing

*Español: [../descubrimiento-y-emparejamiento.md](../descubrimiento-y-emparejamiento.md)*

Status: **completion criterion met on the machines on 2026-12-01**, with one test still pending on the machines (Phase 3.5, an early part of Phase 6). Implemented: every section (3.1 stable identity, 3.2 mDNS, 3.3 code with SPAKE2, 3.4 reconnection, 3.5 revocation, and also `master forget`). Also D1: the Worker and the Master negotiate the protocol version when registering (see `crates/fusion-network/src/protocol.rs`). mDNS validated on the machines on 2026-12-01, and D1 with an earlier binary on 2026-12-07; connecting only over `fe80::` is still missing on the machines. Differences from the design: the SPAKE2 exchange is two gRPC calls (`StartCodePairing` and `FinishCodePairing`) and the Master keeps the session in memory for 10 s at most; a paired Worker only searches with mDNS when no known address answers (the remembered ones are tried first, because it is faster).

## 1. Starting point (before Phase 3.5)

Review of the implementation after Phase 3a, before this phase (kept for reference).

### Certificates (`fusion-network`)

| Item | Then | Problem |
| --- | --- | --- |
| Master CA | Self-signed, 10 years, `ca.pem` + `ca-key.pem` in the data directory. | None. Kept. |
| Master TLS certificate | Regenerated at each start. Its only SAN is `--advertise-host`, which defaults to `127.0.0.1`. | If the option is forgotten or the IP changes (DHCP, switching from cable to Wi-Fi), Workers cannot verify the Master. |
| Worker certificate | `CN = node_id`, `clientAuth` only, 1 year. Signed when the CSR is approved. | None for this phase. No renewal or revocation. |
| Validation on the Worker | `domain_name(<Master IP>)` and the CA saved in `worker-<id>/ca.pem`. | Depends on the IP. |

### Pairing

1. The Worker downloads the CA over plain HTTP (port 50053).
2. The user checks it by comparing the 64-character SHA-256 fingerprint.
3. The Worker sends its CSR over TLS without client authentication (port 50051, `PairingService`) and polls the state every 2 s.
4. In another terminal on the Master: `fusion master pending` and `fusion master approve <UUID>`.

Problems:
- `worker join` **always** requires the IP and `--fingerprint`, even with a saved identity, and downloads the CA again.
- `RequestPairing` has no rate limit: anyone on the network can fill the pending table.
- There is no `revoke`. If pairing becomes easier, there must be a way to expel a node.

### CLI

`master start --advertise-host`, `master pending|approve|reject`, `worker join <ip> --fingerprint ... [--recover-node-id]`, `nodes list|show`, `job ...`.

## 2. Goal

```
ASUS:  fusion master start
ASUS:  fusion master pair            → "Code: 482-913 (valid 10 min, single use)"
T410:  fusion worker join            → finds the Master, asks for the code, gets paired
T410 (next times): fusion worker join  → connects by itself, even if the IP changes
```

Requirements:
- mDNS on every compatible interface.
- Direct Ethernet without DHCP, using link-local IPv6.
- A Master identity that does not depend on the IP.
- A short single-use code, with expiry and an attempt limit.
- Automatic reconnection of Workers already authorized.
- **Discovering never authorizes.**

## 3. Proposed changes

### 3.1 Stable Master identity

- The Master's TLS certificate always carries the fixed DNS SAN **`fusion-master`**. It also adds `--advertise-host` (if given) and every non-loopback local IP, so older Workers, which validate by IP, keep working.
- New Workers connect with `domain_name("fusion-master")`. Security does not depend on the name: only a certificate signed by **their** CA, which the Worker has already saved, is valid. Two clusters using the same name is not a problem.
- `--advertise-host` becomes optional.

### 3.2 mDNS announcement and discovery (`mdns-sd` crate)

**Master:**
- Announces `_fusion._tcp.local.` on every active interface except loopback. The SRV points to `<instance>.local.`, not to the computer's name, so two computers with the same name (e.g. `pop-os`) do not mix addresses.
- Listens on `[::]` by default (IPv4 and IPv6 at once): with a direct cable without DHCP there are only `fe80::` addresses. If forced to `0.0.0.0`, it does not announce IPv6 addresses.
- Instance name: `<hostname>-<first 4 hex of the CA fingerprint>`.
- SRV: node port (50052).
- TXT: `v=1`, `ca=<first 16 hex of the CA fingerprint>`, `pair=<code pairing port>` and `approve=<TLS pairing port>` (to wait for approval with `--require-approval`). The ports really open are announced and, if the node service listens on a single IP, only that address.
- Options: `--no-mdns`, and `--mdns-interface <name>` (repeatable) to limit it, for example to leave out `docker0`.

**Worker:**
- Searches for about 3 s and groups the addresses by instance, CA and port (two announcements with the same name and a different CA are not mixed). `mdns-sd` returns IPv6 addresses with their `scope_id`.
- A paired Worker remembers the addresses and port that worked; it tries each address with a 4 s limit and at most 8 addresses per announcement, so a fake announcement cannot block reconnection.
- It tries the addresses in this order:
  1. Ethernet before Wi-Fi, using the interface classification `fusion-discovery` already has.
  2. Within each interface: IPv4, global IPv6 and finally link-local IPv6.
- The connection uses its own TCP connector (`Endpoint::connect_with_connector`) that opens a `SocketAddrV6` with its `scope_id`. The hyper URI does not accept zones (`%enp3s0`), but tonic still applies TLS over that connector.
- Diagnostic command: `fusion worker discover` lists the Masters it can see.

**Direct Ethernet without DHCP:** Linux gives an `fe80::/64` address to every active Ethernet interface even without a router, so mDNS over IPv6 and the connection work without setting up IPs. Typed by hand, an `fe80::` address needs its interface (`fusion worker join fe80::1%enp0s25`); without it, it is refused with a message that explains why.

### 3.3 Pairing with a code (SPAKE2)

A 6-digit code cannot be used directly as a key (for example with HMAC): anyone who observes an exchange would brute-force it in milliseconds. That is why a **PAKE** is used (SPAKE2, RustCrypto's `spake2` crate, the same scheme Magic Wormhole uses). Each connection lets an attacker try **a single** code, and no more can be tried offline.

**Creation (`fusion master pair [--ttl 10m] [--require-approval]`):**
- Creates a 6-digit code with a cryptographically secure random generator (CSPRNG) and stores it in the `pairing_codes` table with: expiry (10 min by default), 3 attempts at most, single use, and a state.
- There is only **one active code** at a time: creating another invalidates the previous one.
- The command waits and shows the outcome: "thinkpad-t410 has joined" or "code expired".

**Protocol** (gRPC service `CodePairingService` in plain text, port 50054; all the security comes from the PAKE):

1. Worker → Master: `name`, `msg_spake_W`.
2. Master:
   - Checks that there is an active code, not expired, with attempts left.
   - **Uses up an attempt before answering.** Each session is a guess, whether or not the attacker finishes it.
   - Answers: `msg_spake_M`, `ca_pem` and `MAC_K("master" ‖ transcript ‖ ca_pem)`.
3. Worker:
   - If the MAC does not match: "wrong code or Master not authentic", and it aborts. A fake Master only gets one guess.
   - If it matches, the CA is authenticated **without the long fingerprint**. It sends `csr_pem` and `MAC_K("worker" ‖ transcript ‖ csr_pem)`.
4. Master:
   - Verifies the MAC and the CSR, marks the code as **used** and signs the certificate.
   - Records it in `pairing_requests` (state 2, as `approve` does).
   - Returns `certificate_pem` and a MAC.
   - With `--require-approval`, it stays pending until `fusion master approve`, as before.

**Limits:**
- 3 sessions per code; when they are used up, the code is invalidated.
- At most one pairing session per second in the whole Master.
- A 10 s timeout per session.
- The probability that an attacker guesses right before burning the code is 3 in 1,000,000, and then they must ask the operator for another code.

**Authorization:** it comes from the code, which the operator creates on purpose. Discovering a Master over mDNS grants nothing.

### 3.4 Automatic reconnection

- `fusion worker join` without arguments:
  - **With a saved identity:** uses the saved CA, with no download or fingerprint. Searches with mDNS for the instance whose `ca=` matches, with the last good address as a fallback, and connects. TLS with the saved CA discards fake announcements.
  - **Without an identity:** searches for Masters. If there is one, it asks for the code; if there are several, it lists them to choose with `--master <instance>`.
- `worker-identity.json` gets the optional field `last_master_addresses` (`#[serde(default)]`), compatible in both directions.
- The 3a reconnection loop discovers the Master again on each retry, so it keeps working if the Master changes IP or interface.
- Next step, in Phase 6: a systemd user service.

### 3.5 Basic revocation

- `fusion master revoke <node>` adds the node to a new table, `revoked_nodes`. A new state in `pairing_requests` cannot be used because its `CHECK (state IN (1,2,3))` cannot be changed in SQLite.
- `register`, `heartbeat`, `update_resources` and `job_channel` refuse revoked nodes.
- If the revoked Worker is connected, its job channel is closed.

### 3.6 Resulting CLI

| Command | Change |
| --- | --- |
| `fusion master start` | `--advertise-host` optional; `--no-mdns`, `--mdns-interface`, `--pairing-code-bind`. |
| `fusion master pair` | **New**: creates a code and waits. |
| `fusion master revoke <node>` | **New.** |
| `fusion worker join` | Without arguments: discovers, asks for the code or reconnects. `--code` for non-interactive use. `--master <ip\|instance>` to force one. `<ip> --fingerprint` stays (old flow). |
| `fusion worker discover` | **New**: diagnostics. |

## 4. Compatibility with nodes already paired

- **Nothing stored changes:** the CA, the Worker certificates, `worker-identity.json`, `worker-<id>/` and the `pairing_requests` and `nodes` tables stay the same. Tables are only **added** (`pairing_codes`, `revoked_nodes`), plus an optional field in the JSON.
- **New Worker with an old identity:** reuses the saved CA and connects without pairing again.
- **Old Worker with a new Master:** `PairingService` (50051) and the CA download (50053) stay active, and the Master's certificate includes the local IPs. The `--fingerprint` flow works the same.
- **New Worker with an old Master:** there is no mDNS announcement, so `--master <ip>` is used and, for pairing, the old fingerprint flow.
- **Tests:** `phase1_pairing.rs` and `phase3_jobs.rs` are kept, and a test is added of a node paired with the old flow that reconnects with the new binary.

## 5. Risks

| Risk | Impact | Mitigation |
| --- | --- | --- |
| A firewall blocks UDP 5353 (mDNS) or ports 50052/50054. | No discovery. | Fallback with `--master <ip>` and the last known address. `fusion worker discover` diagnoses it. Document ufw and firewalld. |
| Avahi already listens on 5353. | Socket conflict. | `mdns-sd` uses `SO_REUSEPORT` and coexists with Avahi. Validate on Pop!_OS and Fedora. |
| NetworkManager turns off the wired connection if DHCP fails. | No `fe80::` with a direct cable. | Check it on both machines (`ip -6 addr`). If it happens, document `ipv6.method link-local` or `ipv4.method link-local`. |
| Several interfaces (Ethernet + Wi-Fi, docker, VPN). | Connection over the slow or wrong interface. | Preference order and `--mdns-interface`. |
| Fake mDNS announcements. | A Worker tries to connect to an impostor. | TLS with the saved CA refuses it; when pairing, the impostor only gets one guess of the code. |
| Brute force on the code. | Unauthorized pairing. | SPAKE2, 3 attempts per code, expiry, single use, 1 session/s. |
| Maturity of the `spake2` crate. | A cryptographic bug. | Use the stable 0.4 version (not 0.5-pre), pinned in `Cargo.lock`. Test vectors and interoperability tests. No home-made cryptography. |
| Code stored in clear in SQLite. | Whoever reads the database can pair while the code is valid. | The database is in the Master's private directory, which already holds the CA key (a bigger risk). Short life and single use. |
| Flood of `RequestPairing` (old flow). | Pending table full. | Implemented: 1 request per second and 32 pending at most. |
| The development environment (VS Code in Flatpak) does not allow multicast. | mDNS cannot be tested there. | Unit tests of address ordering and filtering; integration with `--no-mdns --master 127.0.0.1`; real validation on the ASUS and the T410. |
| One-year Worker certificates without renewal. | Nodes will stop connecting within a year. | Outside this phase, but noted in the ROADMAP. |
