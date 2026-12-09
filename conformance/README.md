# ONVIF Conformance Vectors

Language-neutral ONVIF vectors shared by `onvif-go`, `onvif-rs` and
`onvif-c`. The point is that one protocol fact is asserted in all three
libraries, instead of relying on manual twin discipline.

This directory is the **canonical source** (schema v1). Consumers copy
`vectors/` and `matrix.json` into their own repo pinned to a commit, with
a checksum manifest; no submodule, no network access at test time.

## Layout

```
conformance/
├── README.md              this file (schema v1 + normalization rules)
├── matrix.json            supported client x server combinations (P2)
└── vectors/
    ├── server/<service>/  HTTP request -> expected SOAP response
    └── client/<service>/  device SOAP response -> expected parse result
```

File names are `<action>.<case>.json` / `<action>.<case>.json`; every
vector has a unique `id` of the form `<kind>/<service>/<action>/<case>`.

## Common fields

| Field | Type | Required | Meaning |
|---|---|---|---|
| `id` | string | yes | Unique, matches `<kind>/<service>/<action>/<case>` |
| `kind` | `"server"` \| `"client"` | yes | Must match the directory |
| `profile` | `"S"` \| `"T"` \| `"M"` | no | ONVIF profile the case belongs to |
| `service` | string | yes | `device`, `media`, `media2`, `ptz`, `events`, `imaging`, `analytics`, `security`, `discovery` |
| `action` | string | yes | ONVIF action local name (`GetProfiles`, `PullMessages`, …) |
| `preconditions` | object | no | See below |
| `normalize` | string[] | no | Normalization rules applied before comparison |
| `expect` | object | yes | Kind-specific expectations |

### `preconditions`

| Value | Meaning |
|---|---|
| `{"auth": "none"}` | Server has no credentials configured (or the action is pre-auth); the harness sends no token |
| `{"auth": "required"}` | Server is configured with credentials; the harness must send a valid WS-Security UsernameToken |
| `{"auth": "reject"}` | Server is configured with credentials; the harness deliberately sends no token and expects rejection |

## Server vectors

```json
{
  "http": { "method": "POST", "path": "/onvif/device_service", "headers": { "Content-Type": "application/soap+xml; charset=utf-8" } },
  "request": ["<line 1>", "<line 2>"],
  "expect": {
    "http_status": 200,
    "soap_action": "GetProfilesResponse",
    "assertions": [
      { "xpath": "//trt:Profiles/@token", "op": "present" }
    ]
  }
}
```

- `request` is an array of lines; harnesses join with `\n`. The one
  placeholder is `{{primary_profile_token}}` (the server's first profile
  token) so the same request works against every implementation.
- `expect.http_status` (int) is required.
- `expect.soap_action` is the response body element local name
  (omitted when a fault is expected).
- `expect.assertions[]`: `xpath` + `op` + optional `value`.
  `op` is one of `present`, `absent`, `equals`, `starts_with`, `matches`.
  **Prefixes in XPath are aliases**: the harness resolves them by the
  namespace URI of the ONVIF spec prefix (e.g. `trt` =
  `http://www.onvif.org/ver10/media/wsdl`), so a device that uses
  different prefixes still matches.

## Client vectors

```json
{
  "device_fixture": "generic",
  "response": ["<line 1>", "<line 2>"],
  "expect": { "ok": true, "fields": { "media.profiles[0].token": "Profile_1" } }
}
```

- `expect.ok` (bool) is required.
- When `ok` is true, `expect.fields` maps a documented path to the
  expected scalar value (`[index]` is allowed). Scalars compare
  **numerically** when both sides parse as numbers (`1` == `1.0`). Each harness maps the
  path to its own public model; the path vocabulary is
  `<domain>.<field>` (`device.manufacturer`, `media.stream_uri`,
  `media.profiles[0].token`, `ptz.status.pan`,
  `events.motion.state`, …).
- When `ok` is false, `expect.error` is the fault code local name
  (`NotAuthorized`, `NotSupported`, …) or, when the response is
  well-formed but semantically unusable, a shared client validation
  error name: `EmptyMediaUri` (a `tt:Uri` element that is present but
  empty). Harnesses map their native error to the shared name.
- `device_fixture` names the captured device behavior; `generic` means
  spec-normal behavior, `quirk-*` names a known firmware deviation.

## Normalization rules (v1)

Applied in order before comparison. **Every rule must be a whitelist**:
it masks exactly one volatile thing and nothing else.

| Rule | Masks | Never masks |
|---|---|---|
| `wsu-timestamp` | `wsu:Created` / `wsu:Expires` text | any other element text |
| `message-id` | `wsu:MessageID` text | addresses, URIs |
| `nonce` | `wsse:Nonce` text | any other security field |
| `utc-time` | `tt:UTCDateTime` subtree, `tt:UtcTime` text | media URIs, tokens |
| `session-id` | the id segment after `/sub/` in subscription addresses | host, path scheme |

A harness implementing a rule must pass two tests: two documents that
differ only in the masked field compare equal, and a document with any
other byte changed compares different. The reference implementation and
its tests live in `conformance_test.go` at the repository root.

## Applicability (v1.1, additive)

A vector applies to every harness of its `kind` that covers its `service`.
The optional `applicability.requires` array narrows that: the harness must
declare every listed capability.

| Capability | Meaning |
|---|---|
| `live-flow` | the vector needs a live multi-step device flow (for example a pull-point subscription dance), not one request/response |
| `multi-response-device` | the fake device must answer differently per path or per call |

A harness may skip a vector only in one of these cases, never silently:

1. it lacks a capability the vector requires (log the capability);
2. the vector's kind or service is outside the harness's declared surface
   (for example a server-only harness and a client vector);
3. a tracked implementation divergence exists (the skip names the issue).

Harness capability sets and surface limits live in the harness code.

## Sync policy

- This repo is canonical for schema v1; the copies in `onvif-rs` /
  `onvif-c` carry a `MANIFEST` with the source commit and SHA-256 per file.
- Updating a vector: change it here, bump the manifest in consumers in the
  same PR that updates their harness.
- Vectors contain no credentials and no private addresses (RFC 5737
  documentation ranges only).
