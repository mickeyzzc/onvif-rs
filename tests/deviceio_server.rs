//! Wire-level integration: DeviceIO server family registered on
//! `OnvifServer` (relays, digital inputs, capabilities) driven by the
//! crate's own client, plus the GetServices advertisement behind
//! `with_deviceio_support`.

use std::sync::Arc;

use onvif_device_rs::client::SoapClient;
use onvif_device_rs::config::DeviceConfig;
use onvif_device_rs::device::{DeviceHandler, DeviceServiceHandlers};
use onvif_device_rs::deviceio::{register_deviceio_actions, DeviceIoState};
use onvif_device_rs::server::{OnvifConfig, OnvifServer};

#[tokio::test]
async fn deviceio_relay_loop_through_the_server() {
    let config = OnvifConfig {
        port: 0,
        allow_no_auth: true,
        ..Default::default()
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();

    let mut server = OnvifServer::new(&config);
    let device = Arc::new(
        DeviceServiceHandlers::new(
            DeviceConfig {
                name: "Test Cam".into(),
                manufacturer: "MiBee".into(),
                model: "IMX219".into(),
                firmware: "1.0.0".into(),
                hardware_id: "HW-1".into(),
                serial_number: "SN-1".into(),
            },
            port,
            "127.0.0.1".into(),
        )
        .expect("device config")
        .with_deviceio_support(true),
    );
    server.register_handler("GetServices", Box::new(DeviceHandler(Arc::clone(&device))));
    let state = Arc::new(DeviceIoState::simulator_defaults());
    register_deviceio_actions(&mut server, state);
    let mut handle = server.start_on(listener).await.expect("start");

    let url = format!("http://127.0.0.1:{port}/onvif/device_service");
    let client = SoapClient::new(&url).expect("client");

    let relays = client.get_relay_outputs().await.expect("relays");
    assert_eq!(relays.len(), 2);
    assert_eq!(relays[0].token, "relay_1");
    assert_eq!(relays[0].properties.mode, "Bistable");
    assert_eq!(relays[0].logical_state, "inactive");

    client
        .set_relay_output_state("relay_1", "active".to_string())
        .await
        .expect("set relay state");
    let relays = client.get_relay_outputs().await.expect("relays after set");
    assert_eq!(relays[0].logical_state, "active");

    let bad = client
        .set_relay_output_state("missing", "active".to_string())
        .await
        .expect_err("unknown relay must fault");
    assert!(
        matches!(bad, onvif_device_rs::client::ClientError::Fault { .. }),
        "{bad:?}"
    );
    assert!(
        bad.to_string()
            .contains("relay output \"missing\" not found"),
        "{bad}"
    );

    let inputs = client.get_digital_inputs().await.expect("inputs");
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].token, "di_1");
    assert_eq!(inputs[0].idle_state, "open");

    let caps = client
        .get_device_io_service_capabilities()
        .await
        .expect("device io caps");
    assert_eq!(caps.relay_outputs, 2);
    assert_eq!(caps.digital_inputs, 1);
    assert_eq!(caps.audio_sources, 0);

    let services = client.get_services(false).await.expect("get services");
    assert!(
        services.iter().any(
            |s| s.namespace == "http://www.onvif.org/ver10/deviceIO/wsdl"
                && s.x_addr.ends_with("/onvif/device_service")
        ),
        "deviceIO service not advertised: {services:?}"
    );

    handle.shutdown().await.expect("shutdown");
}
