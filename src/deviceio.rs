//! ONVIF DeviceIO Service handlers (ver10/deviceIO/wsdl) — the alarm I/O
//! family: relay outputs with live logical state, digital inputs, and the
//! I/O service capabilities. Parity with onvif-go's `SupportDeviceIO`.
//!
//! Following the onvif-go twin's deployment reality (and the client half),
//! `GetRelayOutputs` and `SetRelayOutputState` ride the device service
//! endpoint with the action names clients send there; `GetDigitalInputs`
//! and `GetDeviceIOServiceCapabilities` use the same deviceIO namespace.

use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};
use quick_xml::Reader;
use quick_xml::Writer;

use crate::server::{OnvifActionHandler, OnvifServer};
use crate::types::{serialize_soap_response, OnvifError, RequestInfo, TextAccumulator};

/// ver10/deviceIO/wsdl namespace (`tmd`).
pub const DEVICE_IO_NS: &str = "http://www.onvif.org/ver10/deviceIO/wsdl";
/// ver10/schema namespace (`tt`).
const TT_NS: &str = "http://www.onvif.org/ver10/schema";

/// One physical alarm relay with its current logical state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RelayOutput {
    pub token: String,
    /// `Bistable` or `Monostable`.
    pub mode: String,
    /// `xs:duration` string (e.g. `PT0S`).
    pub delay_time: String,
    /// `open` or `closed`.
    pub idle_state: String,
    /// `active` or `inactive`.
    pub logical_state: String,
}

/// One alarm input line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DigitalInput {
    pub token: String,
    /// `open` or `closed`.
    pub idle_state: String,
}

/// Errors an [`RelayController`] surfaces to the SOAP layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayError {
    /// The relay token does not exist (mapped to a `relay output "…" not
    /// found` sender fault, like the Go twin's `provider.ErrNotFound`).
    NotFound,
    /// Any other rejection; the string is sent as the sender fault reason.
    Rejected(String),
}

/// Host seam behind the DeviceIO relay family (the Go twin's
/// `provider.RelayController`).
pub trait RelayController: Send + Sync {
    /// Current relay outputs with live logical states.
    fn relay_outputs(&self) -> Vec<RelayOutput>;
    /// Drive a relay's logical state (`active` / `inactive`).
    fn set_relay_state(&self, token: &str, logical_state: &str) -> Result<(), RelayError>;
    /// Digital input lines.
    fn digital_inputs(&self) -> Vec<DigitalInput>;
}

/// In-memory [`RelayController`] — the reference/default implementation
/// (two bistable relays and one digital input, mirroring the onvif-go
/// simulator). Hosts with real GPIO can implement the trait instead.
#[derive(Debug, Default)]
pub struct DeviceIoState {
    relays: RwLock<Vec<RelayOutput>>,
    inputs: Vec<DigitalInput>,
}

impl DeviceIoState {
    /// Construct with explicit relays and digital inputs.
    pub fn new(relays: Vec<RelayOutput>, inputs: Vec<DigitalInput>) -> Self {
        Self {
            relays: RwLock::new(relays),
            inputs,
        }
    }

    /// The simulator defaults: `relay_1` / `relay_2` (Bistable, `PT0S`,
    /// open, inactive) and `di_1` (open).
    #[must_use]
    pub fn simulator_defaults() -> Self {
        Self::new(
            vec![
                RelayOutput {
                    token: "relay_1".to_string(),
                    mode: "Bistable".to_string(),
                    delay_time: "PT0S".to_string(),
                    idle_state: "open".to_string(),
                    logical_state: "inactive".to_string(),
                },
                RelayOutput {
                    token: "relay_2".to_string(),
                    mode: "Bistable".to_string(),
                    delay_time: "PT0S".to_string(),
                    idle_state: "open".to_string(),
                    logical_state: "inactive".to_string(),
                },
            ],
            vec![DigitalInput {
                token: "di_1".to_string(),
                idle_state: "open".to_string(),
            }],
        )
    }

    /// Current relay outputs (snapshot).
    pub fn relays(&self) -> Vec<RelayOutput> {
        self.relays
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl RelayController for DeviceIoState {
    fn relay_outputs(&self) -> Vec<RelayOutput> {
        self.relays()
    }

    fn set_relay_state(&self, token: &str, logical_state: &str) -> Result<(), RelayError> {
        if logical_state != "active" && logical_state != "inactive" {
            return Err(RelayError::Rejected(
                "logical state must be active or inactive".to_string(),
            ));
        }
        let mut relays = self
            .relays
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(relay) = relays.iter_mut().find(|r| r.token == token) {
            relay.logical_state = logical_state.to_string();
            return Ok(());
        }
        Err(RelayError::NotFound)
    }

    fn digital_inputs(&self) -> Vec<DigitalInput> {
        self.inputs.clone()
    }
}

fn local_name(qname: &[u8]) -> &str {
    let s = std::str::from_utf8(qname).unwrap_or("");
    s.rsplit(':').next().unwrap_or(s)
}

fn attr_local_value(e: &BytesStart<'_>, attr: &str) -> Option<String> {
    for a in e.attributes().flatten() {
        let key = std::str::from_utf8(a.key.as_ref()).unwrap_or("");
        if key.rsplit(':').next().unwrap_or(key) == attr {
            return std::str::from_utf8(&a.value).ok().map(|v| v.to_string());
        }
    }
    None
}

fn write_text(writer: &mut Writer<Vec<u8>>, name: &str, text: &str) {
    let _ = writer.write_event(Event::Start(BytesStart::new(name.to_string())));
    let _ = writer.write_event(Event::Text(BytesText::from_escaped(
        crate::types::xml_escape(text),
    )));
    let _ = writer.write_event(Event::End(BytesEnd::new(name.to_string())));
}

fn response_root(name: &str) -> BytesStart<'static> {
    let mut el = BytesStart::new(name.to_string());
    el.push_attribute(("xmlns:tmd", DEVICE_IO_NS));
    el.push_attribute(("xmlns:tt", TT_NS));
    el
}

fn response_body(name: &str, mut writer: Writer<Vec<u8>>) -> Result<String, OnvifError> {
    writer
        .write_event(Event::End(BytesEnd::new(name.to_string())))
        .unwrap_or_default();
    let body = String::from_utf8(writer.into_inner())
        .map_err(|e| OnvifError::Internal(format!("non-UTF-8 output from XML writer: {e}")))?;
    Ok(serialize_soap_response(&body))
}

#[derive(Debug, Default)]
struct ParsedRelayState {
    token: Option<String>,
    logical_state: Option<String>,
}

fn parse_relay_state_request(body: &str) -> Result<ParsedRelayState, OnvifError> {
    let mut reader = Reader::from_str(body);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut out = ParsedRelayState::default();
    let mut current = String::new();
    let mut text_acc = TextAccumulator::new();
    loop {
        let event = reader.read_event_into(&mut buf);
        match event {
            Ok(Event::Text(t)) => {
                text_acc
                    .push_text(&t)
                    .map_err(|e| OnvifError::SenderFault(format!("XML text error: {e}")))?;
            }
            Ok(Event::GeneralRef(r)) => {
                text_acc
                    .push_ref(&r)
                    .map_err(|e| OnvifError::SenderFault(format!("XML entity error: {e}")))?;
            }
            other => {
                match text_acc.flush() {
                    Some(text) => {
                        let text = text.trim();
                        if !text.is_empty() {
                            match current.as_str() {
                                "RelayOutputToken" => out.token = Some(text.to_string()),
                                "LogicalState" => out.logical_state = Some(text.to_string()),
                                _ => {}
                            }
                        }
                    }
                    None => {
                        return Err(OnvifError::SenderFault(
                            "unresolvable XML entity in request".to_string(),
                        ))
                    }
                }
                match other {
                    Ok(Event::Start(e)) => {
                        let name = local_name(e.name().as_ref()).to_string();
                        if (name == "RelayOutput" || name == "RelayOutputState")
                            && out.token.is_none()
                        {
                            out.token = attr_local_value(&e, "token");
                        }
                        current = name;
                    }
                    Ok(Event::Empty(e)) => {
                        let qname = e.name();
                        let name = local_name(qname.as_ref());
                        if name == "RelayOutput" || name == "RelayOutputState" {
                            if out.token.is_none() {
                                out.token = attr_local_value(&e, "token");
                            }
                            if out.logical_state.is_none() {
                                out.logical_state = attr_local_value(&e, "LogicalState");
                            }
                        }
                    }
                    Ok(Event::End(_)) => current.clear(),
                    Ok(Event::Eof) => break,
                    Err(e) => return Err(OnvifError::SenderFault(format!("XML parse error: {e}"))),
                    _ => {}
                }
            }
        }
        buf.clear();
    }
    Ok(out)
}

struct GetRelayOutputsHandler {
    controller: Arc<dyn RelayController>,
}

#[async_trait]
impl OnvifActionHandler for GetRelayOutputsHandler {
    async fn handle(&self, _body: &str, _info: &RequestInfo) -> Result<String, OnvifError> {
        let mut writer = Writer::new_with_indent(Vec::new(), b' ', 2);
        writer
            .write_event(Event::Start(response_root("tmd:GetRelayOutputsResponse")))
            .unwrap_or_default();
        for relay in self.controller.relay_outputs() {
            let mut el = BytesStart::new("tmd:RelayOutputs");
            el.push_attribute(("token", relay.token.as_str()));
            writer.write_event(Event::Start(el)).unwrap_or_default();
            writer
                .write_event(Event::Start(BytesStart::new("tt:Properties")))
                .unwrap_or_default();
            write_text(&mut writer, "tt:Mode", &relay.mode);
            write_text(&mut writer, "tt:DelayTime", &relay.delay_time);
            write_text(&mut writer, "tt:IdleState", &relay.idle_state);
            writer
                .write_event(Event::End(BytesEnd::new("tt:Properties")))
                .unwrap_or_default();
            write_text(&mut writer, "tt:LogicalState", &relay.logical_state);
            writer
                .write_event(Event::End(BytesEnd::new("tmd:RelayOutputs")))
                .unwrap_or_default();
        }
        response_body("tmd:GetRelayOutputsResponse", writer)
    }
}

struct SetRelayOutputStateHandler {
    controller: Arc<dyn RelayController>,
}

#[async_trait]
impl OnvifActionHandler for SetRelayOutputStateHandler {
    async fn handle(&self, body: &str, _info: &RequestInfo) -> Result<String, OnvifError> {
        let parsed = parse_relay_state_request(body)?;
        let token = parsed.token.unwrap_or_default();
        let logical_state = parsed.logical_state.unwrap_or_default();
        if let Err(err) = self.controller.set_relay_state(&token, &logical_state) {
            return Err(match err {
                RelayError::NotFound => {
                    OnvifError::SenderFault(format!("relay output {token:?} not found"))
                }
                RelayError::Rejected(reason) => OnvifError::SenderFault(reason),
            });
        }
        let mut writer = Writer::new_with_indent(Vec::new(), b' ', 2);
        writer
            .write_event(Event::Empty(response_root(
                "tmd:SetRelayOutputStateResponse",
            )))
            .unwrap_or_default();
        let body = String::from_utf8(writer.into_inner())
            .map_err(|e| OnvifError::Internal(format!("non-UTF-8 output from XML writer: {e}")))?;
        Ok(serialize_soap_response(&body))
    }
}

struct GetDigitalInputsHandler {
    controller: Arc<dyn RelayController>,
}

#[async_trait]
impl OnvifActionHandler for GetDigitalInputsHandler {
    async fn handle(&self, _body: &str, _info: &RequestInfo) -> Result<String, OnvifError> {
        let mut writer = Writer::new_with_indent(Vec::new(), b' ', 2);
        writer
            .write_event(Event::Start(response_root("tmd:GetDigitalInputsResponse")))
            .unwrap_or_default();
        for input in self.controller.digital_inputs() {
            let mut el = BytesStart::new("tmd:DigitalInputs");
            el.push_attribute(("token", input.token.as_str()));
            el.push_attribute(("IdleState", input.idle_state.as_str()));
            writer.write_event(Event::Empty(el)).unwrap_or_default();
        }
        response_body("tmd:GetDigitalInputsResponse", writer)
    }
}

struct GetDeviceIoServiceCapabilitiesHandler {
    controller: Arc<dyn RelayController>,
}

#[async_trait]
impl OnvifActionHandler for GetDeviceIoServiceCapabilitiesHandler {
    async fn handle(&self, _body: &str, _info: &RequestInfo) -> Result<String, OnvifError> {
        let relays = self.controller.relay_outputs().len().to_string();
        let inputs = self.controller.digital_inputs().len().to_string();
        let mut writer = Writer::new_with_indent(Vec::new(), b' ', 2);
        writer
            .write_event(Event::Start(response_root(
                "tmd:GetDeviceIOServiceCapabilitiesResponse",
            )))
            .unwrap_or_default();
        let mut caps = BytesStart::new("tmd:Capabilities");
        caps.push_attribute(("AudioSources", "0"));
        caps.push_attribute(("AudioOutputs", "0"));
        caps.push_attribute(("DigitalInputs", inputs.as_str()));
        caps.push_attribute(("RelayOutputs", relays.as_str()));
        writer.write_event(Event::Empty(caps)).unwrap_or_default();
        response_body("tmd:GetDeviceIOServiceCapabilitiesResponse", writer)
    }
}

/// Routes the contested `GetServiceCapabilities` action: a deviceIO
/// request (`tmd:` namespace) answers the DeviceIO capabilities (what the
/// client half's `get_device_io_service_capabilities` sends), anything
/// else falls back to the previously registered handler (Device, PTZ,
/// Imaging, Media — the imaging shared-name routing pattern).
struct SharedCapabilitiesRouter {
    handler: GetDeviceIoServiceCapabilitiesHandler,
    previous: Option<Box<dyn OnvifActionHandler>>,
}

#[async_trait]
impl OnvifActionHandler for SharedCapabilitiesRouter {
    async fn handle(&self, body: &str, info: &RequestInfo) -> Result<String, OnvifError> {
        if body.contains(DEVICE_IO_NS) || body.contains("tmd:GetServiceCapabilities") {
            return self.handler.handle(body, info).await;
        }
        match &self.previous {
            Some(previous) => previous.handle(body, info).await,
            None => Err(OnvifError::ActionNotSupported(
                "GetServiceCapabilities".to_string(),
            )),
        }
    }
}

/// Register the DeviceIO action family on `server`: `GetRelayOutputs`,
/// `SetRelayOutputState`, `GetDigitalInputs`,
/// `GetDeviceIOServiceCapabilities`.
///
/// Pair with [`crate::device::DeviceServiceHandlers::with_deviceio_support`]
/// so GetServices advertises the deviceIO namespace. Reads follow the
/// server's anonymous-action policy (register them via
/// `register_anonymous_action` when unauthenticated reads are desired);
/// `SetRelayOutputState` stays authenticated unless explicitly exempted.
pub fn register_deviceio_actions(server: &mut OnvifServer, controller: Arc<dyn RelayController>) {
    server.register_handler(
        "GetRelayOutputs",
        Box::new(GetRelayOutputsHandler {
            controller: Arc::clone(&controller),
        }),
    );
    server.register_handler(
        "SetRelayOutputState",
        Box::new(SetRelayOutputStateHandler {
            controller: Arc::clone(&controller),
        }),
    );
    server.register_handler(
        "GetDigitalInputs",
        Box::new(GetDigitalInputsHandler {
            controller: Arc::clone(&controller),
        }),
    );
    server.register_handler(
        "GetDeviceIOServiceCapabilities",
        Box::new(GetDeviceIoServiceCapabilitiesHandler {
            controller: Arc::clone(&controller),
        }),
    );
    // Also route the `tmd:GetServiceCapabilities` shape the client sends.
    let previous = server.take_handler("GetServiceCapabilities");
    server.register_handler(
        "GetServiceCapabilities",
        Box::new(SharedCapabilitiesRouter {
            handler: GetDeviceIoServiceCapabilitiesHandler { controller },
            previous,
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::OnvifActionHandler;

    fn info() -> RequestInfo {
        RequestInfo {
            client_ip: "10.0.0.1".to_string(),
            server_ip: "10.0.0.2".to_string(),
            auth_result: crate::types::AuthResult::default(),
        }
    }

    #[tokio::test]
    async fn relay_and_digital_input_family() {
        let state = Arc::new(DeviceIoState::simulator_defaults());
        let get_relays = GetRelayOutputsHandler {
            controller: state.clone(),
        };
        let set_relay = SetRelayOutputStateHandler {
            controller: state.clone(),
        };
        let get_inputs = GetDigitalInputsHandler {
            controller: state.clone(),
        };
        let caps = GetDeviceIoServiceCapabilitiesHandler {
            controller: state.clone(),
        };

        let relays = get_relays.handle("", &info()).await.unwrap();
        assert!(relays.contains("GetRelayOutputsResponse"));
        assert!(
            relays.contains(r#"<tmd:RelayOutputs token="relay_1">"#),
            "{relays}"
        );
        assert!(relays.contains("<tt:Mode>Bistable</tt:Mode>"));
        assert!(relays.contains("<tt:LogicalState>inactive</tt:LogicalState>"));

        let resp = set_relay
            .handle(
                "<SetRelayOutputState><RelayOutputToken>relay_1</RelayOutputToken><LogicalState>active</LogicalState></SetRelayOutputState>",
                &info(),
            )
            .await
            .unwrap();
        assert!(resp.contains("SetRelayOutputStateResponse"));
        assert_eq!(state.relays()[0].logical_state, "active");

        let err = set_relay
            .handle(
                "<SetRelayOutputState><RelayOutputToken>missing</RelayOutputToken><LogicalState>active</LogicalState></SetRelayOutputState>",
                &info(),
            )
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "Sender fault: relay output \"missing\" not found"
        );
        let err = set_relay
            .handle(
                "<SetRelayOutputState><RelayOutputToken>relay_1</RelayOutputToken><LogicalState>bogus</LogicalState></SetRelayOutputState>",
                &info(),
            )
            .await
            .unwrap_err();
        assert!(err
            .to_string()
            .contains("logical state must be active or inactive"));

        let inputs = get_inputs.handle("", &info()).await.unwrap();
        assert!(
            inputs.contains(r#"<tmd:DigitalInputs token="di_1" IdleState="open""#),
            "{inputs}"
        );

        let caps = caps.handle("", &info()).await.unwrap();
        assert!(caps.contains(r#"RelayOutputs="2""#), "{caps}");
        assert!(caps.contains(r#"DigitalInputs="1""#), "{caps}");
        assert!(caps.contains(r#"AudioSources="0""#), "{caps}");
    }
}
