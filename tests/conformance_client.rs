//! Cross-library ONVIF conformance harness, client half.
//!
//! Loads the shared vectors under `conformance/vectors/client/` (synced
//! from `onvif-go`, schema v1), serves each recorded device response from a
//! fake HTTP device, and drives the real [`SoapClient`] method for the
//! action. Assertions target the typed parse result, not raw XML.
//!
//! `conformance/README.md` is the schema.

use std::collections::HashMap;
use std::path::Path;

use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use onvif_device_rs::client::{motion, notify, ClientError, SoapClient};

// ---------------------------------------------------------------------------
// Vector schema v1 (subset needed by the client half)
// ---------------------------------------------------------------------------

#[allow(dead_code)] // fields only needed to accept the shared JSON
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Vector {
    id: String,
    kind: String,
    #[serde(default)]
    profile: String,
    #[serde(default)]
    service: String,
    #[serde(default)]
    action: String,
    #[serde(default)]
    preconditions: Option<serde_json::Value>,
    #[serde(default)]
    http: Option<serde_json::Value>,
    #[serde(default)]
    request: Vec<String>,
    #[serde(default)]
    device_fixture: String,
    #[serde(default)]
    response: Vec<String>,
    #[serde(default)]
    normalize: Vec<String>,
    #[serde(default)]
    applicability: Option<Applicability>,
    expect: Expect,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Applicability {
    #[serde(default)]
    requires: Vec<String>,
}

#[allow(dead_code)] // some schema fields are only needed to accept the JSON
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Expect {
    #[serde(default)]
    http_status: Option<u16>,
    #[serde(default)]
    soap_action: String,
    #[serde(default)]
    assertions: Vec<serde_json::Value>,
    #[serde(default)]
    ok: Option<bool>,
    #[serde(default)]
    error: String,
    #[serde(default)]
    fields: HashMap<String, String>,
}

fn load_vectors(root: &Path, kind: &str) -> Vec<Vector> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("read vectors dir") {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("json") {
                let raw = std::fs::read_to_string(&path).expect("read vector");
                let v: Vector = serde_json::from_str(&raw)
                    .unwrap_or_else(|e| panic!("{}: schema v1: {e}", path.display()));
                if v.kind == kind {
                    out.push(v);
                }
            }
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

// ---------------------------------------------------------------------------
// Fake device: answers every request with one recorded response
// ---------------------------------------------------------------------------

async fn fake_device(response: String, status: u16) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let response = response.clone();
            tokio::spawn(async move {
                // Drain headers + body so the client never sees a reset.
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                loop {
                    match sock.read(&mut byte).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            head.push(byte[0]);
                            if head.ends_with(b"\r\n\r\n") {
                                break;
                            }
                        }
                    }
                }
                let head = String::from_utf8_lossy(&head).to_string();
                let len: usize = head
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("content-length:"))
                    .and_then(|l| l.split(':').nth(1))
                    .and_then(|v| v.trim().parse().ok())
                    .unwrap_or(0);
                let mut body = vec![0u8; len];
                let _ = sock.read_exact(&mut body).await;
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/soap+xml; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response.len(),
                    response
                );
                let _ = sock.write_all(reply.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    port
}

// ---------------------------------------------------------------------------
// Field assertions: every declared field must be checked exactly once
// ---------------------------------------------------------------------------

struct Fields<'a> {
    id: &'a str,
    left: HashMap<String, String>,
}

impl<'a> Fields<'a> {
    fn new(v: &'a Vector) -> Self {
        Self {
            id: &v.id,
            left: v.expect.fields.clone(),
        }
    }

    fn check(&mut self, path: &str, actual: &str) {
        let want = self
            .left
            .remove(path)
            .unwrap_or_else(|| panic!("{}: {path} checked but not declared", self.id));
        // Scalar values are strings in the vectors; compare numerically
        // when both sides parse as numbers (1 vs 1.0 is the same value).
        let equal = match (actual.parse::<f64>(), want.parse::<f64>()) {
            (Ok(a), Ok(b)) => (a - b).abs() < f64::EPSILON,
            _ => actual == want,
        };
        assert!(equal, "{}: {path}: got {actual:?}, want {want:?}", self.id);
    }

    fn done(self) {
        assert!(
            self.left.is_empty(),
            "{}: declared fields never checked: {:?}",
            self.id,
            self.left
        );
    }
}

fn expect_ok(v: &Vector) -> bool {
    v.expect
        .ok
        .unwrap_or_else(|| panic!("{}: expect.ok missing", v.id))
}

fn fault_code(err: &ClientError) -> String {
    match err {
        ClientError::Fault {
            code,
            subcode,
            reason,
        } => format!("{code} {subcode} {reason}"),
        // NotAuthorized faults are classified into the dedicated variant.
        ClientError::Unauthorized(reason) => format!("NotAuthorized {reason}"),
        other => panic!("expected a SOAP fault, got {other:?}"),
    }
}

/// Unix seconds -> civil (year, month, day, hour, minute, second).
fn civil_from_unix(unix: i64) -> (i64, i64, i64, i64, i64, i64) {
    let days = unix.div_euclid(86_400);
    let rem = unix.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d, rem / 3600, (rem % 3600) / 60, rem % 60)
}

// ---------------------------------------------------------------------------
// The test: one fake device per client vector
// ---------------------------------------------------------------------------

/// Client vectors where onvif-rs currently diverges from the shared
/// contract; each is tracked by an issue instead of silently passing.
const KNOWN_DIVERGENCES: &[(&str, &str)] = &[];

/// Capabilities this harness implements (schema v1.1 applicability).
/// The pull-point dance is covered by tests/events_pullpoint.rs instead.
const HARNESS_CAPABILITIES: &[(&str, bool)] =
    &[("live-flow", false), ("multi-response-device", false)];

/// First capability the vector requires that the harness does not have.
fn missing_capability(v: &Vector, capabilities: &[(&str, bool)]) -> Option<String> {
    let required = v.applicability.as_ref()?.requires.as_slice();
    required
        .iter()
        .find(|capability| {
            !capabilities
                .iter()
                .any(|(name, implemented)| name == &capability.as_str() && *implemented)
        })
        .cloned()
}

#[tokio::test]
async fn every_client_vector_passes() {
    let vectors = load_vectors(Path::new("conformance/vectors"), "client");
    assert!(vectors.len() >= 16, "expected the P0 client set");

    let mut failures: Vec<String> = Vec::new();
    for v in &vectors {
        if let Some((_, reason)) = KNOWN_DIVERGENCES.iter().find(|(id, _)| *id == v.id) {
            eprintln!("skip {}: {reason}", v.id);
            continue;
        }
        // Schema v1.1 applicability: a vector that requires a capability
        // this harness does not implement is skipped by name, never silently.
        if let Some(missing) = missing_capability(v, HARNESS_CAPABILITIES) {
            eprintln!("skip {}: harness lacks capability {missing:?}", v.id);
            continue;
        }
        let response = v.response.join("\n");
        // The recorded device behavior decides the HTTP status: a SOAP
        // Fault was a 400, a well-formed but unusable response (for
        // example an empty tt:Uri) was a 200 the client had to reject.
        let status = if response.contains("Fault>") {
            400
        } else {
            200
        };
        let port = fake_device(response.clone(), status).await;
        let endpoint = format!("http://127.0.0.1:{port}/onvif/device_service");
        let media2_endpoint = format!("http://127.0.0.1:{port}/onvif/media2_service");
        let client = SoapClient::new(&endpoint).expect("client");
        let mut fields = Fields::new(v);

        match v.action.as_str() {
            "GetDeviceInformation" if expect_ok(v) => {
                let info = client
                    .get_device_information()
                    .await
                    .expect("device information");
                fields.check("device.manufacturer", &info.manufacturer);
                fields.check("device.model", &info.model);
                fields.check("device.firmware_version", &info.firmware_version);
                fields.check("device.serial_number", &info.serial_number);
                fields.check("device.hardware_id", &info.hardware_id);
            }
            "GetDeviceInformation" => {
                let err = client.get_device_information().await.expect_err("fault");
                let code = fault_code(&err);
                assert!(
                    code.contains(&v.expect.error),
                    "{}: fault {code:?} does not carry {:?}",
                    v.id,
                    v.expect.error
                );
            }
            "GetSystemDateAndTime" => {
                let t = client.get_device_time().await.expect("device time");
                let (y, _, _, h, _, _) = civil_from_unix(t.utc.unix);
                fields.check("device.date_time_type", &t.date_time_type);
                fields.check("device.utc_year", &y.to_string());
                fields.check("device.utc_hour", &h.to_string());
            }
            "GetCapabilities" => {
                let caps = client.get_capabilities().await.expect("capabilities");
                fields.check(
                    "device.capabilities.device_xaddr",
                    &caps.device.expect("device section").x_addr,
                );
                fields.check(
                    "device.capabilities.media_xaddr",
                    &caps.media.expect("media section").x_addr,
                );
                fields.check(
                    "device.capabilities.events_xaddr",
                    &caps.events.expect("events section").x_addr,
                );
            }
            "GetProfiles" if v.id.contains("media2") => {
                let profiles = client
                    .media2_get_profiles(&media2_endpoint, "", &[])
                    .await
                    .expect("media2 profiles");
                let p = &profiles[0];
                fields.check("media2.profiles[0].token", &p.token);
                let enc = p.video_encoder.as_ref().expect("encoder");
                fields.check("media2.profiles[0].encoding", &enc.encoding);
                fields.check(
                    "media2.profiles[0].width",
                    &enc.resolution.width.to_string(),
                );
            }
            "GetProfiles" => {
                let profiles = client.get_profiles().await.expect("profiles");
                fields.check("media.profiles[0].token", &profiles[0].token);
                let enc = profiles[0]
                    .video_encoder_configuration
                    .as_ref()
                    .expect("encoder");
                fields.check("media.profiles[0].encoding", &enc.encoding);
                let width = enc.resolution.as_ref().expect("resolution").width;
                fields.check("media.profiles[0].width", &width.to_string());
                fields.check("media.profiles[1].token", &profiles[1].token);
                let width = profiles[1]
                    .video_encoder_configuration
                    .as_ref()
                    .expect("encoder")
                    .resolution
                    .as_ref()
                    .expect("resolution")
                    .width;
                fields.check("media.profiles[1].width", &width.to_string());
            }
            "GetStreamUri" => {
                if expect_ok(v) {
                    let uri = client.get_stream_uri("main").await.expect("stream uri");
                    fields.check("media.stream_uri", &uri.uri);
                } else {
                    // Well-formed response, unusable URI: the client must
                    // reject it with diagnostics instead of returning "".
                    let err = client
                        .get_stream_uri("main")
                        .await
                        .expect_err("empty uri must be rejected");
                    let msg = err.to_string();
                    assert!(
                        msg.contains("empty media URI"),
                        "{}: error {msg:?} does not mention the empty media URI",
                        v.id
                    );
                }
            }
            "GetSnapshotUri" => {
                let uri = client.get_snapshot_uri("main").await.expect("snapshot uri");
                fields.check("media.snapshot_uri", &uri.uri);
            }
            "GetConfigurations" => {
                let configs = client
                    .ptz_get_configurations()
                    .await
                    .expect("ptz configurations");
                fields.check("ptz.configurations[0].token", &configs[0].token);
                fields.check("ptz.configurations[0].node_token", &configs[0].node_token);
            }
            "GetStatus" => {
                let status = client.ptz_get_status("main").await.expect("ptz status");
                let pan_tilt = status.position.pan_tilt.expect("pan/tilt");
                fields.check("ptz.status.pan", &pan_tilt.x.to_string());
                fields.check("ptz.status.tilt", &pan_tilt.y.to_string());
                fields.check(
                    "ptz.status.zoom",
                    &status.position.zoom.expect("zoom").x.to_string(),
                );
            }
            "Notify" => {
                let messages = notify::parse_notify_events(&response).expect("notify parse");
                let msg = messages.first().expect("one notification");
                assert!(
                    motion::is_motion_topic(&msg.topic),
                    "{}: not a motion topic",
                    v.id
                );
                let alarm = motion::parse_motion_alarm(msg).expect("motion alarm");
                fields.check("events.cell_motion.topic", &msg.topic);
                fields.check("events.cell_motion.is_motion", &alarm.active.to_string());
            }
            other => failures.push(format!("{}: no harness arm for action {other}", v.id)),
        }
        if v.action != "GetDeviceInformation" || expect_ok(v) {
            fields.done();
        }
    }
    assert!(
        failures.is_empty(),
        "conformance failures:\n{}",
        failures.join("\n")
    );
}
