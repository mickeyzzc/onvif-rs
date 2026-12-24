//! Wire-level execution of the PTZ configuration options/set and imaging
//! options/move-options client operations against one fake device.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use onvif_device_rs::client::media::FloatRange;
use onvif_device_rs::client::ptz::{
    PanTiltLimits, PtzConfiguration, PtzSpeed, Space2DDescription, Vector2D,
};
use onvif_device_rs::client::SoapClient;

async fn fake_device(dispatch: Vec<(&'static str, &'static str)>) -> (u16, mpsc::Receiver<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let (tx, rx) = mpsc::channel::<String>(64);
    let dispatch = std::sync::Arc::new(dispatch);
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let tx = tx.clone();
            let dispatch = std::sync::Arc::clone(&dispatch);
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut byte = [0u8; 1];
                loop {
                    match sock.read(&mut byte).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            raw.push(byte[0]);
                            if raw.ends_with(b"\r\n\r\n") {
                                break;
                            }
                        }
                    }
                }
                let head = String::from_utf8_lossy(&raw).to_string();
                let len: usize = head
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("content-length:"))
                    .and_then(|l| l.split(':').nth(1))
                    .and_then(|v| v.trim().parse().ok())
                    .unwrap_or(0);
                let mut body_bytes = vec![0u8; len];
                if len > 0 {
                    let _ = sock.read_exact(&mut body_bytes).await;
                }
                let body = String::from_utf8_lossy(&body_bytes).to_string();
                let _ = tx.try_send(body.clone());

                let resp = dispatch
                    .iter()
                    .find(|(needle, _)| body.contains(needle))
                    .map(|(_, resp)| (*resp).to_string())
                    .unwrap_or_else(|| "<Response/>".to_string());

                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp.len(),
                    resp
                );
                let _ = sock.write_all(response.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    (port, rx)
}

#[tokio::test]
async fn ptz_configuration_options_and_imaging_options_round_trip() {
    let (port, mut rx) = fake_device(vec![
        (
            "<tptz:GetConfigurationOptions>",
            r#"<GetConfigurationOptionsResponse><PTZConfigurationOptions>
                <Spaces>
                    <AbsolutePanTiltPositionSpace><URI>abs-pt</URI><XRange><Min>-1</Min><Max>1</Max></XRange><YRange><Min>-2</Min><Max>2</Max></YRange></AbsolutePanTiltPositionSpace>
                    <AbsoluteZoomPositionSpace><URI>abs-z</URI><XRange><Min>0</Min><Max>1</Max></XRange></AbsoluteZoomPositionSpace>
                </Spaces>
                <PTZTimeout>PT15S</PTZTimeout>
            </PTZConfigurationOptions></GetConfigurationOptionsResponse>"#,
        ),
        (
            "<timg:GetOptions>",
            r#"<GetOptionsResponse><ImagingOptions>
                <Brightness><Min>0</Min><Max>100</Max></Brightness>
                <Exposure><Mode>AUTO</Mode><Mode>MANUAL</Mode></Exposure>
                <Focus><AutoFocusModes>AUTO</AutoFocusModes><DefaultSpeed><Min>0</Min><Max>1</Max></DefaultSpeed></Focus>
            </ImagingOptions></GetOptionsResponse>"#,
        ),
        (
            "<timg:GetMoveOptions>",
            r#"<GetMoveOptionsResponse><MoveOptions>
                <Absolute><Position><Min>0</Min><Max>1</Max></Position><Speed><Min>0.1</Min><Max>0.9</Max></Speed></Absolute>
                <Continuous><Speed><Min>0.1</Min><Max>0.9</Max></Speed></Continuous>
            </MoveOptions></GetMoveOptionsResponse>"#,
        ),
    ])
    .await;

    let client = SoapClient::new(&format!("http://127.0.0.1:{port}/onvif/ptz")).expect("client");

    let options = client
        .ptz_get_configuration_options("ptz-1")
        .await
        .expect("ptz config options");
    assert_eq!(options.spaces.absolute_pan_tilt_position_space.len(), 1);
    assert_eq!(
        options.spaces.absolute_pan_tilt_position_space[0].uri,
        "abs-pt"
    );
    assert_eq!(
        options.spaces.absolute_pan_tilt_position_space[0].y_range,
        Some(FloatRange {
            min: -2.0,
            max: 2.0
        })
    );
    assert_eq!(options.spaces.absolute_zoom_position_space[0].uri, "abs-z");
    assert!(options
        .spaces
        .relative_pan_tilt_translation_space
        .is_empty());
    assert_eq!(options.ptz_timeout, std::time::Duration::from_secs(15));

    let config = PtzConfiguration {
        token: "ptz-1".into(),
        name: "Main".into(),
        use_count: 1,
        node_token: "node-1".into(),
        default_ptz_speed: PtzSpeed {
            pan_tilt: Some(Vector2D {
                x: 0.5,
                y: -0.5,
                space: String::new(),
            }),
            zoom: None,
        },
        default_ptz_timeout: "PT10S".into(),
        pan_tilt_limits: Some(PanTiltLimits {
            range: Some(Space2DDescription {
                uri: "space-pt".into(),
                x_range: Some(FloatRange {
                    min: -180.0,
                    max: 180.0,
                }),
                y_range: None,
            }),
        }),
        ..Default::default()
    };
    client
        .ptz_set_configuration(&config, true)
        .await
        .expect("set config");

    let imaging = client
        .imaging_get_options("src-1")
        .await
        .expect("imaging options");
    assert_eq!(
        imaging.brightness,
        Some(FloatRange {
            min: 0.0,
            max: 100.0
        })
    );
    assert_eq!(
        imaging.exposure.as_ref().unwrap().mode,
        vec!["AUTO", "MANUAL"]
    );
    assert_eq!(
        imaging.focus.as_ref().unwrap().default_speed,
        Some(FloatRange { min: 0.0, max: 1.0 })
    );

    let moves = client
        .imaging_get_move_options("src-1")
        .await
        .expect("move options");
    let abs = moves.absolute.as_ref().unwrap();
    assert_eq!(abs.position, FloatRange { min: 0.0, max: 1.0 });
    assert_eq!(abs.speed, FloatRange { min: 0.1, max: 0.9 });
    assert!(moves.relative.is_none());
    assert_eq!(
        moves.continuous.as_ref().unwrap().speed,
        FloatRange { min: 0.1, max: 0.9 }
    );

    let mut bodies = Vec::new();
    while let Ok(b) = rx.try_recv() {
        bodies.push(b);
    }
    let get_opts = bodies
        .iter()
        .find(|b| b.contains("<tptz:GetConfigurationOptions>"))
        .expect("GetConfigurationOptions body");
    assert!(get_opts.contains("<tptz:PTZConfigurationToken>ptz-1</tptz:PTZConfigurationToken>"));

    let set_cfg = bodies
        .iter()
        .find(|b| b.contains("<tptz:SetConfiguration>"))
        .expect("SetConfiguration body");
    for want in [
        "xmlns:tptz=\"http://www.onvif.org/ver20/ptz/wsdl\"",
        "xmlns:tt=\"http://www.onvif.org/ver10/schema\"",
        "<tptz:PTZConfiguration token=\"ptz-1\">",
        "<tt:Name>Main</tt:Name><tt:UseCount>1</tt:UseCount><tt:NodeToken>node-1</tt:NodeToken>",
        "<tt:DefaultPTZSpeed><tt:PanTilt x=\"0.5\" y=\"-0.5\"></tt:PanTilt></tt:DefaultPTZSpeed>",
        "<tt:DefaultPTZTimeout>PT10S</tt:DefaultPTZTimeout>",
        "<tt:PanTiltLimits><tt:Range><tt:URI>space-pt</tt:URI>",
        "<tt:XRange><Min>-180</Min><Max>180</Max></tt:XRange>",
        "<tptz:ForcePersistence>true</tptz:ForcePersistence>",
    ] {
        assert!(
            set_cfg.contains(want),
            "SetConfiguration missing {want}:\n{set_cfg}"
        );
    }

    let img_opts = bodies
        .iter()
        .find(|b| b.contains("<timg:GetOptions>"))
        .expect("GetOptions body");
    assert!(img_opts.contains("<timg:VideoSourceToken>src-1</timg:VideoSourceToken>"));
    let move_opts = bodies
        .iter()
        .find(|b| b.contains("<timg:GetMoveOptions>"))
        .expect("GetMoveOptions body");
    assert!(move_opts.contains("<timg:VideoSourceToken>src-1</timg:VideoSourceToken>"));
}
