//! Wire-level execution of the PTZ PresetTour client facade (twin of
//! onvif-go #190): drives every method against one fake device, asserting
//! the encoded request shapes and the decoded typed results.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use onvif_device_rs::client::ptz::{
    PresetTour, PresetTourPresetDetail, PresetTourSpot, PresetTourStartingCondition, PtzSpeed,
    Vector1D, Vector2D, PRESET_TOUR_DIRECTION_FORWARD, PRESET_TOUR_OPERATION_RESUME,
    PRESET_TOUR_STATE_IDLE, PRESET_TOUR_STATE_TOURING,
};
use onvif_device_rs::client::SoapClient;

/// The fake device: dispatches by request-body sniffing. Each entry is
/// (needle, response body); the first matching needle wins.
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
                    .unwrap_or_else(|| "<Fault/>".to_string());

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
async fn preset_tour_domain_round_trips() {
    let (port, mut rx) = fake_device(vec![
        (
            "<tptz:GetPresetTours>",
            r#"<GetPresetToursResponse>
                <PresetTour token="tour-1">
                    <Name>Perimeter</Name>
                    <Status>
                        <State>Touring</State>
                        <CurrentTourSpot>
                            <PresetDetail><PresetToken>preset-2</PresetToken></PresetDetail>
                        </CurrentTourSpot>
                    </Status>
                    <AutoStart>true</AutoStart>
                    <StartingCondition RandomPresetOrder="true">
                        <RecurringTime>3</RecurringTime>
                        <RecurringDuration>PT30S</RecurringDuration>
                        <Direction>Backward</Direction>
                    </StartingCondition>
                    <TourSpot>
                        <PresetDetail><PresetToken>preset-1</PresetToken></PresetDetail>
                        <Speed><PanTilt x="0.5" y="-0.25"/><Zoom x="0.125"/></Speed>
                        <StayTime>PT5S</StayTime>
                    </TourSpot>
                </PresetTour>
            </GetPresetToursResponse>"#,
        ),
        (
            "<tptz:GetPresetTour>",
            r#"<GetPresetTourResponse>
                <PresetTour token="tour-1"><Name>Night</Name><Status><State>Idle</State></Status><AutoStart>false</AutoStart><StartingCondition/></PresetTour>
            </GetPresetTourResponse>"#,
        ),
        (
            "<tptz:GetPresetTourOptions>",
            r#"<GetPresetTourOptionsResponse>
                <Options>
                    <AutoStart>true</AutoStart>
                    <StartingCondition>
                        <RecurringTime><Min>1</Min><Max>5</Max></RecurringTime>
                        <RecurringDuration><Min>PT10S</Min><Max>PT1M</Max></RecurringDuration>
                        <Direction>Forward</Direction>
                        <Direction>Backward</Direction>
                    </StartingCondition>
                    <TourSpot>
                        <PresetDetail>
                            <PresetToken>preset-1</PresetToken>
                            <PresetToken>preset-2</PresetToken>
                            <Home>true</Home>
                            <PanTiltPositionSpace>
                                <URI>http://www.onvif.org/ver10/tptz/PanTiltSpaces/PositionGenericSpace</URI>
                                <XRange><Min>-1</Min><Max>1</Max></XRange>
                                <YRange><Min>-2</Min><Max>2</Max></YRange>
                            </PanTiltPositionSpace>
                        </PresetDetail>
                        <StayTime><Min>PT1S</Min><Max>PT10S</Max></StayTime>
                    </TourSpot>
                </Options>
            </GetPresetTourOptionsResponse>"#,
        ),
        (
            "<tptz:CreatePresetTour>",
            "<CreatePresetTourResponse><PresetTourToken>tour-9</PresetTourToken></CreatePresetTourResponse>",
        ),
        ("<tptz:ModifyPresetTour>", "<ModifyPresetTourResponse/>"),
        ("<tptz:OperatePresetTour>", "<OperatePresetTourResponse/>"),
        ("<tptz:RemovePresetTour>", "<RemovePresetTourResponse/>"),
        (
            "<tptz:GetNodes>",
            r#"<GetNodesResponse><PTZNode token="n1"><Name>Node</Name><SupportedPTZSpaces/><MaximumNumberOfPresets>8</MaximumNumberOfPresets><HomeSupported>true</HomeSupported><Extension><SupportedPresetTour><MaximumNumberOfPresetTours>2</MaximumNumberOfPresetTours><PTZPresetTourOperation>Start</PTZPresetTourOperation><PTZPresetTourOperation>Stop</PTZPresetTourOperation></SupportedPresetTour></Extension></PTZNode></GetNodesResponse>"#,
        ),
    ])
    .await;

    let client = SoapClient::new(&format!("http://127.0.0.1:{port}/onvif/ptz")).expect("client");

    let tours = client
        .ptz_get_preset_tours("profile-1")
        .await
        .expect("get preset tours");
    assert_eq!(tours.len(), 1);
    assert_eq!(tours[0].token, "tour-1");
    assert_eq!(tours[0].name, "Perimeter");
    assert_eq!(tours[0].status.state, PRESET_TOUR_STATE_TOURING);
    assert!(tours[0].auto_start);
    assert_eq!(tours[0].tour_spots.len(), 1);
    assert_eq!(tours[0].tour_spots[0].stay_time, Duration::from_secs(5));
    assert_eq!(
        tours[0].tour_spots[0]
            .speed
            .as_ref()
            .unwrap()
            .pan_tilt
            .as_ref()
            .unwrap()
            .x,
        0.5
    );

    let tour = client
        .ptz_get_preset_tour("profile-1", "tour-1")
        .await
        .expect("get preset tour");
    assert_eq!(tour.token, "tour-1");
    assert_eq!(tour.name, "Night");
    assert_eq!(tour.status.state, PRESET_TOUR_STATE_IDLE);

    let opts = client
        .ptz_get_preset_tour_options("profile-1", "")
        .await
        .expect("get preset tour options (new tour)");
    assert!(opts.auto_start);
    assert_eq!(opts.tour_spot.preset_detail.preset_tokens.len(), 2);
    assert_eq!(
        opts.tour_spot.preset_detail.pan_tilt_position_space,
        Some(onvif_device_rs::client::ptz::Space2DDescription {
            uri: "http://www.onvif.org/ver10/tptz/PanTiltSpaces/PositionGenericSpace".into(),
            x_range: Some(onvif_device_rs::client::media::FloatRange {
                min: -1.0,
                max: 1.0
            }),
            y_range: Some(onvif_device_rs::client::media::FloatRange {
                min: -2.0,
                max: 2.0
            }),
        })
    );

    let _ = client
        .ptz_get_preset_tour_options("profile-1", "tour-1")
        .await
        .expect("get preset tour options (existing tour)");

    let token = client
        .ptz_create_preset_tour("profile-1")
        .await
        .expect("create preset tour");
    assert_eq!(token, "tour-9");

    let modify_tour = PresetTour {
        token: "tour-1".into(),
        name: "Night".into(),
        auto_start: true,
        starting_condition: PresetTourStartingCondition {
            recurring_time: Some(2),
            recurring_duration: Duration::from_secs(45),
            direction: PRESET_TOUR_DIRECTION_FORWARD.into(),
            random_preset_order: true,
        },
        tour_spots: vec![PresetTourSpot {
            preset_detail: PresetTourPresetDetail {
                preset_token: "preset-1".into(),
                ..Default::default()
            },
            speed: Some(PtzSpeed {
                pan_tilt: Some(Vector2D {
                    x: 0.5,
                    y: 0.25,
                    space: String::new(),
                }),
                zoom: Some(Vector1D {
                    x: 0.5,
                    space: String::new(),
                }),
            }),
            stay_time: Duration::from_secs(3),
        }],
        ..Default::default()
    };
    client
        .ptz_modify_preset_tour("profile-1", &modify_tour)
        .await
        .expect("modify preset tour");

    client
        .ptz_operate_preset_tour("profile-1", "tour-1", PRESET_TOUR_OPERATION_RESUME)
        .await
        .expect("operate preset tour");

    client
        .ptz_remove_preset_tour("profile-1", "tour-1")
        .await
        .expect("remove preset tour");

    let nodes = client.ptz_get_nodes().await.expect("get nodes");
    let sup = nodes[0]
        .supported_preset_tour
        .as_ref()
        .expect("supported preset tour");
    assert_eq!(sup.maximum_number_of_preset_tours, 2);
    assert_eq!(sup.operations, vec!["Start", "Stop"]);

    let mut bodies = Vec::new();
    while let Ok(body) = rx.try_recv() {
        bodies.push(body);
    }
    assert_eq!(bodies.len(), 9, "expected 9 wire exchanges");

    let body_for =
        |needle: &str| -> Vec<&String> { bodies.iter().filter(|b| b.contains(needle)).collect() };

    let get_tours = body_for("<tptz:GetPresetTours>");
    assert_eq!(get_tours.len(), 1);
    assert!(get_tours[0].contains("<tptz:ProfileToken>profile-1</tptz:ProfileToken>"));

    let get_tour = body_for("<tptz:GetPresetTour>");
    assert_eq!(get_tour.len(), 1);
    assert!(get_tour[0].contains("<tptz:ProfileToken>profile-1</tptz:ProfileToken>"));
    assert!(get_tour[0].contains("<tptz:PresetTourToken>tour-1</tptz:PresetTourToken>"));

    let options = body_for("<tptz:GetPresetTourOptions>");
    assert_eq!(options.len(), 2);
    assert!(
        !options[0].contains("PresetTourToken"),
        "empty tour token must be omitted"
    );
    assert!(options[1].contains("<tptz:PresetTourToken>tour-1</tptz:PresetTourToken>"));

    let modify = body_for("<tptz:ModifyPresetTour>");
    assert_eq!(modify.len(), 1);
    let modify = modify[0];
    for want in [
        "xmlns:tptz=\"http://www.onvif.org/ver20/ptz/wsdl\"",
        "xmlns:tt=\"http://www.onvif.org/ver10/schema\"",
        "<tptz:ProfileToken>profile-1</tptz:ProfileToken>",
        "<tptz:PresetTour token=\"tour-1\">",
        "<tt:Name>Night</tt:Name>",
        "<tt:Status><tt:State>Idle</tt:State></tt:Status>",
        "<tt:AutoStart>true</tt:AutoStart>",
        "<tt:StartingCondition RandomPresetOrder=\"true\">",
        "<tt:RecurringTime>2</tt:RecurringTime>",
        "<tt:RecurringDuration>PT45S</tt:RecurringDuration>",
        "<tt:Direction>Forward</tt:Direction>",
        "<tt:PresetDetail><tt:PresetToken>preset-1</tt:PresetToken></tt:PresetDetail>",
        "<tt:Speed><tt:PanTilt x=\"0.5\" y=\"0.25\"></tt:PanTilt><tt:Zoom x=\"0.5\"></tt:Zoom></tt:Speed>",
        "<tt:StayTime>PT3S</tt:StayTime>",
    ] {
        assert!(modify.contains(want), "ModifyPresetTour missing {want:?}:\n{modify}");
    }

    let operate = body_for("<tptz:OperatePresetTour>");
    assert_eq!(operate.len(), 1);
    assert!(operate[0].contains("<tptz:Operation>Start</tptz:Operation>"));

    let remove = body_for("<tptz:RemovePresetTour>");
    assert_eq!(remove.len(), 1);
    assert!(!remove[0].contains("<tptz:Operation>"));
    assert!(remove[0].contains("<tptz:PresetTourToken>tour-1</tptz:PresetTourToken>"));

    let create = body_for("<tptz:CreatePresetTour>");
    assert_eq!(create.len(), 1);
    assert!(create[0].contains("<tptz:ProfileToken>profile-1</tptz:ProfileToken>"));
}
