//! Long-running ONVIF server for cross-library conformance runs (P2).
//!
//! Starts the real Device + Media service with the shared conformance
//! credentials and stays up until killed, so a client from another ONVIF
//! implementation (the Go or C sibling) can drive it:
//!
//! ```sh
//! cargo run --example conformance_server -- --port 18443
//! ```
//!
//! Device/Media wiring mirrors `tests/conformance_server.rs`; WS-Discovery
//! is intentionally not started (the cross matrix exercises SOAP).

use std::sync::{Arc, RwLock};

use onvif_device_rs::config::DeviceConfig;
use onvif_device_rs::device::{DeviceHandler, DeviceServiceHandlers};
use onvif_device_rs::media::{register_media_actions, OnvifMediaConfig, VideoEncoding};
use onvif_device_rs::ptz::PtzHandler;
use onvif_device_rs::ptz_state::PtzState;
use onvif_device_rs::server::{OnvifConfig, OnvifServer};

const USERNAME: &str = "admin";
const PASSWORD: &str = "conformance-password";

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut port: u16 = 18443;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--port" {
            port = args
                .next()
                .ok_or("--port needs a number")?
                .parse()
                .map_err(|e| format!("bad --port: {e}"))?;
        }
    }
    let device_ip = "127.0.0.1".to_string();

    let mut soap = OnvifServer::new(&OnvifConfig {
        port,
        username: USERNAME.to_string(),
        password: PASSWORD.to_string(),
        ..Default::default()
    });

    let device = Arc::new(DeviceServiceHandlers::new(
        DeviceConfig {
            name: "conformance camera".into(),
            manufacturer: "Acme".into(),
            model: "CONF-1".into(),
            firmware: "1.0.0".into(),
            hardware_id: "conf-hw".into(),
            serial_number: "CONF-SN-1".into(),
        },
        port,
        device_ip.clone(),
    )?);
    for action in [
        "GetSystemDateAndTime",
        "GetDeviceInformation",
        "GetCapabilities",
        "GetServices",
        "GetServiceCapabilities",
        "GetScopes",
        "GetHostname",
        "GetNetworkInterfaces",
    ] {
        soap.register_handler(action, Box::new(DeviceHandler(Arc::clone(&device))));
    }
    soap.register_anonymous_action("GetSystemDateAndTime");

    let media = Arc::new(RwLock::new(OnvifMediaConfig {
        metadata_path: "/metadata".to_string(),
        camera_width: 1280,
        camera_height: 720,
        camera_fps: 25,
        camera_bitrate: 2_500_000,
        rtsp_port: 8554,
        device_ip,
        stream_path: "/stream".to_string(),
        snapshot_port: port,
        snapshot_path: "/snapshot.jpg".to_string(),
        profile_token: "main".to_string(),
        video_source_token: "videoSrc0".to_string(),
        encoder_token: "enc0".to_string(),
        encoding: VideoEncoding::H264,
        video_source_name: "Video Source".to_string(),
        extra_profiles: Vec::new(),
    }));
    register_media_actions(&mut soap, media, None);

    let ptz_state = Arc::new(PtzState::new());
    soap.register_handler(
        "GetConfigurations",
        Box::new(PtzHandler(Arc::clone(&ptz_state))),
    );

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let _handle = soap.start_on(listener).await?;
    println!(
        "READY http://127.0.0.1:{port}/onvif/device_service user={USERNAME} password={PASSWORD}"
    );
    std::future::pending::<()>().await;
    Ok(())
}
