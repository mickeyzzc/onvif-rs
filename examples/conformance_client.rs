//! Cross-library ONVIF client probe (P2).
//!
//! Points the real client at a foreign ONVIF server (the Go or C sibling)
//! and exercises the shared read surface:
//!
//! ```sh
//! cargo run --example conformance_client -- --url http://127.0.0.1:18444/onvif/device_service
//! ```
//!
//! Credentials default to the shared conformance pair; pass
//! `--user`/`--password` for a server with different ones.

use onvif_device_rs::client::SoapClient;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut url = "http://127.0.0.1:18444/onvif/device_service".to_string();
    let mut user = String::from("admin");
    let mut password = String::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--url" => url = args.next().ok_or("--url needs a value")?,
            "--user" => user = args.next().ok_or("--user needs a value")?,
            "--password" => password = args.next().ok_or("--password needs a value")?,
            other => return Err(format!("unknown argument {other:?}").into()),
        }
    }

    let mut client = SoapClient::new(&url)?;
    if !password.is_empty() {
        client = client.with_credentials(&user, &password);
    }

    let info = client.get_device_information().await?;
    println!(
        "device: manufacturer={} model={} firmware={} serial={} hardware={}",
        info.manufacturer, info.model, info.firmware_version, info.serial_number, info.hardware_id
    );

    let caps = client.get_capabilities().await?;
    // Media may be served on its own path: follow the advertised XAddr,
    // exactly like a foreign client that only knows the device endpoint.
    let media_xaddr = caps
        .media
        .as_ref()
        .map(|m| m.x_addr.clone())
        .ok_or("GetCapabilities reported no Media XAddr")?;
    println!(
        "capabilities: device={:?} media={:?} events={:?}",
        caps.device.as_ref().map(|c| &c.x_addr),
        Some(&media_xaddr),
        caps.events.as_ref().map(|c| &c.x_addr)
    );
    let mut media_client = SoapClient::new(&media_xaddr)?;
    if !password.is_empty() {
        media_client = media_client.with_credentials(&user, &password);
    }
    println!("media endpoint: {media_xaddr}");

    let profiles = media_client.get_profiles().await?;
    if profiles.is_empty() {
        return Err("GetProfiles returned no profile".into());
    }
    println!(
        "profiles: {} first={} name={}",
        profiles.len(),
        profiles[0].token,
        profiles[0].name
    );

    let stream = media_client.get_stream_uri(&profiles[0].token).await?;
    println!("stream uri: {}", stream.uri);
    if !stream.uri.starts_with("rtsp://") && !stream.uri.starts_with("http://") {
        return Err(format!("unusable stream URI {:?}", stream.uri).into());
    }

    let snapshot = media_client.get_snapshot_uri(&profiles[0].token).await?;
    println!("snapshot uri: {}", snapshot.uri);

    println!("cross-client probe OK");
    Ok(())
}
