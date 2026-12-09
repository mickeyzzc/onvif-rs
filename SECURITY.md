# Security Policy

## Supported versions

Only the latest tagged release and the current `main` branch receive
security fixes. The crate is published to crates.io as `onvif-device-rs`;
older tags are end-of-life — upgrade is a version bump.

| Version | Supported |
|---------|-----------|
| latest tag | ✅ |
| `main` | ✅ (fixes land here first, PR-only) |
| older tags | ❌ end-of-life |

## Reporting a vulnerability

**Please do not open a public issue for security problems.**

- Prefer a private [GitHub security advisory](https://github.com/mickeyzzc/onvif-rs/security/advisories/new).
- Alternatively email the maintainer (see the GitHub profile); include
  `onvif-rs security` in the subject.

Include reproduction details (SOAP request/response bodies, captures)
when possible. You will get an acknowledgement within 7 days. Urgent
fixes are released as patch versions out of band; otherwise they ship
with the next capability package (merge ≠ release — see
`CONTRIBUTING.md`).

## Scope

Security-relevant surfaces maintained by this library:

- SOAP/XML parsing of **untrusted** client requests, with bounded bodies,
  panic isolation per handler, and replay-guarded authentication.
- WS-UsernameToken verification (digest + plaintext, fail-closed since
  v0.3.0) and per-source auth lockout.
- WS-Discovery responder (multicast, untrusted by definition).

Out of scope: consumers' TLS termination, credential storage, HTTP server
hardening beyond the library's own limits (those belong to the embedding
application).

## Security posture

Defaults are chosen to fail closed:

| Surface | Default | Rationale |
|---|---|---|
| SOAP server authentication | Credentials required: an empty password refuses to start unless `allow_no_auth = true` is set deliberately | An open ONVIF server is an open camera-control plane |
| WS-Security | UsernameToken PasswordText/PasswordDigest, verified in constant time; an empty password never authenticates | ONVIF's baseline token |
| HTTP Digest | Off by default (`http_digest`); when enabled, nonces expire after 300 s and `nc` must advance | Profile S deployments without TLS |
| TLS listener | Off (`tls` cargo feature); certificate and key are both-or-neither, with no silent plaintext fallback | Transport belongs to the embedder |
| Client TLS | Not supported (`http://` only) | The library carries no TLS client stack |
| IP address filter | Not installed unless the host adds one; enforced before SOAP processing (403) | Defense in depth |

Enforcement: `src/server.rs` (`validate_config`, Digest gate), `src/auth.rs`
(token verification), `src/device.rs` (IP filter management).

## Safe harbor

Fuzzing and penetration testing against your own deployments, and
submitting crashers found by the in-repo property tests, are welcome —
please still report anything that survives them privately first.
