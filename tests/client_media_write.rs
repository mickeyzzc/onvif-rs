//! Wire-level execution of the ver10 Media write/config family against one
//! fake device (Go media package parity).

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use onvif_device_rs::client::media::{
    AudioDecoderConfiguration, AudioEncoderConfiguration, AudioOutputConfiguration,
    AudioSourceConfiguration, IpAddress, MetadataConfiguration, MulticastConfiguration,
    OsdConfiguration, Profile, PtzFilter, VideoAnalyticsConfiguration, VideoEncoderConfiguration,
    VideoRateControl, VideoResolution, VideoSourceConfiguration,
};
use onvif_device_rs::client::SoapClient;

async fn fake_device(dispatch: Vec<(&'static str, &'static str)>) -> (u16, mpsc::Receiver<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let (tx, rx) = mpsc::channel::<String>(128);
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
async fn media_write_config_family_round_trips() {
    let (port, mut rx) = fake_device(vec![
        (
            "<trt:GetServiceCapabilities>",
            r#"<GetServiceCapabilitiesResponse><Capabilities SnapshotUri="true" Rotation="true" VideoSourceMode="true" OSD="true" TemporaryOSDText="false" EXICompression="false"><ProfileCapabilities MaximumNumberOfProfiles="10"/><StreamingCapabilities RTPMulticast="true" RTP_TCP="true" RTP_RTSP_TCP="true"/></Capabilities></GetServiceCapabilitiesResponse>"#,
        ),
        (
            "<trt:CreateProfile>",
            r#"<CreateProfileResponse><Profile token="prof-9"><Name>New</Name></Profile></CreateProfileResponse>"#,
        ),
        (
            "<trt:CreateOSD>",
            r#"<CreateOSDResponse><OSD token="osd-9"></OSD></CreateOSDResponse>"#,
        ),
        (
            "<trt:GetCompatiblePTZConfigurations>",
            r#"<GetCompatiblePTZConfigurationsResponse><Configurations token="ptz-1"><Name>PTZ</Name><UseCount>1</UseCount><NodeToken>node-1</NodeToken></Configurations></GetCompatiblePTZConfigurationsResponse>"#,
        ),
        (
            "<trt:GetVideoAnalyticsConfigurations>",
            r#"<GetVideoAnalyticsConfigurationsResponse><Configurations token="va-1"><Name>VA</Name><UseCount>2</UseCount></Configurations></GetVideoAnalyticsConfigurationsResponse>"#,
        ),
        (
            "<trt:GetVideoAnalyticsConfiguration>",
            r#"<GetVideoAnalyticsConfigurationResponse><Configuration token="va-1"><Name>VA</Name><UseCount>2</UseCount></Configuration></GetVideoAnalyticsConfigurationResponse>"#,
        ),
        (
            "<trt:GetCompatibleVideoAnalyticsConfigurations>",
            r#"<GetCompatibleVideoAnalyticsConfigurationsResponse><Configurations token="va-1"><Name>VA</Name><UseCount>2</UseCount></Configurations></GetCompatibleVideoAnalyticsConfigurationsResponse>"#,
        ),
        (
            "<trt:GetVideoAnalyticsConfigurationOptions>",
            r#"<GetVideoAnalyticsConfigurationOptionsResponse><Options></Options></GetVideoAnalyticsConfigurationOptionsResponse>"#,
        ),
        (
            "<trt:DeleteProfile>",
            "<DeleteProfileResponse/>",
        ),
    ])
    .await;

    let client =
        SoapClient::new(&format!("http://127.0.0.1:{port}/onvif/media_service")).expect("client");

    let caps = client.get_media_service_capabilities().await.expect("caps");
    assert!(caps.snapshot_uri && caps.rotation && caps.video_source_mode && caps.osd);
    assert!(!caps.temporary_osd_text && !caps.exi_compression);
    assert_eq!(caps.maximum_number_of_profiles, 10);
    assert!(caps.rtp_multicast && caps.rtp_tcp && caps.rtp_rtsp_tcp);

    let created = client
        .create_profile("New", "prof-9")
        .await
        .expect("create profile");
    assert_eq!(
        (created.token.as_str(), created.name.as_str()),
        ("prof-9", "New")
    );
    let _ = client
        .create_profile("Auto", "")
        .await
        .expect("create profile auto");
    client
        .delete_profile("prof-9")
        .await
        .expect("delete profile");

    let ptz = client
        .get_compatible_ptz_configurations("prof-1")
        .await
        .expect("compatible ptz");
    assert_eq!(ptz[0].node_token, "node-1");

    // Add/Remove configuration verbs (all 8 families).
    for (add, remove) in [
        ("video encoder", "video_encoder"),
        ("video source", "video_source"),
        ("audio source", "audio_source"),
        ("audio encoder", "audio_encoder"),
        ("audio output", "audio_output"),
        ("audio decoder", "audio_decoder"),
        ("metadata", "metadata"),
        ("video analytics", "video_analytics"),
    ] {
        match remove {
            "video_encoder" => {
                client
                    .add_video_encoder_configuration("prof-1", "cfg-1")
                    .await
                    .expect(add);
                client
                    .remove_video_encoder_configuration("prof-1")
                    .await
                    .expect(remove);
            }
            "video_source" => {
                client
                    .add_video_source_configuration("prof-1", "cfg-1")
                    .await
                    .expect(add);
                client
                    .remove_video_source_configuration("prof-1")
                    .await
                    .expect(remove);
            }
            "audio_source" => {
                client
                    .add_audio_source_configuration("prof-1", "cfg-1")
                    .await
                    .expect(add);
                client
                    .remove_audio_source_configuration("prof-1")
                    .await
                    .expect(remove);
            }
            "audio_encoder" => {
                client
                    .add_audio_encoder_configuration("prof-1", "cfg-1")
                    .await
                    .expect(add);
                client
                    .remove_audio_encoder_configuration("prof-1")
                    .await
                    .expect(remove);
            }
            "audio_output" => {
                client
                    .add_audio_output_configuration("prof-1", "cfg-1")
                    .await
                    .expect(add);
                client
                    .remove_audio_output_configuration("prof-1")
                    .await
                    .expect(remove);
            }
            "audio_decoder" => {
                client
                    .add_audio_decoder_configuration("prof-1", "cfg-1")
                    .await
                    .expect(add);
                client
                    .remove_audio_decoder_configuration("prof-1")
                    .await
                    .expect(remove);
            }
            "metadata" => {
                client
                    .add_metadata_configuration("prof-1", "cfg-1")
                    .await
                    .expect(add);
                client
                    .remove_metadata_configuration("prof-1")
                    .await
                    .expect(remove);
            }
            "video_analytics" => {
                client
                    .add_video_analytics_configuration("prof-1", "cfg-1")
                    .await
                    .expect(add);
                client
                    .remove_video_analytics_configuration("prof-1")
                    .await
                    .expect(remove);
            }
            _ => unreachable!(),
        }
    }
    client
        .add_ptz_configuration("prof-1", "ptz-1")
        .await
        .expect("add ptz");
    client
        .remove_ptz_configuration("prof-1")
        .await
        .expect("remove ptz");

    // Video analytics reads + write.
    let all = client
        .get_video_analytics_configurations()
        .await
        .expect("va list");
    assert_eq!(all[0].token, "va-1");
    let one = client
        .get_video_analytics_configuration("va-1")
        .await
        .expect("va one");
    assert_eq!(one.use_count, 2);
    let compat = client
        .get_compatible_video_analytics_configurations("prof-1")
        .await
        .expect("va compat");
    assert_eq!(compat[0].name, "VA");
    let _ = client
        .get_video_analytics_configuration_options("va-1", "prof-1")
        .await
        .expect("va options");
    client
        .set_video_analytics_configuration(
            &VideoAnalyticsConfiguration {
                token: "va-1".into(),
                name: "VA".into(),
                use_count: 2,
            },
            true,
        )
        .await
        .expect("set va");

    // Set configuration family.
    client
        .set_profile(&Profile {
            token: "prof-1".into(),
            name: "Main".into(),
            ..Default::default()
        })
        .await
        .expect("set profile");
    client
        .set_video_encoder_configuration(
            &VideoEncoderConfiguration {
                token: "vec-1".into(),
                name: "H264".into(),
                use_count: 1,
                encoding: "H264".into(),
                quality: 5.0,
                resolution: Some(VideoResolution {
                    width: 1280,
                    height: 720,
                }),
                rate_control: Some(VideoRateControl {
                    frame_rate_limit: 25,
                    encoding_interval: 1,
                    bitrate_limit: 4096,
                }),
                ..Default::default()
            },
            true,
        )
        .await
        .expect("set vec");
    client
        .set_video_source_configuration(
            &VideoSourceConfiguration {
                token: "vsc-1".into(),
                name: "Src".into(),
                use_count: 1,
                source_token: "src-0".into(),
                bounds: None,
            },
            false,
        )
        .await
        .expect("set vsc");
    client
        .set_audio_encoder_configuration(
            &AudioEncoderConfiguration {
                token: "aec-1".into(),
                name: "G711".into(),
                use_count: 1,
                encoding: "G711".into(),
                bitrate: 64,
                sample_rate: 8000,
                multicast: Some(MulticastConfiguration {
                    address: Some(IpAddress {
                        kind: "IPv4".into(),
                        ipv4_address: "239.0.0.1".into(),
                        ipv6_address: String::new(),
                    }),
                    port: 4000,
                    ttl: 1,
                    auto_start: true,
                }),
            },
            false,
        )
        .await
        .expect("set aec");
    client
        .set_audio_source_configuration(
            &AudioSourceConfiguration {
                token: "asc-1".into(),
                name: "Mic".into(),
                use_count: 1,
                source_token: "src-1".into(),
            },
            false,
        )
        .await
        .expect("set asc");
    client
        .set_audio_output_configuration(
            &AudioOutputConfiguration {
                token: "aoc-1".into(),
                name: "Out".into(),
                use_count: 1,
                output_token: "out-1".into(),
            },
            true,
        )
        .await
        .expect("set aoc");
    client
        .set_audio_decoder_configuration(
            &AudioDecoderConfiguration {
                token: "adc-1".into(),
                name: "Dec".into(),
                use_count: 1,
            },
            true,
        )
        .await
        .expect("set adc");
    client
        .set_metadata_configuration(
            &MetadataConfiguration {
                token: "meta-1".into(),
                name: "Meta".into(),
                use_count: 1,
                ptz_status: Some(PtzFilter {
                    status: true,
                    position: true,
                }),
                events: None,
                analytics: true,
                multicast: None,
            },
            false,
        )
        .await
        .expect("set meta");

    // OSD writes.
    client
        .set_osd(&OsdConfiguration {
            token: "osd-1".into(),
        })
        .await
        .expect("set osd");
    let osd = client
        .create_osd(
            "vsc-1",
            Some(&OsdConfiguration {
                token: "osd-9".into(),
            }),
        )
        .await
        .expect("create osd");
    assert_eq!(osd.token, "osd-9");
    client.delete_osd("osd-1").await.expect("delete osd");
    let osd_auto = client
        .create_osd("vsc-1", None)
        .await
        .expect("create osd auto");
    assert_eq!(osd_auto.token, "osd-9");

    // Mode / sync / multicast controls.
    client
        .set_video_source_mode("src-1", "mode-1")
        .await
        .expect("set mode");
    client
        .set_synchronization_point("prof-1")
        .await
        .expect("sync");
    client
        .start_multicast_streaming("prof-1")
        .await
        .expect("start multicast");
    client
        .stop_multicast_streaming("prof-1")
        .await
        .expect("stop multicast");

    // Verify captured wire bodies for key shapes.
    let mut bodies = Vec::new();
    while let Ok(b) = rx.try_recv() {
        bodies.push(b);
    }
    let find = |needle: &str| -> &String {
        bodies
            .iter()
            .find(|b| b.contains(needle))
            .unwrap_or_else(|| panic!("no request containing {needle}"))
    };
    assert!(find("<trt:SetVideoEncoderConfiguration>").contains(
        "<tt:Resolution><tt:Width>1280</tt:Width><tt:Height>720</tt:Height></tt:Resolution>"
    ));
    assert!(find("<trt:SetVideoEncoderConfiguration>")
        .contains("<trt:ForcePersistence>true</trt:ForcePersistence>"));
    assert!(find("<trt:SetAudioEncoderConfiguration>")
        .contains("<tt:IPv4Address>239.0.0.1</tt:IPv4Address>"));
    assert!(find("<trt:SetMetadataConfiguration>").contains(
        "<tt:PTZStatus><tt:Status>true</tt:Status><tt:Position>true</tt:Position></tt:PTZStatus>"
    ));
    assert!(find("<trt:SetAudioOutputConfiguration>")
        .contains("<tt:OutputToken>out-1</tt:OutputToken>"));
    assert!(find("<trt:AddVideoEncoderConfiguration>")
        .contains("<trt:ConfigurationToken>cfg-1</trt:ConfigurationToken>"));
    assert!(find("<trt:RemoveMetadataConfiguration>")
        .contains("<trt:ProfileToken>prof-1</trt:ProfileToken>"));
    assert!(find("<trt:SetVideoSourceMode>").contains("<trt:ModeToken>mode-1</trt:ModeToken>"));
    assert!(find("<trt:GetServiceCapabilities>").starts_with("<s:Envelope"));

    // The auto CreateProfile must omit Token; explicit one includes it.
    let creates: Vec<&String> = bodies
        .iter()
        .filter(|b| b.contains("<trt:CreateProfile>"))
        .collect();
    assert_eq!(creates.len(), 2);
    assert!(creates
        .iter()
        .any(|b| b.contains("<trt:Token>prof-9</trt:Token>")));
    assert!(creates.iter().any(|b| !b.contains("<trt:Token>")));
    let osd_creates: Vec<&String> = bodies
        .iter()
        .filter(|b| b.contains("<trt:CreateOSD>"))
        .collect();
    assert_eq!(osd_creates.len(), 2);
    assert!(osd_creates.iter().any(|b| !b.contains("token=")));
    assert!(osd_creates.iter().any(|b| b.contains("token=\"osd-9\"")));
}
